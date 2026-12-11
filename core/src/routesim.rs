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
use crate::waypoints::{LatLon, SIM_ARRIVAL_M, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
/// Al massimo 10×: a 12 nodi sono ~62 m al secondo. Un waypoint intermedio non si salta
/// comunque: la barca si ferma sopra finché la navigazione non passa al successivo.
pub const SCALE_MAX: f64 = 10.0;

/// Movimento vero: almeno `MOVING_READINGS` letture GPS **nuove** e consecutive sopra la soglia,
/// per almeno `MOVING_FOR` (al tavolo il GPS dà picchi fino a ~1,2 m/s per 1-3 s). Dopo un
/// movimento vero la prova resta vietata per un minuto.
const MOVING_READINGS: u32 = 5;
const MOVING_FOR: Duration = Duration::from_secs(5);
const MOVED_RECENTLY: Duration = Duration::from_secs(60);
/// Lo stato "fermata" resta con il motivo, ma con priorità più bassa della prova: una prova
/// rilanciata subito dopo pubblica il suo stato senza aspettare.
const STATUS_SOURCE: &str = "simulazione rotta (stato)";
const STATUS_PRIORITY: u8 = 1;

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Numero della prova (cambia a ogni avvio): la navigazione riparte dai dati salvati.
static SESSION: AtomicU64 = AtomicU64::new(0);
static MOTION: Mutex<Motion> = Mutex::new(Motion {
    last_ts: 0,
    count: 0,
    first_at: None,
    moved_at: None,
});

/// Letture del GPS vero sopra la soglia (orologio monotono: un cambio d'ora non conta).
struct Motion {
    /// ora (del bus) dell'ultima lettura contata: la stessa lettura non si conta due volte
    last_ts: u64,
    count: u32,
    first_at: Option<Instant>,
    moved_at: Option<Instant>,
}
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
    /// quando è partita (ms): i dati di navigazione di prima non valgono
    /// `route.nextWp` già sul bus all'avvio (calcolato prima della prova): non vale.
    stale_wp: Option<u64>,
}

