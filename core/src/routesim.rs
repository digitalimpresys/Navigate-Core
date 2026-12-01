//! Simulazione di navigazione lungo la rotta impostata, **solo per le prove al tavolo**.
//!
//! Spenta a ogni avvio del core. Quando è accesa pubblica una posizione inventata (segnata
//! `sim: true`) che si muove verso la destinazione, con la priorità più alta: il GPS vero resta
//! collegato ma non si mescola. La navigazione del core (`waypoints`) calcola distanza,
//! rilevamento e passaggio al waypoint successivo, ma durante la prova l'avanzamento resta in
//! memoria: i dati salvati (destinazione, tappa) non cambiano. Prua, sbandamento e beccheggio
//! restano quelli del giroscopio vero, se c'è.
//!
//! Protezioni:
//! - non parte con l'ancora calata (o in salvataggio, o sconosciuta), con un MOB aperto (o
//!   sconosciuto), o se il GPS vero dice che la barca si muove; si ferma da sola se una di queste
//!   cose succede durante la prova (anche per comandi arrivati insieme all'avvio);
//! - un MOB premuto durante la prova viene registrato come simulato e ferma la prova;
//! - la posizione inventata non va in aria via LoRa e non entra nella traccia;
//! - allo stop si pubblicano posizione, fix, velocità e rotta vuote e i valori della prova
//!   spariscono dal bus: torna il primo dato vero. Avvio, giro e stop usano lo stesso blocco,
//!   quindi dopo lo stop non si pubblica più niente.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use crate::onboard::Onboard;
use crate::waypoints::{ARRIVAL_M, LatLon, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const SOURCE_NAME: &str = "simulazione rotta";
/// Più preferita di qualunque sensore (le sorgenti configurate hanno almeno 1).
const PRIORITY: u8 = 0;
const TICK: Duration = Duration::from_millis(250);
const KN: f64 = 1852.0 / 3600.0;
/// Virata simulata: gradi al secondo (tempo simulato); vicino al punto la prua va dritta su di lui.
const TURN_DEG_S: f64 = 8.0;
/// Arrivati all'ultimo waypoint (o alla destinazione diretta) entro questa distanza ci si ferma.
const STOP_M: f64 = 25.0;
/// Con il GPS vero oltre questa velocità la barca si muove davvero: niente prova (~1 nodo).
const REAL_MOVING_MS: f64 = 0.5;
pub const SPEED_MIN_KN: f64 = 1.0;
pub const SPEED_MAX_KN: f64 = 12.0;
/// Al massimo 10×: a 12 nodi sono ~62 m al secondo, meno del raggio di arrivo (92,6 m), così la
/// navigazione del core (che guarda ogni secondo) vede sempre l'arrivo al waypoint.
pub const SCALE_MAX: f64 = 10.0;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<Sim>> = Mutex::new(None);

#[derive(Clone, Debug)]
struct Sim {
    pos: LatLon,
    /// rotta seguita (radianti, vera)
    cog: f64,
    speed_kn: f64,
    scale: f64,
    paused: bool,
    arrived: bool,
    /// punto verso cui va, e se è l'ultimo
    to: LatLon,
    last: bool,
    /// perché è ferma (senza destinazione, ...)
    note: Option<&'static str>,
}

fn lk() -> std::sync::MutexGuard<'static, Option<Sim>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// La simulazione di rotta è accesa (anche in pausa)?
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Sorgenti la cui posizione è inventata (simulatore NMEA o simulazione di rotta).
pub fn is_sim_source(name: &str) -> bool {
    name == SOURCE_NAME || name == crate::sim::SOURCE_NAME
}

fn status_of(s: &Option<Sim>) -> Value {
    match s {
        Some(s) => json!({
            "active": true, "paused": s.paused, "arrived": s.arrived, "note": s.note,
            "speedKn": s.speed_kn, "timeScale": s.scale,
        }),
        None => json!({ "active": false }),
    }
}

fn fresh(bus: &Bus, path: &str) -> Option<crate::bus::Entry> {
    bus.get(path)
        .filter(|e| now_ms().saturating_sub(e.ts) <= FRESH_MS)
}

fn latlon(v: &Value) -> Option<LatLon> {
    Some(LatLon {
        lat: v["lat"].as_f64()?,
        lon: v["lon"].as_f64()?,
    })
}

/// Un passo avanti di `dt` secondi reali verso `s.to`.
fn step(s: &mut Sim, dt: f64) {
    if s.paused || s.arrived {
        return;
    }
    let t = dt * s.scale;
    let (d, brg) = dist_brg(s.pos, s.to);
    if s.last && d <= STOP_M {
        s.arrived = true;
        return;
    }
    let err = (brg - s.cog + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
        - std::f64::consts::PI;
    // Vicino al punto si punta dritti (niente giri attorno al waypoint).
    let max = if d < 2.0 * ARRIVAL_M {
        std::f64::consts::PI
    } else {
        (TURN_DEG_S * t).to_radians()
    };
    s.cog = (s.cog + err.clamp(-max, max)).rem_euclid(std::f64::consts::TAU);
    let mut m = s.speed_kn * KN * t;
    // Verso l'ultimo punto non si va oltre: al più metà della distanza per passo.
    if s.last {
        m = m.min((d * 0.5).max(1.0));
    }
    let dlat = m * s.cog.cos() / 111_320.0;
    let dlon = m * s.cog.sin() / (111_320.0 * s.pos.lat.to_radians().cos().max(0.01));
    s.pos = LatLon {
        lat: s.pos.lat + dlat,
        lon: s.pos.lon + dlon,
    };
}

/// Il punto da raggiungere secondo la navigazione del core (calcolato sulla posizione della
/// prova), e se è l'ultimo. `Some(None)`: la navigazione dice che non c'è destinazione.
fn bus_target(bus: &Bus) -> Option<Option<(LatLon, bool)>> {
    let e = fresh(bus, "route.nextWp")?;
    if e.value.is_null() {
        return Some(None);
    }
    let to = latlon(&e.value)?;
    let last = match (
        e.value["index"].as_u64(),
        fresh(bus, "route.active").and_then(|r| r.value["waypoints"].as_array().map(|a| a.len())),
    ) {
        (Some(i), Some(n)) => i as usize + 1 >= n,
        _ => true, // destinazione diretta
    };
    Some(Some((to, last)))
}

/// Il GPS vero (anche se coperto dalla prova) dice che la barca si muove?
fn real_moving(bus: &Bus) -> bool {
    let now = now_ms();
    let moving = |e: crate::bus::Entry| {
        !is_sim_source(&e.src)
            && now.saturating_sub(e.ts) <= FRESH_MS
            && e.value.as_f64().is_some_and(|v| v > REAL_MOVING_MS)
    };
    bus.get("nav.sog").is_some_and(moving) || bus.outranked("nav.sog").is_some_and(moving)
}

/// Perché la prova non può andare avanti (ancora, MOB, barca in movimento), se c'è un motivo.
fn blocked(app: &Onboard) -> Option<&'static str> {
    if app.anchor.get().is_some() || app.anchor.unknown() || app.anchor.saving() {
        return Some(
            "Ancora calata (o in salvataggio, o stato sconosciuto): salpa prima di simulare",
        );
    }
    if app.mob.any_open() || app.mob.unknown() {
        return Some("C'è un MOB aperto (o da verificare): chiudilo prima di simulare");
    }
    if real_moving(&app.bus) {
        return Some("Il GPS vero dice che la barca si muove: la prova è solo per la barca ferma");
    }
    None
}

pub fn spawn(app: Onboard) {
    tokio::spawn(async move {
        let src = Source::new(SOURCE_NAME, PRIORITY);
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if !active() {
                continue;
            }
            if let Some(why) = blocked(&app) {
                tracing::warn!("simulazione di rotta fermata: {why}");
                stop(&app.bus);
                continue;
            }
            let tgt = bus_target(&app.bus);
            // Tutto sotto il blocco: uno stop non può arrivare fra il calcolo e la pubblicazione.
            let mut g = lk();
            let Some(s) = g.as_mut() else { continue };
            match tgt {
                Some(Some((to, last))) => {
                    if dist_brg(to, s.to).0 > 1.0 || last != s.last {
                        s.arrived = false; // destinazione nuova
                    }
                    (s.to, s.last, s.note) = (to, last, None);
                }
                Some(None) => {
                    // Destinazione tolta: ferma, con il motivo.
                    s.note = Some("nessuna destinazione: scegli una rotta o un waypoint");
                }
                None => {}
            }
            if s.note.is_none() {
                step(s, TICK.as_secs_f64());
            }
            let moving = !s.paused && !s.arrived && s.note.is_none();
            let st = status_of(&g);
            let s = g.as_ref().expect("c'è");
            app.bus.publish(
                &src,
                [
                    (
                        "nav.position",
                        json!({ "lat": s.pos.lat, "lon": s.pos.lon, "sim": true }),
                    ),
                    ("nav.sog", json!(if moving { s.speed_kn * KN } else { 0.0 })),
                    ("nav.cog", json!(s.cog)),
                    ("sim.route", st),
                ],
            );
            drop(g);
        }
    });
}

