//! NMEA 2000 dal ponte ESP32 attraverso la Heltec, per le barche senza la 8DI8DO.
//!
//! Il ponte (repository Esp-Now, `ponte-nmea2000`: ESP32 + transceiver CAN, solo ascolto) manda in
//! ESP-NOW gli strumenti e le navi AIS come frasi NMEA 0183. La Heltec con il firmware modem
//! 0.6.0 o successivo le passa come righe `N2K <frase>`; qui diventano dati del bus, con una
//! sorgente a parte (`n2k-ponte`) e una priorità sotto quella della Heltec: il ponte manda anche
//! la prua, e con un giroscopio acceso deve vincere il giroscopio.
//!
//! Da dove prendere l'NMEA 2000 si sceglie in Setup → Configurazione → NMEA 2000
//! (`hardware.n2k.source`: "board8" o "heltec"; senza una scelta valgono tutti e due).

use crate::bus::now_ms;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::Mutex;

pub const SOURCE_NAME: &str = "n2k-ponte";
/// Firmware del modem che passa il ponte.
const MIN_VERSION: (u32, u32, u32) = (0, 6, 0);

#[derive(Default)]
struct Bridge {
    mac: Option<String>,
    /// messaggi NMEA 2000 al secondo che il ponte sente sulla rete
    rate: u64,
    last_ms: u64,
}

static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge {
    mac: None,
    rate: 0,
    last_ms: 0,
});

fn bridge() -> std::sync::MutexGuard<'static, Bridge> {
    BRIDGE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `$PNVN2K,<contatore>,<messaggi al secondo>*hh`: il ponte c'è. `None` se è un'altra frase o è
/// rovinata.
fn hello_rate(nmea: &str) -> Option<u64> {
    let (data, sum) = nmea.trim().strip_prefix('$')?.split_once('*')?;
    let ck = data.bytes().fold(0u8, |a, b| a ^ b);
    if u8::from_str_radix(sum.get(..2)?, 16).ok()? != ck {
        return None;
    }
    let mut f = data.strip_prefix("PNVN2K,")?.split(',');
    f.next()?;
    f.next()?.parse().ok()
}

/// Vero se la frase era il segnale del ponte (e non un dato).
pub fn on_hello(nmea: &str) -> bool {
    if !nmea.trim_start().starts_with("$PNVN2K,") {
        return false;
    }
    if let Some(rate) = hello_rate(nmea) {
        let mut b = bridge();
        b.rate = rate;
        b.last_ms = now_ms();
    }
    true
}

/// Righe `# n2k ...` della Heltec: `on|off <mac|none> ...`, `paired with bridge <mac>`,
/// `waiting for a bridge`.
pub fn on_line(text: &str) {
    let Some(rest) = text.strip_prefix("# n2k ") else {
        return;
    };
    let f: Vec<&str> = rest.split_whitespace().collect();
    let mac = match f.as_slice() {
        ["paired", "with", "bridge", m] => m,
        ["on" | "off", m, _, _, _, _] => m,
        ["waiting", ..] => "none",
        _ => return,
    };
    bridge().mac = (mac != "none").then(|| mac.to_string());
}

/// `READY <versione> ...`: a un firmware che conosce il ponte si chiede quale ha agganciato.
pub fn on_ready(text: &str) {
    *bridge() = Bridge::default();
    if text
        .split_whitespace()
        .nth(1)
        .is_some_and(|v| crate::imupair::version_at_least(v, MIN_VERSION))
    {
        crate::imupair::send("N2K?");
    }
}

fn supported() -> Option<bool> {
    crate::imupair::modem_version()
        .map(|v| crate::imupair::version_at_least(&v, MIN_VERSION))
}

/// Per Setup → Configurazione.
pub fn status() -> Value {
    let b = bridge();
    json!({
        "firmware": crate::imupair::modem_version(),
        "supported": supported(),
        "mac": b.mac,
        "rate": b.rate,
        "lastAgeMs": (b.last_ms > 0).then(|| now_ms().saturating_sub(b.last_ms)),
    })
}

/// `{action: "pair"}`: la Heltec dimentica il ponte e prende il prossimo che sente.
async fn command(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    let bad = |code: StatusCode, msg: &str| {
        (code, Json(json!({ "ok": false, "error": msg }))).into_response()
    };
    if b["action"] != "pair" {
        return bad(StatusCode::BAD_REQUEST, "Azione sconosciuta");
    }
    match supported() {
        None => return bad(StatusCode::CONFLICT, "La Heltec non risponde"),
        Some(false) => {
            return bad(
                StatusCode::CONFLICT,
                "Serve il firmware 0.6.0 o successivo sulla Heltec",
            );
        }
        Some(true) => {}
    }
    if !crate::imupair::send("N2K PAIR") {
        return bad(StatusCode::CONFLICT, "La Heltec non è collegata");
    }
    *bridge() = Bridge::default();
    Json(json!({ "ok": true })).into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/hardware/n2k-bridge", post(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_and_status_lines() {
        // checksum calcolato come fa il ponte
        let body = "PNVN2K,123,45";
        let ck = body.bytes().fold(0u8, |a, b| a ^ b);
        assert_eq!(hello_rate(&format!("${body}*{ck:02X}")), Some(45));
        assert_eq!(hello_rate(&format!("${body}*{:02X}", ck ^ 1)), None);
        assert_eq!(hello_rate("$PNVIMU,1,3*00"), None);
        assert!(!on_hello("$IIMTW,17.5,C*00"));

        on_line("# n2k on 24:6f:28:aa:bb:cc 100 0 0 0");
        assert_eq!(bridge().mac.as_deref(), Some("24:6f:28:aa:bb:cc"));
        on_line("# n2k bad MAC");
        assert!(bridge().mac.is_some());
        on_line("# n2k waiting for a bridge");
        assert_eq!(bridge().mac, None);
        on_line("# n2k paired with bridge 24:6f:28:aa:bb:cd");
        assert_eq!(bridge().mac.as_deref(), Some("24:6f:28:aa:bb:cd"));
        on_line("# n2k on none 0 0 0 0");
        assert_eq!(bridge().mac, None);
    }
}
