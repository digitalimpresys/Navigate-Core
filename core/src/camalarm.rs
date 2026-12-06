//! Telecamera verso l'allarme: quando c'è un allarme con una direzione (uomo a mare, rischio di
//! collisione AIS/LoRa, ancora che ara), le telecamere con il brandeggio e "si gira verso gli
//! allarmi" (Setup → Telecamere) si girano da sole verso quel punto, e ogni schermo mostra un
//! riquadro con il video e il tasto "Tacita".
//!
//! - Direzione = rilevamento vero dalla barca al punto − prua (vera, o magnetica del giroscopio;
//!   la rotta del GPS solo se la barca si muove, da ferma è rumore).
//! - Fuori dall'escursione della telecamera: il riquadro c'è lo stesso, con "fuori campo".
//! - Se qualcuno gira la telecamera a mano durante l'allarme, vince la mano: non la si tocca più.
//! - Tacitato (o finito l'allarme), la telecamera torna dove era prima.
//!
//! Pubblica `alarm.camera` = `{key, title, text, bearing, cam: {id, name, reachable, auto}, since}`
//! oppure null. `POST /api/v1/camalarm/silence {key}` tacita. Gli allarmi veri (suono, barra) non
//! cambiano: questo è solo un aiuto a vedere.

use crate::bus::{Bus, Source, now_ms};
use crate::cameras::{Cam, all};
use crate::camptz;
use crate::waypoints::{LatLon, dist_brg};
use axum::Router;
use axum::response::{IntoResponse, Json};
use axum::routing::post;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const FRESH_MS: u64 = 10_000;
/// La telecamera si rigira solo se il bersaglio si è spostato di più di così (gradi).
const REPOINT_DEG: f64 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub key: String,
    pub title: String,
    pub text: String,
    pub at: LatLon,
    /// Bersaglio AIS (rotta, velocità, tipo…): per la telecamera finta della dimostrazione.
    pub target: Option<Value>,
}

#[derive(Clone, Debug)]
struct CamSt {
    cam: Cam,
    /// dove guardava prima dell'allarme
    saved: Option<(f64, f64)>,
    /// ancora in automatico (nessuno l'ha girata a mano)
    auto: bool,
    pointed: Option<f64>,
    reachable: bool,
}

#[derive(Clone, Debug)]
struct Cur {
    ev: Event,
    since: u64,
    bearing: Option<f64>,
    cam: Option<CamSt>,
}

#[derive(Default)]
struct St {
    cur: Option<Cur>,
    silenced: HashSet<String>,
    /// "Guarda" dalla scheda di una nave: (id della nave, fino a quando)
    look: Option<(u64, u64)>,
}

/// "Guarda" segue la nave al massimo per così.
const LOOK_MS: u64 = 10 * 60_000;

static ST: Mutex<Option<St>> = Mutex::new(None);
static BUS: OnceLock<Arc<Bus>> = OnceLock::new();

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    let mut g = ST.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(St::default))
}

fn fresh(bus: &Bus, path: &str) -> Option<Value> {
    bus.get(path)
        .filter(|e| now_ms().saturating_sub(e.ts) < FRESH_MS)
        .map(|e| e.value)
        .filter(|v| !v.is_null())
}

/// Stato degli allarmi: vale finché il core non lo rimette a null, anche se non cambia.
fn current(bus: &Bus, path: &str) -> Option<Value> {
    bus.get(path).map(|e| e.value).filter(|v| !v.is_null())
}

