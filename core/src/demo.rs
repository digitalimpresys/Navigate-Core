//! Modalità dimostrazione: l'unico interruttore che accende le simulazioni.
//!
//! Il prodotto di bordo parte sempre senza dati inventati. Le simulazioni (barca simulata,
//! prova di rotta, pilota finto, quadro elettrico finto negli schermi) funzionano solo con la
//! dimostrazione accesa, che si accende dal Setup con l'accesso dell'amministratore e si spegne
//! da sola a ogni riavvio del core. Con la dimostrazione accesa ogni schermo mostra "DEMO".

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::info;

use crate::bus::Bus;

static ON: AtomicBool = AtomicBool::new(false);
static BUS: OnceLock<Arc<Bus>> = OnceLock::new();

/// La dimostrazione è accesa.
pub fn active() -> bool {
    ON.load(Ordering::SeqCst)
}

pub fn init(bus: Arc<Bus>, on: bool) {
    let _ = BUS.set(bus);
    if on {
        info!(
            "modalità dimostrazione accesa all'avvio (opzione --sim o [simulator] nella configurazione)"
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
    Json(json!({ "on": active() }))
}

async fn put_demo(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !crate::setup::admin(&headers) {
        return crate::setup::denied();
    }
    let Some(on) = b["on"].as_bool() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "manca on" })),
        )
            .into_response();
    };
    set(on);
    Json(json!({ "ok": true, "on": active() })).into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/demo", get(get_demo).put(put_demo))
}
