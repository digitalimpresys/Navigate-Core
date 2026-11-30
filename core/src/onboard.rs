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

/// Legge un file di stato. `Ok(None)` = non c'è. `Err(copiato)` = c'è ma non si legge (errore di
/// lettura, testo non UTF-8, JSON non valido): se ne fa prima una copia `.illeggibile-<ms>`; se
/// la copia non riesce, chi chiama non deve più toccare l'originale (niente salvataggi: lo stato
/// resta in memoria, con l'allarme "non salvato").
fn read_state<T>(p: &Path, parse: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, bool> {
    let parsed = match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => None,
        Ok(b) => String::from_utf8(b)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| parse(&v)),
    };
    if let Some(x) = parsed {
        return Ok(Some(x));
    }
    let bad = p.with_extension(format!("json.illeggibile-{}", now_ms()));
    let copied = std::fs::copy(p, &bad).is_ok();
    tracing::error!(
        "{}: illeggibile; {}",
        p.display(),
        if copied {
            format!("copia in {}", bad.display())
        } else {
            "copia non riuscita: il file non verrà toccato".into()
        }
    );
    Err(copied)
}

// ---------- Posizione con età monotona ----------

/// Posizioni viste sul bus negli ultimi minuti, con l'istante in cui sono arrivate (orologio
/// monotono, non l'ora di sistema): servono a sapere dov'era la barca al momento di una pressione.
#[derive(Default)]
pub struct PosTracker {
    hist: Mutex<std::collections::VecDeque<(LatLon, u64, Instant)>>, // posizione, ts del bus, arrivo
}

const HISTORY: Duration = Duration::from_secs(15 * 60);

impl PosTracker {
    /// Da chiamare spesso: nota quando il valore sul bus cambia.
    pub fn poll(&self, bus: &Bus) {
        let Some(e) = bus.get("nav.position") else {
            return;
        };
        let (Some(lat), Some(lon)) = (e.value["lat"].as_f64(), e.value["lon"].as_f64()) else {
            return;
        };
        let mut h = self.hist.lock().unwrap();
        if h.back().is_none_or(|(_, ts, _)| *ts != e.ts) {
            // Al primo giro l'età vera non si sa: si stima dall'ora del bus, poi si va col monotono.
            let age = if h.is_empty() {
                Duration::from_millis(now_ms().saturating_sub(e.ts))
            } else {
                Duration::ZERO
            };
            let seen = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
            h.push_back((LatLon { lat, lon }, e.ts, seen));
            while h.front().is_some_and(|(_, _, t)| t.elapsed() > HISTORY) {
                h.pop_front();
            }
        }
    }

    /// Ultima posizione e la sua età in ms.
    pub fn get(&self) -> Option<(LatLon, u64)> {
        self.at(0)
    }