fn ll(v: &Value) -> Option<LatLon> {
    match (v["lat"].as_f64(), v["lon"].as_f64()) {
        (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => Some(LatLon { lat, lon }),
        _ => None,
    }
}

/// Allarmi con un punto, dal più importante: uomo a mare, collisione, ancora.
pub fn events(bus: &Bus) -> Vec<Event> {
    let mut out = vec![];
    if let Some(m) = current(bus, "alarm.mob") {
        let p = m["persons"]
            .as_array()
            .and_then(|a| a.iter().find_map(ll))
            .or_else(|| ll(&m));
        if let Some(at) = p {
            out.push(Event {
                key: "mob".into(),
                title: "UOMO A MARE".into(),
                text: "punto MOB".into(),
                at,
                target: None,
            });
        }
    }
    let me = fresh(bus, "nav.position").and_then(|v| ll(&v));
    if let Some(Value::Array(ts)) = fresh(bus, "ais.targets") {
        let mut hits: Vec<(f64, Event)> = ts
            .iter()
            .filter(|t| t["alarm"] == true)
            .filter_map(|t| {
                let at = ll(t)?;
                let d = me.map(|m| dist_brg(m, at).0).unwrap_or(0.0);
                let name = t["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("MMSI {}", t["mmsi"]));
                Some((
                    d,
                    Event {
                        key: format!("ais:{}", t["mmsi"]),
                        title: "RISCHIO COLLISIONE".into(),
                        text: name.clone(),
                        at,
                        target: Some(json!({ "name": name, "lat": at.lat, "lon": at.lon,
                            "cog": t["cog"], "sog": t["sog"], "heading": t["heading"],
                            "kind": t["kind"], "shipType": t["shipType"] })),
                    },
                ))
            })
            .collect();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(hits.into_iter().map(|(_, e)| e));
    }
    let look = looking(bus, &out);
    if current(bus, "alarm.anchor").is_some_and(|a| a["reason"] == "drag")
        && let Some(at) = current(bus, "anchor.position").and_then(|v| ll(&v))
    {
        out.push(Event {
            key: "anchor".into(),
            title: "ANCORA".into(),
            text: "la barca è fuori dal cerchio".into(),
            at,
            target: None,
        });
    }
    // per ultimo, sotto ogni allarme: la nave da guardare scelta sulla carta
    out.extend(look);
    out
}

/// La nave scelta con "Guarda" (scheda della nave sulla carta o nella pagina AIS), se c'è ancora.
fn looking(bus: &Bus, alarms: &[Event]) -> Option<Event> {
    let (id, until) = st(|s| s.look)?;
    let found = (now_ms() < until)
        .then(|| fresh(bus, "ais.targets"))
        .flatten()
        .and_then(|ts| {
            ts.as_array()?
                .iter()
                .find(|t| t["mmsi"].as_u64() == Some(id))
                .cloned()
        });
    let Some(t) = found else {
        // finito il tempo o nave sparita: si smette
        st(|s| s.look = None);
        return None;
    };
    let at = ll(&t)?;
    // già in allarme collisione: c'è già la telecamera su di lei
    if alarms.iter().any(|e| e.key == format!("ais:{}", t["mmsi"])) {
        return None;
    }
    let name = t["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("MMSI {id}"));
    Some(Event {
        // ogni "Guarda" ha la sua chiave: chiusa con la ✕, la volta dopo si riapre
        key: format!("look:{id}:{until}"),
        title: "TELECAMERA".into(),
        text: name.clone(),
        at,
        target: Some(json!({ "name": name, "lat": at.lat, "lon": at.lon,
            "cog": t["cog"], "sog": t["sog"], "heading": t["heading"],
            "kind": t["kind"], "shipType": t["shipType"] })),
    })
}

/// Sotto questa velocità (m/s, circa 1 nodo) la rotta del GPS è solo rumore.
const COG_MIN_SOG: f64 = 0.5;

/// Dove punta la prua (radianti, vera): prua vera, altrimenti magnetica (giroscopio) più la
/// variazione se c'è, altrimenti la rotta ma solo se la barca si muove.
fn heading(bus: &Bus) -> Option<f64> {
    let num = |p: &str| {
        fresh(bus, p)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
    };
    num("nav.heading")
        .or_else(|| {
            num("nav.headingMagnetic").map(|m| m + num("nav.magneticVariation").unwrap_or(0.0))
        })
        .or_else(|| num("nav.cog").filter(|_| num("nav.sog").is_some_and(|s| s >= COG_MIN_SOG)))
}

/// Gradi dalla prua verso il punto (0 prua, 90 dritta).
fn rel_bearing(bus: &Bus, at: LatLon) -> Option<f64> {
    let me = fresh(bus, "nav.position").and_then(|v| ll(&v))?;
    let hdg = heading(bus)?;
    let (_, b) = dist_brg(me, at);
    Some((b - hdg).to_degrees().rem_euclid(360.0))
}

fn angle_diff(a: f64, b: f64) -> f64 {
    ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs()
}

/// La telecamera da usare: quella col brandeggio che ci arriva, altrimenti la prima col brandeggio.
/// Per gli allarmi solo quelle che "si girano da sole verso gli allarmi"; per "Guarda" tutte.
fn pick(cams: &[Cam], bearing: Option<f64>, any: bool) -> Option<Cam> {
    let auto: Vec<&Cam> = cams
        .iter()
        .filter(|c| c.ptz && (any || c.auto_alarm))
        .collect();
    bearing
        .and_then(|b| auto.iter().find(|c| camptz::bearing_to_pan(c, b).is_some()))
        .or(auto.first())
        .map(|c| (*c).clone())
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/camalarm/silence", post(silence))
        .route("/api/v1/camalarm/look", post(look))
}

/// "Guarda": `{mmsi}` gira una telecamera col brandeggio verso quella nave e la segue (fino a 10
/// minuti o alla ✕). Un allarme vero ha sempre la precedenza.
async fn look(Json(b): Json<Value>) -> axum::response::Response {
    let Some(id) = b["mmsi"].as_u64() else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "manca la nave" })),
        )
            .into_response();
    };
    let none = if crate::demo::active() {
        crate::demo::cams().is_empty()
    } else {
        !all().iter().any(|c| c.ptz)
    };
    if none {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": if crate::demo::active() {
                "Nessuna telecamera demo accesa: scegline una in Setup → Sistema → Modalità dimostrazione"
            } else {
                "Nessuna telecamera col brandeggio: aggiungila in Setup → Telecamere"
            } })),
        )
            .into_response();
    }
    st(|s| {
        s.look = Some((id, now_ms() + LOOK_MS));
    });
    // la telecamera si gira al prossimo giro del controllo (ogni 2 secondi)
    Json(json!({ "ok": true })).into_response()
}