fn lk() -> std::sync::MutexGuard<'static, Option<Sim>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Numero della prova in corso (o dell'ultima).
pub fn session() -> u64 {
    SESSION.load(Ordering::Relaxed)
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
    let max = if d < 2.0 * SIM_ARRIVAL_M {
        std::f64::consts::PI
    } else {
        (TURN_DEG_S * t).to_radians()
    };
    s.cog = (s.cog + err.clamp(-max, max)).rem_euclid(std::f64::consts::TAU);
    let mut m = s.speed_kn * KN * t;
    // Verso l'ultimo punto non si va oltre: al più metà della distanza per passo.
    if s.last {
        m = m.min((d * 0.5).max(1.0));
    } else if d < 2.0 * SIM_ARRIVAL_M {
        // Un waypoint intermedio non si salta: ci si ferma sopra finché la navigazione (che
        // guarda ogni secondo) non passa al successivo.
        m = m.min(d);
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
fn bus_target(bus: &Bus, stale: Option<u64>) -> Option<Option<(LatLon, bool)>> {
    let e = fresh(bus, "route.nextWp").filter(|e| Some(e.ts) != stale)?;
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

/// L'ultima velocità del GPS vero (anche se coperta dalla prova), se recente: (ora, m/s).
fn real_sog(bus: &Bus) -> Option<(u64, f64)> {
    let now = now_ms();
    [bus.get("nav.sog"), bus.outranked("nav.sog")]
        .into_iter()
        .flatten()
        .find(|e| !is_sim_source(&e.src) && now.saturating_sub(e.ts) <= FRESH_MS)
        .and_then(|e| Some((e.ts, e.value.as_f64()?)))
}

/// Il GPS vero dà una velocità recente (anche se coperta dalla prova)?
fn real_speed_known(bus: &Bus) -> bool {
    let now = now_ms();
    let ok = |e: crate::bus::Entry| {
        !is_sim_source(&e.src) && now.saturating_sub(e.ts) <= FRESH_MS && e.value.is_number()
    };
    bus.get("nav.sog").is_some_and(ok) || bus.outranked("nav.sog").is_some_and(ok)
}

/// Aggiorna il conteggio del movimento vero (a ogni giro, anche a prova spenta). Vero se la
/// barca si muove davvero o si è mossa così nell'ultimo minuto.
fn note_motion(bus: &Bus) -> bool {
    motion_at(bus, Instant::now())
}

fn motion_at(bus: &Bus, now: Instant) -> bool {
    let mut m = MOTION.lock().unwrap_or_else(|e| e.into_inner());
    match real_sog(bus) {
        None => (m.count, m.first_at) = (0, None),
        Some((ts, v)) if ts != m.last_ts => {
            m.last_ts = ts;
            if v > REAL_MOVING_MS {
                if m.count == 0 {
                    m.first_at = Some(now);
                }
                m.count += 1;
            } else {
                (m.count, m.first_at) = (0, None);
            }
        }
        Some(_) => {} // nessuna lettura nuova
    }
    if m.count >= MOVING_READINGS
        && m.first_at
            .is_some_and(|t| now.saturating_duration_since(t) >= MOVING_FOR)
    {
        m.moved_at = Some(now);
    }
    m.moved_at
        .is_some_and(|t| now.saturating_duration_since(t) <= MOVED_RECENTLY)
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
    if note_motion(&app.bus) {
        return Some(
            "Il GPS vero dice che la barca si muove (o si è mossa nell'ultimo minuto): la prova è solo per la barca ferma",
        );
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
                note_motion(&app.bus);
                continue;
            }
            if let Some(why) = blocked(&app) {
                tracing::warn!("simulazione di rotta fermata: {why}");
                stop(&app.bus, Some(why));
                continue;
            }
            // Tutto sotto il blocco: uno stop non può arrivare fra il calcolo e la pubblicazione.
            let mut g = lk();
            let Some(s) = g.as_mut() else { continue };
            let tgt = bus_target(&app.bus, s.stale_wp);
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
/// dal bus (torna il primo dato vero). `why`: perché si è fermata da sola (si mostra sugli
/// schermi). Restituisce se era accesa.
pub fn stop(bus: &Bus, why: Option<&str>) -> bool {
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
            ],
        );
        bus.release(SOURCE_NAME);
        // Lo stato con il motivo resta (da un'altra sorgente, che non si toglie).
        bus.publish(
            &Source::new(STATUS_SOURCE, STATUS_PRIORITY),
            [(
                "sim.route",
                json!({ "active": false, "stopped": why, "at": now_ms() }),
            )],
        );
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
    // Stessa regola della navigazione: `leg` vale solo se è proprio la tappa verso `dest`,
    // altrimenti la prima tappa verso `dest`.
    let legs: Vec<(Value, LatLon)> = ud["routes"]
        .as_array()
        .and_then(|rs| {
            rs.iter()
                .find(|r| !ud["route"].is_null() && r["id"] == ud["route"])
        })
        .and_then(|r| r["wps"].as_array())
        .map(|ids| {
            ids.iter()
                .filter_map(|id| wp(id).map(|p| (id.clone(), p)))
                .collect()
        })
        .unwrap_or_default();
    let route: Vec<LatLon> = legs.iter().map(|(_, p)| *p).collect();
    let leg = ud["leg"]
        .as_u64()
        .map(|l| l as usize)
        .filter(|&l| legs.get(l).is_some_and(|(id, _)| id == dest))
        .or_else(|| legs.iter().position(|(id, _)| id == dest));
    let last = leg.is_none_or(|l| l + 1 >= route.len());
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
    // Partire sul punto finale vuol dire essere già arrivati.
    if last && dist_brg(start, to).0 <= STOP_M {
        return Err(if real.is_some() {
            "La barca è già sulla destinazione (meno di 25 m): scegli un'altra destinazione"
        } else {
            "Senza la posizione della barca serve una rotta con almeno una tappa prima di questa"
        });
    }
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
            if !crate::demo::active() {
                return crate::demo::refused();
            }
            // I dati salvati si leggono fuori dai processi del server (il disco può essere lento).
            let store = app.userdata.clone();
            let ud = tokio::task::spawn_blocking(move || store.load())
                .await
                .ok()
                .and_then(|r| r.ok())
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .unwrap_or(Value::Null);
            let real = fresh(&app.bus, "nav.position")
                .filter(|e| {
                    !is_sim_source(&e.src) && e.value["sim"] != true && e.value["est"] != true
                })
                .and_then(|e| latlon(&e.value));
            // Con il GPS vero acceso serve anche la sua velocità: senza non si sa se si è fermi.
            if real.is_some() && !real_speed_known(&app.bus) {
                return err(
                    StatusCode::CONFLICT,
                    "Il GPS non dà la velocità: non si può verificare che la barca sia ferma",
                );
            }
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
            SESSION.fetch_add(1, Ordering::Relaxed);
            *g = Some(Sim {
                stale_wp: app.bus.get("route.nextWp").map(|e| e.ts),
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
            stop(&app.bus, None);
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
            stale_wp: None,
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
        // tappa salvata che non corrisponde alla destinazione: vale la prima tappa verso di lei
        let mut u = ud.clone();
        u["leg"] = json!(0);
        let (start, _, _) = plan(&u, None, false).unwrap();
        assert_eq!(start.lon, 10.0); // da A, non dal punto sbagliato
        // "Vai" senza GPS: partirebbe già arrivata, rifiutata; con il GPS va
        let mut u = ud.clone();
        u["route"] = Value::Null;
        u["leg"] = Value::Null;
        assert!(plan(&u, None, false).is_err());
        let boat = LatLon {
            lat: 42.99,
            lon: 10.0,
        };
        assert!(plan(&u, Some(boat), false).is_ok());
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
        assert!(stop(&bus, None));
        assert!(!active() && lk().is_none());
        assert!(bus.get("nav.position").is_none());
        assert_eq!(bus.get("sim.route").unwrap().value["active"], false);
        // il primo dato vero passa subito
        assert_eq!(
            bus.publish(&gps, [("nav.position", json!({ "lat": 5.0, "lon": 6.0 }))]),
            1
        );
        assert!(!stop(&bus, None));
    }

    #[test]
    fn an_intermediate_waypoint_is_never_jumped() {
        let to = LatLon {
            lat: 43.0,
            lon: 10.002,
        }; // ~160 m a est
        let mut s = sim(to, false);
        s.cog = std::f64::consts::FRAC_PI_2;
        s.speed_kn = 12.0;
        s.scale = 10.0;
        let mut min = f64::MAX;
        for _ in 0..40 {
            step(&mut s, 0.25);
            min = min.min(dist_brg(s.pos, to).0);
        }
        // arriva dentro il cerchio di arrivo della simulazione e ci resta
        assert!(min < 1.0, "{min}");
        assert!(dist_brg(s.pos, to).0 < SIM_ARRIVAL_M);
    }

    #[test]
    fn real_motion_is_seen_under_the_simulation() {
        let bus = Bus::new(Default::default());
        let src = Source::new(SOURCE_NAME, PRIORITY);
        bus.publish(&src, [("nav.sog", json!(0.0))]);
        assert!(real_sog(&bus).is_none());
        bus.publish(&Source::new("gps", 1), [("nav.sog", json!(2.0))]);
        assert_eq!(real_sog(&bus).map(|r| r.1), Some(2.0));
    }

    /// Un solo test tocca il conteggio globale del movimento.
    #[test]
    fn only_sustained_new_readings_count_as_motion() {
        let bus = Bus::new(Default::default());
        let gps = Source::new("gps", 1);
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        // Un picco da 1,2 m/s seguito da silenzio: la stessa lettura non si conta più volte.
        bus.publish(&gps, [("nav.sog", json!(1.2))]);
        for i in 0..20 {
            assert!(!motion_at(&bus, at(i as f64 * 0.25)));
        }
        // Tre secondi di picchi, poi una lettura bassa: niente.
        for i in 0..3 {
            std::thread::sleep(Duration::from_millis(2));
            bus.publish(&gps, [("nav.sog", json!(1.0))]);
            assert!(!motion_at(&bus, at(10.0 + i as f64)));
        }
        std::thread::sleep(Duration::from_millis(2));
        bus.publish(&gps, [("nav.sog", json!(0.1))]);
        assert!(!motion_at(&bus, at(13.0)));
        // Movimento vero: letture nuove ogni secondo per oltre 5 s.
        let mut moved = false;
        for i in 0..7 {
            std::thread::sleep(Duration::from_millis(2));
            bus.publish(&gps, [("nav.sog", json!(1.5))]);
            moved = motion_at(&bus, at(20.0 + i as f64));
            assert_eq!(moved, i >= 5, "lettura {i}");
        }
        assert!(moved);
        // Resta vietata per un minuto, poi si sblocca.
        std::thread::sleep(Duration::from_millis(2));
        bus.publish(&gps, [("nav.sog", json!(0.0))]);
        assert!(motion_at(&bus, at(70.0)));
        assert!(!motion_at(&bus, at(90.0)));
    }

    #[test]
    fn a_restart_right_after_stop_shows_its_state() {
        let bus = Bus::new(Default::default());
        bus.publish(
            &Source::new(STATUS_SOURCE, STATUS_PRIORITY),
            [("sim.route", json!({ "active": false, "stopped": null }))],
        );
        let n = bus.publish(
            &Source::new(SOURCE_NAME, PRIORITY),
            [
                (
                    "nav.position",
                    json!({ "lat": 1.0, "lon": 2.0, "sim": true }),
                ),
                ("sim.route", json!({ "active": true })),
            ],
        );
        assert_eq!(n, 2);
        assert_eq!(bus.get("sim.route").unwrap().value["active"], true);
    }

    #[test]
    fn sim_sources_are_recognised() {
        assert!(is_sim_source(SOURCE_NAME));
        assert!(is_sim_source(crate::sim::SOURCE_NAME));
        assert!(!is_sim_source("heltec"));
    }
}
