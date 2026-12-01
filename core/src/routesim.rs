//! Simulazione di navigazione lungo la rotta impostata, **solo per le prove al tavolo**.
//!
//! Spenta a ogni avvio del core. Quando è accesa pubblica una posizione inventata che si muove
//! verso la destinazione (`route.nextWp`), con la priorità più alta: il GPS vero resta collegato
//! ma non si mescola. La navigazione del core (`waypoints`) fa il resto: distanza, rilevamento e
//! passaggio al waypoint successivo, come in mare. Prua, sbandamento e beccheggio restano quelli
//! del giroscopio vero, se c'è.
//!
//! Protezioni: non parte con l'ancora calata o con un MOB aperto; la posizione simulata non va in
//! aria via LoRa e non entra nella traccia (la sorgente è riconosciuta come simulata); un MOB
//! premuto durante la prova viene registrato come simulato e ferma la prova; allo stop la
//! posizione simulata sparisce subito dal bus.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use crate::onboard::Onboard;
use crate::waypoints::{LatLon, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const SOURCE_NAME: &str = "simulazione rotta";
/// Più preferita di qualunque sensore (le sorgenti partono da 1).
const PRIORITY: u8 = 0;
const TICK: Duration = Duration::from_millis(250);
const KN: f64 = 1852.0 / 3600.0;
/// Virata simulata: gradi al secondo (tempo simulato).
const TURN_DEG_S: f64 = 8.0;
/// Arrivati all'ultimo waypoint (o alla destinazione diretta) entro questa distanza ci si ferma.
const STOP_M: f64 = 25.0;
pub const SPEED_MIN_KN: f64 = 1.0;
pub const SPEED_MAX_KN: f64 = 15.0;
/// Al massimo 10×: a 15 nodi sono ~77 m al secondo, meno del doppio del raggio di arrivo, così la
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

fn status() -> Value {
    match &*lk() {
        Some(s) => json!({
            "active": true, "paused": s.paused, "arrived": s.arrived,
            "speedKn": s.speed_kn, "timeScale": s.scale,
        }),
        None => json!({ "active": false }),
    }
}

fn fresh(bus: &Bus, path: &str) -> Option<Value> {
    bus.get(path)
        .filter(|e| now_ms().saturating_sub(e.ts) <= FRESH_MS)
        .map(|e| e.value)
}

fn latlon(v: &Value) -> Option<LatLon> {
    Some(LatLon {
        lat: v["lat"].as_f64()?,
        lon: v["lon"].as_f64()?,
    })
}

/// Un passo avanti di `dt` secondi reali. Punta a `target`; `last` = è l'ultimo punto.
fn step(s: &mut Sim, dt: f64, target: Option<(LatLon, bool)>) {
    if s.paused || s.arrived {
        return;
    }
    let t = dt * s.scale;
    if let Some((to, last)) = target {
        let (d, brg) = dist_brg(s.pos, to);
        if last && d <= STOP_M {
            s.arrived = true;
            return;
        }
        let err = (brg - s.cog + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
            - std::f64::consts::PI;
        let max = (TURN_DEG_S * t).to_radians();
        s.cog = (s.cog + err.clamp(-max, max)).rem_euclid(std::f64::consts::TAU);
    }
    let m = s.speed_kn * KN * t;
    let dlat = m * s.cog.cos() / 111_320.0;
    let dlon = m * s.cog.sin() / (111_320.0 * s.pos.lat.to_radians().cos().max(0.01));
    s.pos = LatLon {
        lat: s.pos.lat + dlat,
        lon: s.pos.lon + dlon,
    };
}

/// Il punto da raggiungere secondo la navigazione del core, e se è l'ultimo della rotta.
fn target(bus: &Bus) -> Option<(LatLon, bool)> {
    let wp = fresh(bus, "route.nextWp")?;
    let to = latlon(&wp)?;
    let last = match (
        wp["index"].as_u64(),
        fresh(bus, "route.active").and_then(|r| r["waypoints"].as_array().map(|a| a.len())),
    ) {
        (Some(i), Some(n)) => i as usize + 1 >= n,
        _ => true, // destinazione diretta
    };
    Some((to, last))
}

pub fn spawn(bus: std::sync::Arc<Bus>) {
    tokio::spawn(async move {
        let src = Source::new(SOURCE_NAME, PRIORITY);
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if !active() {
                continue;
            }
            let tgt = target(&bus);
            let snap = {
                let mut g = lk();
                let Some(s) = g.as_mut() else { continue };
                step(s, TICK.as_secs_f64(), tgt);
                s.clone()
            };
            let moving = !snap.paused && !snap.arrived;
            bus.publish(
                &src,
                [
                    (
                        "nav.position",
                        json!({ "lat": snap.pos.lat, "lon": snap.pos.lon }),
                    ),
                    (
                        "nav.sog",
                        json!(if moving { snap.speed_kn * KN } else { 0.0 }),
                    ),
                    ("nav.cog", json!(snap.cog)),
                    ("sim.route", status()),
                ],
            );
        }
    });
}

/// Ferma la simulazione e toglie subito la posizione inventata (torna quella vera).
pub fn stop(bus: &Bus, app: Option<&Onboard>) -> bool {
    let was = ACTIVE.swap(false, Ordering::Relaxed);
    *lk() = None;
    if was {
        bus.release(SOURCE_NAME);
        if let Some(a) = app {
            a.pos.clear();
        }
        bus.publish(
            &Source::new(SOURCE_NAME, PRIORITY),
            [("sim.route", json!({ "active": false }))],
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
    Json(status())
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
            if active() {
                return err(StatusCode::CONFLICT, "La simulazione è già accesa");
            }
            if app.anchor.get().is_some() || app.anchor.unknown() {
                return err(
                    StatusCode::CONFLICT,
                    "Ancora calata (o stato dell'ancora sconosciuto): salpa prima di simulare",
                );
            }
            if app.mob.any_open() || app.mob.unknown() {
                return err(
                    StatusCode::CONFLICT,
                    "C'è un MOB aperto (o da verificare): chiudilo prima di simulare",
                );
            }
            let Some((to, _)) = target(&app.bus) else {
                return err(
                    StatusCode::CONFLICT,
                    "Nessuna destinazione: scegli una rotta da seguire (o un waypoint con Vai)",
                );
            };
            let real = fresh(&app.bus, "nav.position").and_then(|v| latlon(&v));
            // Partenza: dalla barca, oppure dal waypoint prima della tappa in corso.
            let start = if b["from"] == "boat" {
                real
            } else {
                let wp = fresh(&app.bus, "route.nextWp");
                let prev = wp.as_ref().and_then(|w| w["index"].as_u64()).and_then(|i| {
                    let wps = fresh(&app.bus, "route.active")?;
                    let a = wps["waypoints"].as_array()?;
                    latlon(&a[(i as usize).saturating_sub(1).min(a.len().checked_sub(1)?)])
                });
                prev.or(real)
            };
            let Some(pos) = start else {
                return err(
                    StatusCode::CONFLICT,
                    "Nessun punto di partenza: serve una posizione della barca o una rotta",
                );
            };
            let cog = dist_brg(pos, to).1;
            *lk() = Some(Sim {
                pos,
                cog,
                speed_kn: speed.unwrap_or(5.0),
                scale: scale.unwrap_or(1.0),
                paused: false,
                arrived: false,
            });
            app.pos.clear();
            ACTIVE.store(true, Ordering::Relaxed);
            tracing::warn!("simulazione di rotta ACCESA (prove al tavolo)");
        }
        Some("stop") => {
            stop(&app.bus, Some(&app));
        }
        Some(a @ ("pause" | "resume" | "set")) => {
            let mut g = lk();
            let Some(s) = g.as_mut() else {
                return err(StatusCode::CONFLICT, "La simulazione è spenta");
            };
            match a {
                "pause" => s.paused = true,
                "resume" => s.paused = false,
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
    Json(json!({ "ok": true, "sim": status() })).into_response()
}

pub fn router(app: Onboard) -> Router {
    Router::new()
        .route("/api/v1/sim/route", get(get_status))
        .route("/api/v1/sim/route", post(command))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim() -> Sim {
        Sim {
            pos: LatLon {
                lat: 43.0,
                lon: 10.0,
            },
            cog: 0.0,
            speed_kn: 6.0,
            scale: 1.0,
            paused: false,
            arrived: false,
        }
    }

    #[test]
    fn goes_towards_the_target_and_stops_at_the_last() {
        let to = LatLon {
            lat: 43.0,
            lon: 10.01,
        }; // ~810 m a est
        let mut s = sim();
        let d0 = dist_brg(s.pos, to).0;
        for _ in 0..40 {
            step(&mut s, 1.0, Some((to, true)));
        }
        assert!(dist_brg(s.pos, to).0 < d0);
        // dopo la virata punta a est
        assert!((s.cog - std::f64::consts::FRAC_PI_2).abs() < 0.1);
        s.scale = 10.0;
        for _ in 0..100 {
            step(&mut s, 1.0, Some((to, true)));
        }
        assert!(s.arrived);
        let p = s.pos;
        step(&mut s, 1.0, Some((to, true)));
        assert_eq!((p.lat, p.lon), (s.pos.lat, s.pos.lon));
    }

    #[test]
    fn pause_holds_the_position() {
        let mut s = sim();
        s.paused = true;
        let p = s.pos;
        step(&mut s, 1.0, None);
        assert_eq!((p.lat, p.lon), (s.pos.lat, s.pos.lon));
        s.paused = false;
        step(&mut s, 1.0, None);
        assert!(s.pos.lat > p.lat); // rotta nord, 6 nodi
    }

    #[test]
    fn sim_sources_are_recognised() {
        assert!(is_sim_source(SOURCE_NAME));
        assert!(is_sim_source(crate::sim::SOURCE_NAME));
        assert!(!is_sim_source("heltec"));
    }
}