async fn silence(Json(b): Json<Value>) -> impl IntoResponse {
    let key = b["key"].as_str().unwrap_or("").to_string();
    let old = st(|s| {
        if key.starts_with("look:") {
            s.look = None;
        }
        s.silenced.insert(key.clone());
        if s.cur.as_ref().is_some_and(|c| c.ev.key == key) {
            s.cur.take()
        } else {
            None
        }
    });
    if let Some(c) = old {
        restore(c).await;
    }
    publish();
    Json(json!({ "ok": true }))
}

async fn restore(c: Cur) {
    if let Some(cs) = c.cam
        && cs.auto
        && let Some((x, y)) = cs.saved
        && camptz::manual_since(&cs.cam.id)
            .is_none_or(|d| d.as_millis() as u64 > now_ms().saturating_sub(c.since))
    {
        let _ = camptz::goto_xy(&cs.cam, x, y).await;
    }
}

/// La telecamera finta che vede la nave (prua o poppa, 90° per lato); se nessuna ci arriva, la
/// prima accesa con "fuori campo". Nessuna accesa: niente telecamera.
fn demo_cam(bearing: Option<f64>) -> Option<(&'static str, &'static str, bool)> {
    let cams = crate::demo::cams();
    let reach = |c: f64| bearing.is_some_and(|b| angle_diff(b, c) <= 90.0);
    cams.iter()
        .find(|(_, _, c)| reach(*c))
        .map(|(id, n, _)| (*id, *n, true))
        .or_else(|| cams.first().map(|(id, n, _)| (*id, *n, false)))
}

