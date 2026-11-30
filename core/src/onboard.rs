//! Sicurezza a bordo: uomo a mare (MOB) e allarme d'ancora, gestiti dal core così l'allarme
//! resta attivo anche se lo schermo si ricarica e tutti gli schermi vedono la stessa cosa.
//!
//! - MOB: `POST /api/v1/mob` accende l'allarme **sempre**, anche senza GPS: lo stato sta in
//!   `<data_dir>/mob.json`, separato dai waypoint, e si spegne solo con `POST /api/v1/mob/clear`.
//!   Il primo punto non cambia più: altre pressioni si aggiungono come punti in più. Se c'è una
//!   posizione, il punto diventa anche waypoint di destinazione (comodo per tornarci).
//!   `alarm.mob` = `{name, t, lat, lon, fixAgeMs, presses, others}` ogni secondo.
//! - Ancora: `POST /api/v1/anchor` (`action` = `drop` | `raise` | `radius`, `radius` in metri) con
//!   stato in `<data_dir>/anchor.json`. Ogni secondo `anchor.*` (`anchor.gps` = `ok` | `lost`) e,
//!   se si è fuori dal cerchio o senza posizione da più di `GPS_LOST_MS`, `alarm.anchor`.
//!
//! Le età della posizione si misurano con un orologio monotono: se l'ora di sistema cambia
//! (NTP, GPS) gli allarmi non sbagliano.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use crate::waypoints::{LatLon, UserStore, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Senza posizione per più di così, l'allarme d'ancora suona.
pub const GPS_LOST_MS: u64 = 30_000;
const RADIUS_MIN: f64 = 10.0;
const RADIUS_MAX: f64 = 500.0;
const RADIUS_DEFAULT: f64 = 40.0;

