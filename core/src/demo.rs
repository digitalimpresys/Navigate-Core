//! Modalità dimostrazione: l'unico interruttore che accende le simulazioni.
//!
//! Il prodotto di bordo parte sempre senza dati inventati. Le simulazioni (barca simulata,
//! prova di rotta, pilota finto, quadro elettrico finto negli schermi) funzionano solo con la
//! dimostrazione accesa, che si accende dal Setup con l'accesso dell'amministratore e si spegne
//! da sola a ogni riavvio del core. Con la dimostrazione accesa ogni schermo mostra "DEMO".
//! Finché manca un codice di attivazione valido (licenza.rs) la dimostrazione è sempre accesa.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tracing::info;

use crate::bus::Bus;

static ON: AtomicBool = AtomicBool::new(false);
/// "Guida col giroscopio": la barca della dimostrazione va dove punta il giroscopio vero.
static GYRO: AtomicBool = AtomicBool::new(false);

/// "Simula perdita GPS": il simulatore smette di mandare la posizione (prua, log e vento
/// restano) per provare la navigazione stimata.
static GPS_OFF: AtomicBool = AtomicBool::new(false);

/// In dimostrazione il GPS simulato è spento.
pub fn gps_off() -> bool {
    active() && GPS_OFF.load(Ordering::Relaxed)
}

/// Telecamere finte della dimostrazione: a prua (accesa) e a poppa (spenta, si accende dal
/// Setup); ognuna gira di 180° (90 per lato).
static CAM_BOW: AtomicBool = AtomicBool::new(true);
static CAM_STERN: AtomicBool = AtomicBool::new(false);

/// Le telecamere finte accese: (id, nome, centro in gradi dalla prua).
pub fn cams() -> Vec<(&'static str, &'static str, f64)> {
    let mut v = vec![];
    if CAM_BOW.load(Ordering::Relaxed) {
        v.push(("demo-prua", "Prua (demo)", 0.0));
    }
    if CAM_STERN.load(Ordering::Relaxed) {
        v.push(("demo-poppa", "Poppa (demo)", 180.0));
    }
    v
}

#[cfg(test)]
pub fn set_stern_for_test(v: bool) {
    CAM_STERN.store(v, Ordering::Relaxed);
}

fn cams_json() -> Value {
    json!({ "bow": CAM_BOW.load(Ordering::Relaxed), "stern": CAM_STERN.load(Ordering::Relaxed) })
}

/// In dimostrazione la barca segue la prua del giroscopio vero (si gira a mano).
pub fn gyro_steer() -> bool {
    active() && GYRO.load(Ordering::Relaxed)
}
/// Velocità della dimostrazione (1 = tempo reale), come bit di un f64.
static SCALE: AtomicU64 = AtomicU64::new(0);
/// Velocità che si possono scegliere dal Setup.
pub const SCALES: [f64; 4] = [1.0, 5.0, 10.0, 30.0];

/// Quante volte più veloce del tempo reale va la dimostrazione.
pub fn time_scale() -> f64 {
    let v = f64::from_bits(SCALE.load(Ordering::Relaxed));
    if v >= 1.0 { v } else { 1.0 }
}
static BUS: OnceLock<Arc<Bus>> = OnceLock::new();

/// La dimostrazione è accesa.
pub fn active() -> bool {
    ON.load(Ordering::SeqCst)
}

pub fn init(bus: Arc<Bus>, on: bool, time_scale: f64) {
    SCALE.store(time_scale.to_bits(), Ordering::Relaxed);
    let _ = BUS.set(bus);
    if on {
        info!(
            "modalità dimostrazione accesa all'avvio (opzione --sim o nessun codice di attivazione)"
        );
    }
    ON.store(on, Ordering::SeqCst);
}

/// Accende o spegne. Allo spegnimento si fermano anche prova di rotta e pilota finto.
pub fn set(on: bool) {
    let was = ON.swap(on, Ordering::SeqCst);
    if was == on {
        return;
    }
    info!(
        "modalità dimostrazione {}",
        if on { "accesa" } else { "spenta" }
    );
    if !on {
        if let Some(b) = BUS.get() {
            crate::routesim::stop(b, Some("dimostrazione spenta"));
        }
        crate::autopilot::stop_demo();
        GPS_OFF.store(false, Ordering::Relaxed);
    }
}

/// Risposta per le funzioni che esistono solo in dimostrazione.
pub fn refused() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "ok": false, "error": "Disponibile solo in modalità dimostrazione (Setup → Sistema)" })),
    )
        .into_response()
}

async fn get_demo() -> Json<Value> {
    Json(
        json!({ "on": active(), "required": crate::licenza::demo_required(), "timeScale": time_scale(), "scales": SCALES,
                 "gyro": GYRO.load(Ordering::Relaxed), "gpsOff": GPS_OFF.load(Ordering::Relaxed), "cams": cams_json() }),
    )
}

async fn put_demo(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !crate::setup::admin(&headers) {
        return crate::setup::denied();
    }
    let scale = b
        .get("timeScale")
        .map(|v| v.as_f64().filter(|s| SCALES.contains(s)));
    if scale == Some(None) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "velocità non valida (1, 5, 10 o 30)" })),
        )
            .into_response();
    }
    if let Some(Some(s)) = scale {
        SCALE.store(s.to_bits(), Ordering::Relaxed);
    }
    if let Some(g) = b["gyro"].as_bool() {
        GYRO.store(g, Ordering::Relaxed);
    }
    if let Some(v) = b["gpsOff"].as_bool() {
        GPS_OFF.store(v, Ordering::Relaxed);
    }
    if let Some(v) = b["cams"]["bow"].as_bool() {
        CAM_BOW.store(v, Ordering::Relaxed);
    }
    if let Some(v) = b["cams"]["stern"].as_bool() {
        CAM_STERN.store(v, Ordering::Relaxed);
    }
    if let Some(on) = b["on"].as_bool() {
        if !on && crate::licenza::demo_required() {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "error": "Per uscire dalla dimostrazione serve il codice di attivazione (Setup → Attivazione)" })),
            )
                .into_response();
        }
        set(on);
    }
    Json(
        json!({ "ok": true, "on": active(), "timeScale": time_scale(),
                 "gyro": GYRO.load(Ordering::Relaxed), "gpsOff": GPS_OFF.load(Ordering::Relaxed), "cams": cams_json() }),
    )
    .into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/demo", get(get_demo).put(put_demo))
}