fn publish() {
    let Some(bus) = BUS.get() else { return };
    let demo = crate::demo::active();
    let own = demo
        .then(|| {
            let me = fresh(bus, "nav.position").and_then(|v| ll(&v))?;
            Some(json!({ "lat": me.lat, "lon": me.lon,
                         "heading": heading(bus).map(|h| h.to_degrees().rem_euclid(360.0)) }))
        })
        .flatten();
    let v = st(|s| {
        s.cur.as_ref().map(|c| {
            // Dimostrazione: una telecamera finta disegna la nave vista dal suo angolo.
            if demo
                && let Some(t) = &c.ev.target
                && let Some((id, name, reachable)) = demo_cam(c.bearing)
            {
                return json!({
                    "key": c.ev.key, "title": c.ev.title, "text": c.ev.text,
                    "bearing": c.bearing.map(|b| b.round()), "since": c.since,
                    "cam": { "id": id, "name": name, "reachable": reachable,
                             "auto": true, "demo": true },
                    "target": t, "own": own,
                });
            }
            json!({
                "key": c.ev.key, "title": c.ev.title, "text": c.ev.text,
                "bearing": c.bearing.map(|b| b.round()), "since": c.since,
                "cam": c.cam.as_ref().map(|cs| json!({ "id": cs.cam.id, "name": cs.cam.name,
                        "reachable": cs.reachable, "auto": cs.auto })),
            })
        })
    });
    bus.publish(
        &Source::new("telecamere", 20),
        [("alarm.camera", v.unwrap_or(Value::Null))],
    );
}

pub fn spawn(bus: Arc<Bus>) {
    let _ = BUS.set(bus.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            step(&bus).await;
        }
    });
}