/// Ferma la simulazione: posizione, fix, velocità e rotta della prova si svuotano e spariscono
/// dal bus (torna il primo dato vero). Restituisce se era accesa.
pub fn stop(bus: &Bus) -> bool {
    let mut g = lk();
    let was = ACTIVE.swap(false, Ordering::Relaxed);
    *g = None;
    if was {
        bus.publish(
            &Source::new(SOURCE_NAME, PRIORITY),
            [
                ("nav.position", Value::Null),
                ("nav.fix", Value::Null),
                ("nav.sog", Value::Null),
                ("nav.cog", Value::Null),
                ("sim.route", json!({ "active": false })),
            ],
        );
        bus.release(SOURCE_NAME);
        tracing::info!("simulazione di rotta fermata");
    }
    was
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

async fn get_status() -> Json<Value> {
    Json(status_of(&lk()))
}

/// Partenza e primo punto dai dati salvati (destinazione, rotta, tappa): non serve una
/// posizione. `from_boat`: si parte dalla posizione vera della barca.
fn plan(
    ud: &Value,
    real: Option<LatLon>,
    from_boat: bool,
) -> Result<(LatLon, LatLon, bool), &'static str> {
    let wp = |id: &Value| {
        ud["wps"]
            .as_array()?
            .iter()
            .find(|w| w["id"] == *id)
            .and_then(latlon)
    };
    let dest = &ud["dest"];
    let to = (!dest.is_null())
        .then(|| wp(dest))
        .flatten()
        .ok_or("Nessuna destinazione: scegli una rotta da seguire (o un waypoint con Vai)")?;
    let route: Vec<LatLon> = ud["routes"]
        .as_array()
        .and_then(|rs| {
            rs.iter()
                .find(|r| !ud["route"].is_null() && r["id"] == ud["route"])
        })
        .and_then(|r| r["wps"].as_array())
        .map(|ids| ids.iter().filter_map(wp).collect())
        .unwrap_or_default();
    let leg = ud["leg"].as_u64().map(|l| l as usize);
    let last = route.is_empty() || leg.is_some_and(|l| l + 1 >= route.len());
    let start = if from_boat {
        real.ok_or(
            "Nessuna posizione vera della barca: scegli la partenza dall'inizio della tappa",
        )?
    } else {
        match leg {
            Some(l) if l > 0 && l < route.len() => route[l - 1],
            // Prima tappa o destinazione diretta: dalla barca se c'è, altrimenti dal punto stesso.
            _ => real.unwrap_or(to),
        }
    };
    Ok((start, to, last))
}