/// Scrive un file per intero (temporaneo, sync, rinomina): o il vecchio o il nuovo, mai a metà.
pub fn write_atomic(p: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, p)?;
    if let Some(dir) = p.parent().and_then(|d| std::fs::File::open(d).ok()) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn remove(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Legge un file di stato. `Ok(None)` = non c'è; `Err` = c'è ma non si legge: si tiene una copia
/// (`.illeggibile-<ms>`) e chi chiama deve segnalarlo, mai trattarlo come "niente".
fn read_state<T>(p: &Path, parse: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, String> {
    let text = match std::fs::read_to_string(p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let r = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| parse(&v));
    match r {
        Some(x) => Ok(Some(x)),
        None => {
            let bad = p.with_extension(format!("json.illeggibile-{}", now_ms()));
            let _ = std::fs::copy(p, &bad);
            tracing::error!("{}: illeggibile, copia in {}", p.display(), bad.display());
            Err("file illeggibile".into())
        }
    }
}

// ---------- Posizione con età monotona ----------

/// Ultima posizione vista sul bus e da quanto (orologio monotono, non l'ora di sistema).
#[derive(Default)]
pub struct PosTracker {
    last: Mutex<Option<(LatLon, u64, Instant)>>, // posizione, ts del bus, quando è cambiata
}

impl PosTracker {
    /// Da chiamare spesso: nota quando il valore sul bus cambia.
    pub fn poll(&self, bus: &Bus) {
        let Some(e) = bus.get("nav.position") else {
            return;
        };
        let (Some(lat), Some(lon)) = (e.value["lat"].as_f64(), e.value["lon"].as_f64()) else {
            return;
        };
        let mut last = self.last.lock().unwrap();
        if last.is_none_or(|(_, ts, _)| ts != e.ts) {
            // Al primo giro l'età vera non si sa: si stima dall'ora del bus, poi si va col monotono.
            let age = if last.is_none() {
                Duration::from_millis(now_ms().saturating_sub(e.ts))
            } else {
                Duration::ZERO
            };
            let seen = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
            *last = Some((LatLon { lat, lon }, e.ts, seen));
        }
    }

    /// Ultima posizione e la sua età in ms.
    pub fn get(&self) -> Option<(LatLon, u64)> {
        self.last
            .lock()
            .unwrap()
            .map(|(p, _, seen)| (p, seen.elapsed().as_millis() as u64))
    }
}

// ---------- Uomo a mare ----------

#[derive(Clone, Debug, PartialEq)]
pub struct MobPoint {
    pub pos: Option<LatLon>,
    /// età della posizione al momento della pressione (ms)
    pub fix_age_ms: Option<u64>,
    /// ora della pressione (ms, ora di sistema: solo da mostrare)
    pub t: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mob {
    pub name: String,
    pub first: MobPoint,
    /// pressioni successive: altri punti, il primo non cambia
    pub others: Vec<MobPoint>,
    /// id delle richieste già registrate: ripetere la stessa non crea un altro punto
    pub ids: Vec<String>,
}

fn point_json(p: &MobPoint) -> Value {
    json!({ "lat": p.pos.map(|p| p.lat), "lon": p.pos.map(|p| p.lon), "fixAgeMs": p.fix_age_ms, "t": p.t })
}

fn point_from(v: &Value) -> MobPoint {
    MobPoint {
        pos: match (v["lat"].as_f64(), v["lon"].as_f64()) {
            (Some(lat), Some(lon)) => Some(LatLon { lat, lon }),
            _ => None,
        },
        fix_age_ms: v["fixAgeMs"].as_u64(),
        t: v["t"].as_u64().unwrap_or(0),
    }
}

impl Mob {
    pub fn to_json(&self) -> Value {
        let mut v = point_json(&self.first);
        v["name"] = json!(self.name);
        v["presses"] = json!(1 + self.others.len());
        v["others"] = json!(self.others.iter().map(point_json).collect::<Vec<_>>());
        v["ids"] = json!(self.ids);
        v
    }

    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            name: v["name"].as_str()?.to_string(),
            first: point_from(v),
            others: v["others"]
                .as_array()
                .map(|a| a.iter().map(point_from).collect())
                .unwrap_or_default(),
            ids: v["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// Esito di una pressione.
#[derive(Debug, PartialEq)]
pub enum Press {
    First,
    Another,
    /// stessa richiesta già registrata (ripetuta dopo un errore di rete)
    Repeated,
}

pub struct MobStore {
    path: Option<PathBuf>,
    cur: Mutex<Option<Mob>>,
    /// mob.json c'è ma non si legge: lo stato MOB è sconosciuto (allarme finché non si chiude)
    unknown: Mutex<bool>,
}

impl MobStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("mob.json"));
        let (cur, unknown) = match path.as_ref().map(|p| read_state(p, Mob::from_json)) {
            Some(Ok(m)) => (m, false),
            Some(Err(e)) => {
                tracing::error!("stato MOB sconosciuto: {e}");
                (None, true)
            }
            None => (None, false),
        };
        if cur.is_some() {
            tracing::warn!("MOB ancora attivo dall'avvio precedente");
        }
        Arc::new(Self {
            path,
            cur: Mutex::new(cur),
            unknown: Mutex::new(unknown),
        })
    }

    pub fn get(&self) -> Option<Mob> {
        self.cur.lock().unwrap().clone()
    }

    pub fn unknown(&self) -> bool {
        *self.unknown.lock().unwrap()
    }

    /// Una pressione del pulsante: il primo MOB, oppure un punto in più (il primo non cambia).
    /// Se il disco non risponde l'allarme parte lo stesso (in memoria) e l'errore si restituisce.
    pub fn press(
        &self,
        p: MobPoint,
        name: &str,
        id: Option<&str>,
    ) -> (Mob, Press, std::io::Result<()>) {
        let mut cur = self.cur.lock().unwrap();
        if let (Some(m), Some(id)) = (cur.as_ref(), id)
            && m.ids.iter().any(|i| i == id)
        {
            return (m.clone(), Press::Repeated, Ok(()));
        }
        let (mut next, kind) = match cur.clone() {
            Some(mut m) => {
                m.others.push(p);
                (m, Press::Another)
            }
            None => (
                Mob {
                    name: name.to_string(),
                    first: p,
                    others: vec![],
                    ids: vec![],
                },
                Press::First,
            ),
        };
        if let Some(id) = id {
            next.ids.push(id.chars().take(40).collect());
            if next.ids.len() > 20 {
                next.ids.remove(0);
            }
        }
        *cur = Some(next.clone());
        let r = match &self.path {
            Some(path) => write_atomic(path, &next.to_json().to_string()),
            None => Ok(()),
        };
        (next, kind, r)
    }

    /// Chiude il MOB: prima si toglie dal disco, solo dopo si spegne l'allarme. Se il disco non
    /// risponde il MOB resta attivo (e lo si dice), così non ricompare al riavvio.
    pub fn clear(&self) -> std::io::Result<bool> {
        let mut cur = self.cur.lock().unwrap();
        if let Some(p) = &self.path {
            remove(p)?;
        }
        *self.unknown.lock().unwrap() = false;
        Ok(cur.take().is_some())
    }
}

// ---------- Ancora ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: LatLon,
    pub radius: f64,
    /// quando è stata calata (ms, ora di sistema: solo da mostrare)
    pub t: u64,
}

pub struct AnchorStore {
    path: Option<PathBuf>,
    cur: Mutex<Option<(Anchor, Instant)>>,
    /// anchor.json c'è ma non si legge: non si sa se l'ancora è giù
    unknown: Mutex<bool>,
}

impl AnchorStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("anchor.json"));
        let parse = |v: &Value| {
            Some(Anchor {
                pos: LatLon {
                    lat: v["lat"].as_f64()?,
                    lon: v["lon"].as_f64()?,
                },
                radius: v["radius"].as_f64().unwrap_or(RADIUS_DEFAULT),
                t: v["t"].as_u64().unwrap_or(0),
            })
        };
        let (cur, unknown) = match path.as_ref().map(|p| read_state(p, parse)) {
            Some(Ok(a)) => (a, false),
            Some(Err(e)) => {
                tracing::error!("stato dell'ancora sconosciuto: {e}");
                (None, true)
            }
            None => (None, false),
        };
        Arc::new(Self {
            path,
            cur: Mutex::new(cur.map(|a| (a, Instant::now()))),
            unknown: Mutex::new(unknown),
        })
    }

    pub fn unknown(&self) -> bool {
        *self.unknown.lock().unwrap()
    }

    pub fn get(&self) -> Option<Anchor> {
        self.cur.lock().unwrap().map(|(a, _)| a)
    }

    /// Da quanto è giù (o da quando il core è ripartito), in ms monotoni.
    fn down_for_ms(&self) -> u64 {
        self.cur
            .lock()
            .unwrap()
            .map(|(_, since)| since.elapsed().as_millis() as u64)
            .unwrap_or(0)
    }

    fn set(&self, a: Option<Anchor>) -> std::io::Result<()> {
        let mut cur = self.cur.lock().unwrap();
        if let Some(p) = &self.path {
            match a {
                Some(a) => {
                    let v =
                        json!({ "lat": a.pos.lat, "lon": a.pos.lon, "radius": a.radius, "t": a.t });
                    write_atomic(p, &v.to_string())?;
                }
                None => remove(p)?,
            }
        }
        // Cambiando solo il raggio il tempo concesso senza GPS non riparte.
        let since = match (*cur, a) {
            (Some((old, s)), Some(new)) if old.pos == new.pos => s,
            _ => Instant::now(),
        };
        *cur = a.map(|a| (a, since));
        *self.unknown.lock().unwrap() = false;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Onboard {
    pub bus: Arc<Bus>,
    pub userdata: Arc<UserStore>,
    pub anchor: Arc<AnchorStore>,
    pub mob: Arc<MobStore>,
    pub pos: Arc<PosTracker>,
}

pub fn router(app: Onboard) -> Router {
    Router::new()
        .route("/api/v1/mob", post(mob))
        .route("/api/v1/mob/clear", post(mob_clear))
        .route("/api/v1/anchor", post(anchor))
        .with_state(app)
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// Aggiunge un punto MOB ai waypoint; il primo diventa destinazione (fuori da ogni rotta).
pub fn add_mob(ud: &mut Value, pos: LatLon, t: u64, name: &str, dest: bool) -> Value {
    let id = ud["nextId"].as_u64().unwrap_or(1).max(
        ud["wps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["id"].as_u64())
            .max()
            .unwrap_or(0)
            + 1,
    );
    let wp = json!({ "id": id, "name": name, "lat": pos.lat, "lon": pos.lon, "mob": true, "t": t });
    if !ud["wps"].is_array() {
        ud["wps"] = json!([]);
    }
    ud["wps"].as_array_mut().unwrap().push(wp.clone());
    ud["nextId"] = json!(id + 1);
    if dest {
        ud["dest"] = json!(id);
        ud["route"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    wp
}

/// Toglie i punti MOB dai waypoint; se uno era la destinazione, non c'è più destinazione.
pub fn clear_mob(ud: &mut Value) -> bool {
    let Some(wps) = ud["wps"].as_array_mut() else {
        return false;
    };
    let mob_ids: Vec<Value> = wps
        .iter()
        .filter(|w| w["mob"].as_bool() == Some(true))
        .map(|w| w["id"].clone())
        .collect();
    if mob_ids.is_empty() {
        return false;
    }
    wps.retain(|w| w["mob"].as_bool() != Some(true));
    if mob_ids.contains(&ud["dest"]) {
        ud["dest"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    true
}

/// Oltre quest'età la posizione è solo "ultima nota": non diventa la destinazione da sola.
pub const MOB_DEST_MAX_AGE_MS: u64 = 120_000;

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    app.pos.poll(&app.bus);
    let fix = app.pos.get();
    let t = now_ms();
    let name = body
        .as_ref()
        .and_then(|b| b["name"].as_str())
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    let id = body.as_ref().and_then(|b| b["id"].as_str());
    let point = MobPoint {
        pos: fix.map(|(p, _)| p),
        fix_age_ms: fix.map(|(_, a)| a),
        t,
    };
    // Prima l'allarme, poi tutto il resto: un errore dopo non lo deve fermare.
    let (state, kind, disk) = app.mob.press(point.clone(), &name, id);
    if let Err(e) = &disk {
        tracing::error!("MOB: stato non salvato su disco: {e}");
    }
    publish_mob(&app);
    if kind == Press::Repeated {
        return Json(
            json!({ "ok": true, "first": false, "repeated": true, "mob": state.to_json() }),
        )
        .into_response();
    }
    let first = kind == Press::First;
    tracing::warn!(
        "UOMO A MARE ({}): posizione {}",
        if first {
            "primo punto"
        } else {
            "punto in più"
        },
        match point.fix_age_ms {
            Some(a) => format!("di {} s fa", a / 1000),
            None => "non disponibile".into(),
        }
    );
    let mut wp_err = None;
    if let Some(p) = point.pos {
        let wname = if first {
            name.clone()
        } else {
            format!("{} ({})", name, state.others.len() + 1)
        };
        // Una posizione vecchia resta come punto sulla carta, ma non cambia la destinazione.
        let dest = first && point.fix_age_ms.is_some_and(|a| a <= MOB_DEST_MAX_AGE_MS);
        if let Err(e) = app
            .userdata
            .update(|ud| Some(add_mob(ud, p, t, &wname, dest)))
        {
            tracing::warn!("MOB: waypoint non salvato: {e}");
            wp_err = Some(e.to_string());
        }
    }
    Json(json!({ "ok": true, "first": first, "mob": state.to_json(),
                 "diskError": disk.err().map(|e| e.to_string()), "waypointError": wp_err }))
    .into_response()
}

async fn mob_clear(State(app): State<Onboard>) -> Response {
    if let Err(e) = app.mob.clear() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    publish_mob(&app);
    let r = app.userdata.update(|ud| clear_mob(ud).then_some(()));
    tracing::info!("MOB chiuso");
    match r {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        // L'allarme è chiuso; resta solo il waypoint da togliere a mano.
        Err(e) => Json(json!({ "ok": true, "waypointError": e.to_string() })).into_response(),
    }
}

fn publish_mob(app: &Onboard) {
    let v = match app.mob.get() {
        Some(m) => m.to_json(),
        None if app.mob.unknown() => json!({ "unknown": true, "name": "STATO MOB SCONOSCIUTO" }),
        None => Value::Null,
    };
    app.bus.publish(&Source::new("mob", 20), [("alarm.mob", v)]);
}

async fn anchor(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let radius = b["radius"]
        .as_f64()
        .map(|r| r.clamp(RADIUS_MIN, RADIUS_MAX));
    let cur = app.anchor.get();
    app.pos.poll(&app.bus);
    let next = match b["action"].as_str() {
        Some("drop") => {
            let Some((pos, _)) = app.pos.get().filter(|(_, age)| *age <= FRESH_MS) else {
                return err(StatusCode::CONFLICT, "Nessuna posizione GPS");
            };
            Some(Anchor {
                pos,
                radius: radius.or(cur.map(|a| a.radius)).unwrap_or(RADIUS_DEFAULT),
                t: now_ms(),
            })
        }
        Some("raise") => None,
        Some("radius") => match (cur, radius) {
            (Some(a), Some(r)) => Some(Anchor { radius: r, ..a }),
            _ => return err(StatusCode::BAD_REQUEST, "Ancora non calata"),
        },
        _ => return err(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    if let Err(e) = app.anchor.set(next) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    // Subito sul bus, senza aspettare il giro successivo.
    publish_anchor(&app);
    Json(json!({ "ok": true })).into_response()
}

/// Cosa pubblicare per l'ancora. `pos` = ultima posizione e sua età; `down_for` = da quanto è
/// giù (o da quando il core è ripartito), entrambi in ms monotoni.
pub fn anchor_values(
    a: Option<Anchor>,
    pos: Option<(LatLon, u64)>,
    down_for: u64,
) -> Vec<(&'static str, Value)> {
    let Some(a) = a else {
        return vec![
            ("anchor.state", json!("raised")),
            ("alarm.anchor", Value::Null),
        ];
    };
    let mut out = vec![
        ("anchor.state", json!("down")),
        (
            "anchor.position",
            json!({ "lat": a.pos.lat, "lon": a.pos.lon }),
        ),
        ("anchor.radius", json!(a.radius)),
    ];
    let alarm = match pos {
        Some((p, age)) if age <= FRESH_MS => {
            let (d, b) = dist_brg(a.pos, p);
            out.push(("anchor.gps", json!("ok")));
            out.push(("anchor.distance", json!(d)));
            out.push(("anchor.bearing", json!(b)));
            (d > a.radius).then(|| json!({ "reason": "drag", "distance": d, "radius": a.radius }))
        }
        _ => {
            // Senza posizione il controllo non c'è (si dice subito); l'allarme dopo GPS_LOST_MS.
            out.push(("anchor.gps", json!("lost")));
            out.push(("anchor.distance", Value::Null));
            let lost = pos.map(|(_, age)| age).unwrap_or(u64::MAX).min(down_for);
            (lost > GPS_LOST_MS)
                .then(|| json!({ "reason": "gps", "radius": a.radius, "lostMs": lost }))
        }
    };
    out.push(("alarm.anchor", alarm.unwrap_or(Value::Null)));
    out
}

fn publish_anchor(app: &Onboard) {
    if app.anchor.unknown() {
        // Non si sa se l'ancora è giù: lo si dice, non si mostra "ancora su".
        let v = [
            ("anchor.state", json!("unknown")),
            ("alarm.anchor", json!({ "reason": "unknown" })),
        ];
        app.bus.publish(&Source::new("ancora", 20), v);
        return;
    }
    let v = anchor_values(app.anchor.get(), app.pos.get(), app.anchor.down_for_ms());
    app.bus.publish(&Source::new("ancora", 20), v);
}

pub fn spawn(app: Onboard) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut n = 0u32;
        loop {
            tick.tick().await;
            app.pos.poll(&app.bus);
            n += 1;
            if n.is_multiple_of(4) {
                publish_anchor(&app);
                publish_mob(&app);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: LatLon = LatLon {
        lat: 43.70,
        lon: 10.30,
    };

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nc-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn mob_waypoints() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        let wp = add_mob(&mut ud, P, 1000, "MOB 12:00", true);
        assert_eq!(wp["id"], json!(4));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        // un secondo punto non cambia la destinazione
        add_mob(
            &mut ud,
            LatLon {
                lat: 43.8,
                lon: 10.3,
            },
            2000,
            "MOB 12:00 (2)",
            false,
        );
        assert_eq!(ud["dest"], json!(4));
        assert!(clear_mob(&mut ud));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert!(!clear_mob(&mut ud));
    }

    fn press(s: &MobStore, p: &MobPoint, name: &str, id: Option<&str>) -> (Mob, Press) {
        let (m, k, r) = s.press(p.clone(), name, id);
        r.unwrap();
        (m, k)
    }

    #[test]
    fn mob_first_point_stays_and_survives_restart() {
        let d = tmpdir("mob");
        let s = MobStore::new(Some(&d));
        let p1 = MobPoint {
            pos: Some(P),
            fix_age_ms: Some(800),
            t: 1,
        };
        let (m, k) = press(&s, &p1, "MOB 12:00", Some("a"));
        assert_eq!(k, Press::First);
        let far = MobPoint {
            pos: Some(LatLon {
                lat: 43.8,
                lon: 10.3,
            }),
            fix_age_ms: Some(10),
            t: 2,
        };
        let (m2, k2) = press(&s, &far, "ignorato", Some("b"));
        assert_eq!(k2, Press::Another);
        assert_eq!(m2.first, m.first);
        assert_eq!(m2.name, "MOB 12:00");
        assert_eq!(m2.others, vec![far.clone()]);
        // la stessa richiesta ripetuta (rete) non aggiunge punti
        let (m3, k3) = press(&s, &far, "x", Some("b"));
        assert_eq!(k3, Press::Repeated);
        assert_eq!(m3.others.len(), 1);
        // riavvio: lo stesso MOB, con il primo punto
        let again = MobStore::new(Some(&d)).get().unwrap();
        assert_eq!(again, m2);
        assert_eq!(again.to_json()["presses"], json!(2));
        assert!(s.clear().unwrap());
        assert!(MobStore::new(Some(&d)).get().is_none());
    }

    #[test]
    fn mob_without_fix_still_alarms() {
        let s = MobStore::new(None);
        let (m, _) = press(
            &s,
            &MobPoint {
                pos: None,
                fix_age_ms: None,
                t: 5,
            },
            "MOB",
            None,
        );
        let v = m.to_json();
        assert!(v["lat"].is_null() && v["fixAgeMs"].is_null());
        assert_eq!(v["t"], json!(5));
        assert!(s.get().is_some());
    }

    #[test]
    fn unreadable_state_is_unknown_not_off() {
        let d = tmpdir("bad");
        std::fs::write(d.join("mob.json"), "{\"name\":").unwrap();
        std::fs::write(d.join("anchor.json"), "").unwrap();
        let m = MobStore::new(Some(&d));
        assert!(m.get().is_none() && m.unknown());
        let a = AnchorStore::new(Some(&d));
        assert!(a.get().is_none() && a.unknown());
        // il file illeggibile resta, con una copia
        assert!(d.join("mob.json").exists());
        let copies = std::fs::read_dir(&d)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("illeggibile")
            })
            .count();
        assert_eq!(copies, 2);
        // chiudere il MOB (con conferma) toglie lo stato sconosciuto
        m.clear().unwrap();
        assert!(!m.unknown());
    }

    #[test]
    fn clear_failure_keeps_mob_active() {
        let d = tmpdir("clear");
        let s = MobStore::new(Some(&d));
        press(
            &s,
            &MobPoint {
                pos: Some(P),
                fix_age_ms: Some(0),
                t: 1,
            },
            "MOB",
            None,
        );
        // al posto del file una cartella non vuota: la cancellazione non riesce
        std::fs::remove_file(d.join("mob.json")).unwrap();
        std::fs::create_dir_all(d.join("mob.json").join("x")).unwrap();
        assert!(s.clear().is_err());
        assert!(s.get().is_some());
    }

    fn alarm(v: &[(&str, Value)]) -> Option<Value> {
        v.iter()
            .find(|(p, _)| *p == "alarm.anchor")
            .map(|(_, v)| v["reason"].clone())
            .filter(|r| !r.is_null())
    }
    fn get<'a>(v: &'a [(&str, Value)], k: &str) -> &'a Value {
        &v.iter().find(|(p, _)| *p == k).unwrap().1
    }

    #[test]
    fn anchor_alarm() {
        let a = Anchor {
            pos: P,
            radius: 40.0,
            t: 0,
        };
        let near = LatLon {
            lat: 43.7002,
            lon: 10.30,
        }; // ~22 m
        let far = LatLon {
            lat: 43.7005,
            lon: 10.30,
        }; // ~56 m
        let long = 3_600_000;
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 500)), long)),
            None
        );
        assert_eq!(
            get(
                &anchor_values(Some(a), Some((near, 500)), long),
                "anchor.gps"
            ),
            "ok"
        );
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((far, 500)), long)),
            Some(json!("drag"))
        );
        // posizione persa da 10 s: controllo non disponibile subito, allarme non ancora
        let v = anchor_values(Some(a), Some((near, 10_000)), long);
        assert_eq!(get(&v, "anchor.gps"), "lost");
        assert_eq!(alarm(&v), None);
        // da 40 s: allarme
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 40_000)), long)),
            Some(json!("gps"))
        );
        // dopo un riavvio senza GPS: 30 s di attesa, poi allarme
        assert_eq!(alarm(&anchor_values(Some(a), None, 5_000)), None);
        assert_eq!(
            alarm(&anchor_values(Some(a), None, 31_000)),
            Some(json!("gps"))
        );
        assert_eq!(alarm(&anchor_values(None, None, long)), None);
    }

    #[test]
    fn anchor_persists() {
        let d = tmpdir("anchor");
        let s = AnchorStore::new(Some(&d));
        let a = Anchor {
            pos: P,
            radius: 30.0,
            t: 9,
        };
        s.set(Some(a)).unwrap();
        assert_eq!(AnchorStore::new(Some(&d)).get(), Some(a));
        s.set(None).unwrap();
        assert_eq!(AnchorStore::new(Some(&d)).get(), None);
    }
}