async fn step(bus: &Bus) {
    let evs = events(bus);
    let active: HashSet<String> = evs.iter().map(|e| e.key.clone()).collect();
    let next = st(|s| {
        s.silenced.retain(|k| active.contains(k));
        evs.into_iter().find(|e| !s.silenced.contains(&e.key))
    });
    // allarme cambiato o finito: la telecamera torna dov'era
    let changed = st(|s| match (&s.cur, &next) {
        (Some(c), Some(n)) if c.ev.key == n.key => None,
        (None, None) => None,
        _ => Some(s.cur.take()),
    });
    if let Some(old) = changed {
        if let Some(o) = old {
            restore(o).await;
        }
        if let Some(n) = &next {
            let bearing = rel_bearing(bus, n.at);
            // In dimostrazione le telecamere vere restano ferme: c'è quella finta degli schermi.
            let cams = if crate::demo::active() { vec![] } else { all() };
            let cam = pick(&cams, bearing, n.key.starts_with("look:")).map(|c| CamSt {
                cam: c,
                saved: None,
                auto: true,
                pointed: None,
                reachable: false,
            });
            st(|s| {
                s.cur = Some(Cur {
                    ev: n.clone(),
                    since: now_ms(),
                    bearing,
                    cam,
                })
            });
        }
    }
    let Some(n) = next else {
        publish();
        return;
    };
    let bearing = rel_bearing(bus, n.at);
    let Some(mut cur) = st(|s| s.cur.clone()) else {
        return;
    };
    cur.bearing = bearing;
    // stesso allarme, bersaglio aggiornato (dove è ora la nave)
    cur.ev.target = n.target.clone();
    if let Some(cs) = cur.cam.as_mut() {
        let since_ms = now_ms().saturating_sub(cur.since);
        if camptz::manual_since(&cs.cam.id).is_some_and(|d| (d.as_millis() as u64) < since_ms) {
            cs.auto = false; // girata a mano dopo l'inizio dell'allarme: vince la mano
        }
        cs.reachable = bearing.is_some_and(|b| camptz::bearing_to_pan(&cs.cam, b).is_some());
        if cs.auto
            && let Some(b) = bearing
            && let Some(x) = camptz::bearing_to_pan(&cs.cam, b)
            && cs.pointed.is_none_or(|p| angle_diff(p, b) > REPOINT_DEG)
        {
            let pos = camptz::position(&cs.cam).await.ok();
            if cs.saved.is_none() {
                cs.saved = pos;
            }
            let y = cs.cam.horizon_y.or(pos.map(|p| p.1)).unwrap_or(0.0);
            if camptz::goto_xy(&cs.cam, x, y).await.is_ok() {
                cs.pointed = Some(b);
            }
        }
    }
    // nel frattempo può essere stato tacitato: si salva solo se è ancora lui
    st(|s| {
        if s.cur
            .as_ref()
            .is_some_and(|c| c.ev.key == cur.ev.key && c.since == cur.since)
        {
            s.cur = Some(cur);
        }
    });
    publish();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles() {
        assert!((angle_diff(350.0, 10.0) - 20.0).abs() < 1e-9);
        assert!((angle_diff(10.0, 350.0) - 20.0).abs() < 1e-9);
        assert!((angle_diff(90.0, 270.0) - 180.0).abs() < 1e-9);
    }

    #[test]
    fn heading_prefers_gyro_over_cog_at_rest() {
        let bus = Bus::new(Default::default());
        let s = Source::new("prova", 1);
        // fermi: rotta 12° (rumore), giroscopio 325° magnetico
        bus.publish(
            &s,
            [
                ("nav.cog", json!(12f64.to_radians())),
                ("nav.sog", json!(0.05)),
                ("nav.headingMagnetic", json!(325f64.to_radians())),
            ],
        );
        assert!((heading(&bus).unwrap().to_degrees() - 325.0).abs() < 1e-6);
        let bus = Bus::new(Default::default());
        bus.publish(
            &s,
            [
                ("nav.cog", json!(12f64.to_radians())),
                ("nav.sog", json!(0.05)),
            ],
        );
        assert!(heading(&bus).is_none());
        bus.publish(&s, [("nav.sog", json!(3.0))]);
        assert!((heading(&bus).unwrap().to_degrees() - 12.0).abs() < 1e-6);
    }

    #[test]
    fn demo_cameras_bow_and_stern() {
        // accese tutte e due (all'avvio c'è solo la prua; la poppa si accende dal Setup)
        crate::demo::set_stern_for_test(true);
        assert_eq!(
            demo_cam(Some(30.0)),
            Some(("demo-prua", "Prua (demo)", true))
        );
        assert_eq!(demo_cam(Some(300.0)).unwrap().0, "demo-prua");
        assert_eq!(demo_cam(Some(150.0)).unwrap().0, "demo-poppa");
        assert_eq!(demo_cam(None), Some(("demo-prua", "Prua (demo)", false)));
    }

    #[test]
    fn picks_a_camera_that_reaches() {
        let cams = crate::cameras::parse(&json!({ "list": [
            { "id": "poppa", "host": "1.2.3.4", "ptz": true, "autoAlarm": true, "mount": 180, "panMin": -90, "panMax": 90 },
            { "id": "prua", "host": "1.2.3.5", "ptz": true, "autoAlarm": true, "mount": 0, "panMin": -270, "panMax": 90 },
            { "id": "fissa", "host": "1.2.3.6" },
        ] }));
        assert_eq!(pick(&cams, Some(10.0), false).unwrap().id, "prua");
        assert_eq!(pick(&cams, Some(180.0), false).unwrap().id, "poppa");
        assert_eq!(pick(&cams, None, false).unwrap().id, "poppa");
        assert!(pick(&cams[2..], Some(0.0), false).is_none());
        // "Guarda" usa anche una telecamera che non si gira da sola verso gli allarmi
        let manual = crate::cameras::parse(&json!({ "list": [
            { "id": "prua", "host": "1.2.3.5", "ptz": true, "mount": 0 },
        ] }));
        assert!(pick(&manual, Some(10.0), false).is_none());
        assert_eq!(pick(&manual, Some(10.0), true).unwrap().id, "prua");
    }
}