/// `{action: "start"|"pause"|"resume"|"stop"|"set", from: "route"|"boat", speedKn, timeScale}`
async fn command(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let speed = b["speedKn"]
        .as_f64()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(SPEED_MIN_KN, SPEED_MAX_KN));
    let scale = b["timeScale"]
        .as_f64()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(1.0, SCALE_MAX));
    match b["action"].as_str() {
        Some("start") => {
            // I dati salvati si leggono fuori dai processi del server (il disco può essere lento).
            let store = app.userdata.clone();
            let ud = tokio::task::spawn_blocking(move || store.load())
                .await
                .ok()
                .and_then(|r| r.ok())
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .unwrap_or(Value::Null);
            let real = fresh(&app.bus, "nav.position")
                .filter(|e| !is_sim_source(&e.src) && e.value["sim"] != true)
                .and_then(|e| latlon(&e.value));
            let (start, to, last) = match plan(&ud, real, b["from"] == "boat") {
                Ok(p) => p,
                Err(e) => return err(StatusCode::CONFLICT, e),
            };
            // Controllo e avvio sotto lo stesso blocco del giro e dello stop.
            let mut g = lk();
            if active() {
                return err(StatusCode::CONFLICT, "La simulazione è già accesa");
            }
            if let Some(why) = blocked(&app) {
                return err(StatusCode::CONFLICT, why);
            }
            *g = Some(Sim {
                pos: start,
                cog: dist_brg(start, to).1,
                speed_kn: speed.unwrap_or(5.0),
                scale: scale.unwrap_or(1.0),
                paused: false,
                arrived: false,
                to,
                last,
                note: None,
            });
            ACTIVE.store(true, Ordering::Relaxed);
            drop(g);
            tracing::warn!("simulazione di rotta ACCESA (prove al tavolo)");
        }
        Some("stop") => {
            stop(&app.bus);
        }
        Some(a @ ("pause" | "resume" | "set")) => {
            let mut g = lk();
            let Some(s) = g.as_mut() else {
                return err(StatusCode::CONFLICT, "La simulazione è spenta");
            };
            match a {
                "pause" => s.paused = true,
                "resume" => {
                    s.paused = false;
                    s.arrived = false;
                }
                _ => {}
            }
            if let Some(v) = speed {
                s.speed_kn = v;
            }
            if let Some(v) = scale {
                s.scale = v;
            }
        }
        _ => return err(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    }
    Json(json!({ "ok": true, "sim": status_of(&lk()) })).into_response()
}

