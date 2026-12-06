//! Uscite delle schede I/O comandate dal pannello di guida.
//!
//! GET  /api/v1/io       stato delle schede: collegata, ingressi e uscite (stringhe di 0 e 1)
//! POST /api/v1/io/out   { "id": "M1", "on": true }  accende o spegne un'uscita
//!
//! Chi è al timone può comandare solo le uscite che l'amministratore ha messo nel pannello di
//! guida (Setup); con l'accesso al Setup si possono comandare tutte. Lo stato vero arriva dalla
//! scheda (riga "state"), il pannello mostra quello.

use crate::{setup, sources};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Map, Value, json};

/// Lettera delle uscite → nome della sorgente nel core.toml e numero di uscite.
/// M = 8DI8DO (master), A = estensione dei servizi (modbus16relays).
const BOARDS: [(char, &str, u32); 2] = [('M', "master", 8), ('A', "servizi", 16)];

/// "M3" → ("master", 3)
fn parse(id: &str) -> Option<(&'static str, u32)> {
    let mut c = id.chars();
    let letter = c.next()?;
    let n: u32 = c.as_str().parse().ok()?;
    BOARDS
        .iter()
        .find(|(l, _, max)| *l == letter && (1..=*max).contains(&n))
        .map(|(_, name, _)| (*name, n))
}

async fn get_io() -> Json<Value> {
    let mut out = Map::new();
    for b in sources::io_boards() {
        let (di, dout) = b.io_bits();
        out.insert(
            b.source.name.to_string(),
            json!({ "connected": b.view().connected && !dout.is_empty(), "di": di, "do": dout }),
        );
    }
    Json(Value::Object(out))
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

async fn set_out(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let id = b["id"].as_str().unwrap_or("");
    let Some(on) = b["on"].as_bool() else {
        return err(StatusCode::BAD_REQUEST, "manca on: true o false");
    };
    let Some((board, ch)) = parse(id) else {
        return err(StatusCode::BAD_REQUEST, "uscita sconosciuta");
    };
    if crate::selector::owns(id) {
        return err(
            StatusCode::CONFLICT,
            "Uscita del selettore batterie: si comanda dal selettore (mai le due batterie insieme)",
        );
    }
    if !setup::in_panel(id) && !setup::admin(&headers) {
        return err(
            StatusCode::FORBIDDEN,
            "Uscita non nel pannello di guida: la aggiunge l'amministratore nel Setup",
        );
    }
    let Some(input) = sources::io_board(board) else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "scheda non configurata nel core",
        );
    };
    let line = json!({ "t": "do", "ch": ch, "on": on }).to_string();
    if !input.io_send(line) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "scheda non collegata");
    }
    tracing::info!("uscita {id} {}", if on { "accesa" } else { "spenta" });
    Json(json!({ "ok": true })).into_response()
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/io", routing::get(get_io))
        .route("/api/v1/io/out", routing::post(set_out))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn ids() {
        assert_eq!(parse("M1"), Some(("master", 1)));
        assert_eq!(parse("M8"), Some(("master", 8)));
        assert_eq!(parse("M9"), None);
        assert_eq!(parse("M0"), None);
        assert_eq!(parse("A16"), Some(("servizi", 16)));
        assert_eq!(parse("A17"), None);
        assert_eq!(parse("B1"), None);
        assert_eq!(parse(""), None);
    }
}