    /// Dov'era la barca `ago_ms` fa: l'ultima posizione arrivata **non dopo** quel momento, con la
    /// sua età in quel momento. Mai una posizione successiva.
    pub fn at(&self, ago_ms: u64) -> Option<(LatLon, u64)> {
        let h = self.hist.lock().unwrap();
        let ago = Duration::from_millis(ago_ms);
        h.iter()
            .rev()
            .find(|(_, _, seen)| seen.elapsed() >= ago)
            .map(|(p, _, seen)| (*p, (seen.elapsed() - ago).as_millis() as u64))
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
    /// quanto dopo la pressione è arrivata la richiesta (ms), se lo schermo l'ha detto
    pub delay_ms: Option<u64>,
    /// ora o posizione non affidabili (richiesta molto in ritardo, orologio dello schermo strano)
    pub uncertain: bool,
    /// da dove viene la posizione: "core" (cronologia del core) o "schermo"
    pub src: Option<&'static str>,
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
    json!({ "lat": p.pos.map(|p| p.lat), "lon": p.pos.map(|p| p.lon), "fixAgeMs": p.fix_age_ms,
            "t": p.t, "delayMs": p.delay_ms, "uncertain": p.uncertain, "src": p.src })
}

fn point_from(v: &Value) -> MobPoint {
    MobPoint {
        pos: match (v["lat"].as_f64(), v["lon"].as_f64()) {
            (Some(lat), Some(lon)) => Some(LatLon { lat, lon }),
            _ => None,
        },
        fix_age_ms: v["fixAgeMs"].as_u64(),
        t: v["t"].as_u64().unwrap_or(0),
        delay_ms: v["delayMs"].as_u64(),
        uncertain: v["uncertain"].as_bool().unwrap_or(false),
        src: match v["src"].as_str() {
            Some("core") => Some("core"),
            Some("schermo") => Some("schermo"),
            _ => None,
        },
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
    closed_path: Option<PathBuf>,
    /// mob.json illeggibile e non copiato: non lo si tocca (niente salvataggi)
    frozen: bool,
    cur: Mutex<Option<Mob>>,
    /// mob.json c'è ma non si legge: lo stato MOB è sconosciuto (allarme finché non si chiude)
    unknown: Mutex<bool>,
    /// lo stato in memoria non è ancora su disco (si riprova ogni secondo)
    unsaved: Mutex<bool>,
    /// id dei MOB **chiusi con successo**: una richiesta arrivata in ritardo non li riapre.
    /// Gli id del MOB attivo stanno in mob.json, salvati insieme al MOB.
    closed: Mutex<Vec<String>>,
}

impl MobStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("mob.json"));
        let (cur, unknown, frozen) = match path.as_ref().map(|p| read_state(p, Mob::from_json)) {
            Some(Ok(m)) => (m, false, false),
            Some(Err(copied)) => {
                tracing::error!("stato MOB sconosciuto");
                (None, true, !copied)
            }
            None => (None, false, false),
        };
        if cur.is_some() {
            tracing::warn!("MOB ancora attivo dall'avvio precedente");
        }
        let closed_path = data_dir.map(|d| d.join("mob-closed.json"));
        let closed = match closed_path.as_ref().map(|p| {
            read_state(p, |v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
            })
        }) {
            Some(Ok(Some(v))) => v,
            Some(Err(_)) => {
                // Meglio rischiare di riaprire un MOB chiuso che perderne uno.
                tracing::error!("elenco dei MOB chiusi illeggibile: si riparte vuoto");
                vec![]
            }
            _ => vec![],
        };
        Arc::new(Self {
            path,
            closed_path,
            frozen,
            cur: Mutex::new(cur),
            unknown: Mutex::new(unknown),
            unsaved: Mutex::new(false),
            closed: Mutex::new(closed),
        })
    }

    pub fn get(&self) -> Option<Mob> {
        self.cur.lock().unwrap().clone()
    }

    pub fn unknown(&self) -> bool {
        *self.unknown.lock().unwrap()
    }

    pub fn unsaved(&self) -> bool {
        *self.unsaved.lock().unwrap()
    }

    fn save(&self, m: &Mob) -> std::io::Result<()> {
        let r = match &self.path {
            _ if self.frozen => Err(std::io::Error::other(
                "mob.json illeggibile e non copiato: non lo sovrascrivo",
            )),
            Some(path) => write_atomic(path, &m.to_json().to_string()),
            None => Ok(()),
        };
        *self.unsaved.lock().unwrap() = r.is_err();
        r
    }

    /// Ogni secondo: se il MOB non è ancora su disco, si riprova.
    pub fn retry_save(&self) {
        if !self.unsaved() {
            return;
        }
        let cur = self.cur.lock().unwrap();
        if let Some(m) = cur.as_ref()
            && self.save(m).is_ok()
        {
            tracing::info!("MOB salvato su disco");
        }
    }

    /// Una pressione del pulsante: il primo MOB, oppure un punto in più (il primo non cambia).
    /// Il MOB si salva **insieme al suo id**, in un solo file. Se il disco non risponde
    /// l'allarme parte lo stesso (in memoria) e l'errore si restituisce.
    pub fn press(
        &self,
        p: MobPoint,
        name: &str,
        id: Option<&str>,
    ) -> (Option<Mob>, Press, std::io::Result<()>) {
        let mut cur = self.cur.lock().unwrap();
        if let Some(id) = id
            && (cur.as_ref().is_some_and(|m| m.ids.iter().any(|i| i == id))
                || self.closed.lock().unwrap().iter().any(|i| i == id))
        {
            // Già registrata: non si aggiunge niente e un MOB chiuso resta chiuso.
            return (cur.clone(), Press::Repeated, Ok(()));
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
        }
        *cur = Some(next.clone());
        let r = self.save(&next);
        (Some(next), kind, r)
    }

    /// Chiude il MOB, in quest'ordine: si salvano gli id come "chiusi", si toglie mob.json, solo
    /// dopo si spegne l'allarme. Se un passo non riesce il MOB resta attivo (e lo si dice).
    pub fn clear(&self) -> std::io::Result<bool> {
        let mut cur = self.cur.lock().unwrap();
        if let Some(m) = cur.as_ref() {
            let mut closed = self.closed.lock().unwrap().clone();
            closed.extend(m.ids.iter().cloned());
            let n = closed.len();
            if n > 500 {
                closed.drain(..n - 500);
            }
            if let Some(cp) = &self.closed_path {
                write_atomic(cp, &json!(closed).to_string())?;
            }
            *self.closed.lock().unwrap() = closed;
        }
        if let Some(p) = &self.path {
            if self.frozen {
                return Err(std::io::Error::other(
                    "mob.json illeggibile e non copiato: non lo tocco",
                ));
            }
            remove(p)?;
        }
        *self.unknown.lock().unwrap() = false;
        *self.unsaved.lock().unwrap() = false;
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
    /// anchor.json illeggibile e non copiato: non lo si tocca
    frozen: bool,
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
        let (cur, unknown, frozen) = match path.as_ref().map(|p| read_state(p, parse)) {
            Some(Ok(a)) => (a, false, false),
            Some(Err(copied)) => {
                tracing::error!("stato dell'ancora sconosciuto");
                (None, true, !copied)
            }
            None => (None, false, false),
        };
        Arc::new(Self {
            path,
            cur: Mutex::new(cur.map(|a| (a, Instant::now()))),
            unknown: Mutex::new(unknown),
            frozen,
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
        if self.frozen {
            return Err(std::io::Error::other(
                "anchor.json illeggibile e non copiato: non lo tocco",
            ));
        }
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

/// Una richiesta arrivata più di così dopo la pressione (o con l'orologio dello schermo strano)
/// ha ora e posizione incerte: si registra, ma il punto non diventa destinazione da solo.
pub const MOB_LATE_MS: u64 = 600_000;

/// Il punto di una pressione. Lo schermo nuovo manda ciò che sapeva **al momento della
/// pressione** (`pressedAgoMs` = quanto prima dell'invio, misurato sul suo orologio, e la
/// posizione che vedeva con la sua età): così un nuovo tentativo arrivato in ritardo non prende la
/// posizione di adesso. Senza questi campi (client vecchio) vale la posizione del core.
pub fn press_point(b: &Value, fix_at: impl Fn(u64) -> Option<(LatLon, u64)>, now: u64) -> MobPoint {
    // Client vecchio (niente pressedAgoMs): la pressione è adesso.
    let raw = if b.get("pressedAgoMs").is_some() {
        b["pressedAgoMs"].as_i64().unwrap_or(-1)
    } else {
        0
    };
    // Orologio dello schermo non verificabile (pagina ricaricata) o valori strani: incerta.
    let uncertain =
        !(0..=MOB_LATE_MS as i64).contains(&raw) || b["clockUnverified"].as_bool() == Some(true);
    let ago = raw.clamp(0, MOB_LATE_MS as i64 * 100) as u64;
    let screen = match (b["lat"].as_f64(), b["lon"].as_f64()) {
        (Some(lat), Some(lon))
            if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) =>
        {
            Some((
                LatLon { lat, lon },
                b["fixAgeMs"].as_u64().unwrap_or(u64::MAX),
            ))
        }
        _ => None,
    };
    // Prima la cronologia del core: l'ultima posizione arrivata non dopo la pressione. Se il core
    // non ne ha, quella che vedeva lo schermo. Se nessuno ne ha, niente: mai una successiva.
    let (fix, src) = match (fix_at(ago), screen) {
        (Some(c), _) => (Some(c), Some("core")),
        (None, Some(s)) => (Some(s), Some("schermo")),
        (None, None) => (None, None),
    };
    MobPoint {
        pos: fix.map(|(p, _)| p),
        fix_age_ms: fix.map(|(_, a)| a).filter(|a| *a != u64::MAX),
        t: now.saturating_sub(ago),
        delay_ms: b.get("pressedAgoMs").map(|_| ago),
        uncertain,
        src,
    }
}

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    app.pos.poll(&app.bus);
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let name = b["name"]
        .as_str()
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    let id = b["id"].as_str();
    let point = press_point(&b, |ago| app.pos.at(ago), now_ms());
    // Prima l'allarme, poi tutto il resto: un errore dopo non lo deve fermare.
    let (state, kind, disk) = app.mob.press(point.clone(), &name, id);
    if let Err(e) = &disk {
        tracing::error!("MOB: stato non salvato su disco: {e}");
    }
    publish_mob(&app);
    if kind == Press::Repeated {
        return Json(json!({ "ok": true, "first": false, "repeated": true,
                            "closed": state.is_none(), "mob": state.map(|m| m.to_json()) }))
        .into_response();
    }
    let state = state.expect("MOB appena registrato");
    let first = kind == Press::First;
    tracing::warn!(
        "UOMO A MARE ({}): posizione {}{}",
        if first {
            "primo punto"
        } else {
            "punto in più"
        },
        match point.fix_age_ms {
            Some(a) => format!("di {} s prima della pressione", a / 1000),
            None => "non disponibile".into(),
        },
        match point.delay_ms {
            Some(d) if d > 2000 => format!(", richiesta arrivata {} s dopo", d / 1000),
            _ => String::new(),
        }
    );
    let mut wp_err = None;
    if let Some(p) = point.pos {
        let wname = if first {
            name.clone()
        } else {
            format!("{} ({})", name, state.others.len() + 1)
        };
        // Una posizione vecchia o incerta resta sulla carta, ma non cambia la destinazione.
        let dest =
            first && !point.uncertain && point.fix_age_ms.is_some_and(|a| a <= MOB_DEST_MAX_AGE_MS);
        if let Err(e) = app
            .userdata
            .update(|ud| Some(add_mob(ud, p, point.t, &wname, dest)))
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
        Some(m) => {
            let mut v = m.to_json();
            v["unsaved"] = json!(app.mob.unsaved());
            v
        }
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
                app.mob.retry_save();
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
        (m.unwrap(), k)
    }

    #[test]
    fn mob_first_point_stays_and_survives_restart() {
        let d = tmpdir("mob");
        let s = MobStore::new(Some(&d));
        let p1 = MobPoint {
            pos: Some(P),
            fix_age_ms: Some(800),
            t: 1,
            delay_ms: None,
            uncertain: false,
            src: None,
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
            delay_ms: None,
            uncertain: false,
            src: None,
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
        // una richiesta già vista arrivata dopo la chiusura non riapre il MOB (anche dopo un riavvio)
        let s2 = MobStore::new(Some(&d));
        let (m, k, _) = s2.press(far.clone(), "x", Some("a"));
        assert_eq!(k, Press::Repeated);
        assert!(m.is_none() && s2.get().is_none());
    }

    #[test]
    fn late_retry_keeps_press_time_position() {
        let now = 1_000_000;
        let at_press = LatLon {
            lat: 10.0,
            lon: 10.0,
        };
        let later = LatLon {
            lat: 11.0,
            lon: 10.0,
        };
        // cronologia del core: lat 10 fino a 4 s fa, poi lat 11
        let hist = |ago: u64| {
            if ago >= 4000 {
                Some((at_press, ago - 4000 + 200))
            } else {
                Some((later, 100))
            }
        };
        // premuto 6 s fa: la posizione del core di quel momento, anche se lo schermo non ne aveva
        let p = press_point(&json!({ "pressedAgoMs": 6000 }), hist, now);
        assert_eq!(p.pos, Some(at_press));
        assert_eq!(
            (p.t, p.fix_age_ms, p.src, p.uncertain),
            (994_000, Some(2200), Some("core"), false)
        );
        // il core non ha niente di prima della pressione: quella dello schermo, mai una successiva
        let none_before = |ago: u64| if ago == 0 { Some((later, 0)) } else { None };
        let b = json!({ "pressedAgoMs": 6000, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300 });
        let p = press_point(&b, none_before, now);
        assert_eq!((p.pos, p.src), (Some(at_press), Some("schermo")));
        let p = press_point(&json!({ "pressedAgoMs": 6000 }), none_before, now);
        assert!(p.pos.is_none() && p.src.is_none());
        // orologio dello schermo strano, richiesta vecchissima o pagina ricaricata: incerta
        assert!(press_point(&json!({ "pressedAgoMs": -5 }), |_| None, now).uncertain);
        assert!(press_point(&json!({ "pressedAgoMs": 3_600_000 }), |_| None, now).uncertain);
        assert!(
            press_point(
                &json!({ "pressedAgoMs": 5, "clockUnverified": true }),
                |_| None,
                now
            )
            .uncertain
        );
        // client vecchio: posizione del core adesso
        let p = press_point(&json!({ "name": "MOB" }), hist, now);
        assert_eq!(p.pos, Some(later));
    }

    #[test]
    fn mob_never_saved_is_not_taken_as_closed() {
        // Interruzione prima del salvataggio di mob.json: l'id non è da nessuna parte, quindi
        // ripetendo la richiesta il MOB si registra (non "già chiuso").
        let d = tmpdir("crash");
        let s = MobStore::new(Some(&d));
        let pt = MobPoint {
            pos: Some(P),
            fix_age_ms: Some(0),
            t: 1,
            delay_ms: None,
            uncertain: false,
            src: None,
        };
        let (_, k, _) = s.press(pt.clone(), "MOB", Some("x"));
        assert_eq!(k, Press::First);
        std::fs::remove_file(d.join("mob.json")).unwrap();
        let s2 = MobStore::new(Some(&d));
        let (m, k, _) = s2.press(pt.clone(), "MOB", Some("x"));
        assert_eq!(k, Press::First);
        assert!(m.is_some());
        // gli id del MOB attivo stanno in mob.json
        assert_eq!(
            MobStore::new(Some(&d)).get().unwrap().ids,
            vec!["x".to_string()]
        );
    }

    #[test]
    fn non_utf8_state_is_copied_first() {
        let d = tmpdir("utf8");
        std::fs::write(d.join("mob.json"), b"{\"name\":\"\xff\"}").unwrap();
        let m = MobStore::new(Some(&d));
        assert!(m.unknown());
        assert_eq!(
            std::fs::read(d.join("mob.json")).unwrap(),
            b"{\"name\":\"\xff\"}"
        );
        assert!(std::fs::read_dir(&d).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains("illeggibile")
        }));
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
                delay_ms: None,
                uncertain: false,
                src: None,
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
                delay_ms: None,
                uncertain: false,
                src: None,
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