pub fn router(app: Onboard) -> Router {
    Router::new()
        .route("/api/v1/sim/route", get(get_status).post(command))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: LatLon = LatLon {
        lat: 43.0,
        lon: 10.0,
    };

    fn sim(to: LatLon, last: bool) -> Sim {
        Sim {
            pos: START,
            cog: 0.0,
            speed_kn: 6.0,
            scale: 1.0,
            paused: false,
            arrived: false,
            to,
            last,
            note: None,
        }
    }

    #[test]
    fn goes_towards_the_target_and_stops_at_the_last() {
        let to = LatLon {
            lat: 43.0,
            lon: 10.01,
        }; // ~810 m a est
        let mut s = sim(to, true);
        let d0 = dist_brg(s.pos, to).0;
        for _ in 0..40 {
            step(&mut s, 1.0);
        }
        assert!(dist_brg(s.pos, to).0 < d0);
        assert!((s.cog - std::f64::consts::FRAC_PI_2).abs() < 0.1);
        s.scale = 10.0;
        for _ in 0..100 {
            step(&mut s, 1.0);
        }
        assert!(s.arrived);
        let p = s.pos;
        step(&mut s, 1.0);
        assert_eq!((p.lat, p.lon), (s.pos.lat, s.pos.lon));
    }

    /// Ultima tappa corta, partenza con la prua opposta, velocità e scala massime: arriva sempre
    /// (niente giri senza fine attorno al punto).
    #[test]
    fn never_circles_the_last_waypoint() {
        for deg in (0..360).step_by(15) {
            for dist in [30.0, 60.0, 100.0, 150.0, 300.0] {
                let b = (deg as f64).to_radians();
                let to = LatLon {
                    lat: START.lat + dist * b.cos() / 111_320.0,
                    lon: START.lon + dist * b.sin() / (111_320.0 * START.lat.to_radians().cos()),
                };
                let mut s = sim(to, true);
                s.cog = b + std::f64::consts::PI; // prua opposta
                s.speed_kn = SPEED_MAX_KN;
                s.scale = SCALE_MAX;
                for _ in 0..400 {
                    step(&mut s, 0.25);
                }
                assert!(s.arrived, "non arrivata: {deg}° {dist} m");
            }
        }
    }

    #[test]
    fn pause_holds_the_position() {
        let mut s = sim(
            LatLon {
                lat: 44.0,
                lon: 10.0,
            },
            true,
        );
        s.paused = true;
        let p = s.pos;
        step(&mut s, 1.0);
        assert_eq!((p.lat, p.lon), (s.pos.lat, s.pos.lon));
        s.paused = false;
        step(&mut s, 1.0);
        assert!(s.pos.lat > p.lat); // rotta nord, 6 nodi
    }

    #[test]
    fn plan_needs_no_position() {
        let ud = json!({
            "wps": [
                { "id": 1, "name": "A", "lat": 43.0, "lon": 10.0 },
                { "id": 2, "name": "B", "lat": 43.0, "lon": 10.01 },
                { "id": 3, "name": "C", "lat": 43.01, "lon": 10.01 }
            ],
            "routes": [{ "id": 7, "name": "Giro", "wps": [1, 2, 3] }],
            "dest": 2, "route": 7, "leg": 1
        });
        // seconda tappa, senza GPS: dal waypoint prima
        let (start, to, last) = plan(&ud, None, false).unwrap();
        assert_eq!((start.lon, to.lon, last), (10.0, 10.01, false));
        // dalla barca senza posizione: rifiutata
        assert!(plan(&ud, None, true).is_err());
        // prima tappa senza GPS: dal punto stesso
        let mut u = ud.clone();
        u["dest"] = json!(1);
        u["leg"] = json!(0);
        let (start, to, _) = plan(&u, None, false).unwrap();
        assert_eq!((start.lat, start.lon), (to.lat, to.lon));
        // ultima tappa
        let mut u = ud.clone();
        u["dest"] = json!(3);
        u["leg"] = json!(2);
        assert!(plan(&u, None, false).unwrap().2);
        // senza destinazione
        let mut u = ud.clone();
        u["dest"] = Value::Null;
        assert!(plan(&u, None, false).is_err());
    }

    #[test]
    fn stop_empties_the_position_and_nothing_follows() {
        let bus = Bus::new(Default::default());
        let src = Source::new(SOURCE_NAME, PRIORITY);
        *lk() = Some(sim(START, true));
        ACTIVE.store(true, Ordering::Relaxed);
        bus.publish(
            &src,
            [(
                "nav.position",
                json!({ "lat": 1.0, "lon": 2.0, "sim": true }),
            )],
        );
        // un GPS vero non passa finché c'è la prova
        let gps = Source::new("gps", 1);
        assert_eq!(
            bus.publish(&gps, [("nav.position", json!({ "lat": 5.0, "lon": 6.0 }))]),
            0
        );
        assert!(stop(&bus));
        assert!(!active() && lk().is_none());
        assert!(bus.get("nav.position").is_none());
        // il primo dato vero passa subito
        assert_eq!(
            bus.publish(&gps, [("nav.position", json!({ "lat": 5.0, "lon": 6.0 }))]),
            1
        );
        assert!(!stop(&bus));
    }

    #[test]
    fn real_motion_is_seen_under_the_simulation() {
        let bus = Bus::new(Default::default());
        let src = Source::new(SOURCE_NAME, PRIORITY);
        bus.publish(&src, [("nav.sog", json!(0.0))]);
        assert!(!real_moving(&bus));
        bus.publish(&Source::new("gps", 1), [("nav.sog", json!(2.0))]);
        assert!(real_moving(&bus));
    }

    #[test]
    fn sim_sources_are_recognised() {
        assert!(is_sim_source(SOURCE_NAME));
        assert!(is_sim_source(crate::sim::SOURCE_NAME));
        assert!(!is_sim_source("heltec"));
    }
}
