//! Rete esterna (Meshtastic o MeshCore) tramite il programma Navigate Core Chimera.
//!
//! Chimera gira a parte sullo stesso Raspberry e risponde solo in locale; qui lo si interroga e si
//! passa il risultato alle pagine. Solo lettura. Questi nodi NON entrano in `ais.targets`: la loro
//! posizione è indicativa (vecchia o volutamente imprecisa) e non deve dare allarmi di collisione.
//! Se Chimera manca o si ferma, il resto del core non se ne accorge.

use axum::response::Json;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

const ADDR: &str = "127.0.0.1:8095";
const TIMEOUT: Duration = Duration::from_secs(3);
/// Più schermi insieme: Chimera si interroga al massimo ogni 2 secondi.
const CACHE: Duration = Duration::from_secs(2);
const MAX_REPLY: u64 = 2 * 1024 * 1024;

static LAST: Mutex<Option<(Instant, Result<Value, String>)>> = Mutex::const_new(None);

/// Setup → Traffico → Rete esterna: "meshtastic", "meshcore" oppure niente.
fn network() -> Option<&'static str> {
    match crate::setup::section("external")["network"].as_str() {
        Some("meshtastic") => Some("meshtastic"),
        Some("meshcore") => Some("meshcore"),
        _ => None,
    }
}

pub fn enabled() -> bool {
    network().is_some()
}

/// Corpo JSON di una risposta HTTP/1.0 (Chimera chiude la connessione a fine risposta).
fn parse(reply: &[u8]) -> Result<Value, String> {
    let bad = || "risposta di Chimera non valida".to_string();
    let end = reply
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(bad)?;
    if reply.split(|b| *b == b' ').nth(1) != Some(b"200") {
        return Err(bad());
    }
    serde_json::from_slice::<Value>(&reply[end + 4..])
        .ok()
        .filter(Value::is_object)
        .ok_or_else(bad)
}

async fn ask(addr: &str) -> Result<Value, String> {
    let run = async {
        let mut s = TcpStream::connect(addr).await?;
        s.write_all(b"GET /stato HTTP/1.0\r\n\r\n").await?;
        let mut out = Vec::new();
        s.take(MAX_REPLY).read_to_end(&mut out).await?;
        std::io::Result::Ok(out)
    };
    match tokio::time::timeout(TIMEOUT, run).await {
        Ok(Ok(out)) => parse(&out),
        _ => Err("Chimera non risponde: è installata e accesa?".into()),
    }
}

/// Ciò che vedono le pagine, data la scelta del Setup e la risposta di Chimera.
fn view(network: &str, got: &Result<Value, String>) -> Value {
    let fail = |e: &str| json!({ "network": network, "ok": false, "error": e });
    let v = match got {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let found = v["rete"].as_str().unwrap_or("?");
    if found != network {
        return fail(&format!(
            "la scheda collegata usa {found}, ma hai scelto {network}"
        ));
    }
    if v["collegata"] != true {
        return fail(v["errore"].as_str().unwrap_or("scheda radio non collegata"));
    }
    json!({ "network": network, "ok": true, "nodes": v["nodi"], "messages": v["messaggi"] })
}

async fn status() -> Json<Value> {
    let Some(network) = network() else {
        return Json(json!({ "network": "none" }));
    };
    let mut last = LAST.lock().await;
    if last.as_ref().is_none_or(|(t, _)| t.elapsed() >= CACHE) {
        *last = Some((Instant::now(), ask(ADDR).await));
    }
    let got = &last.as_ref().expect("appena letto").1;
    Json(view(network, got))
}

pub fn router() -> axum::Router {
    axum::Router::new().route("/api/v1/external", axum::routing::get(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risposte() {
        let ok = parse(b"HTTP/1.0 200 OK\r\nA: b\r\n\r\n{\"rete\":\"meshtastic\"}").unwrap();
        assert_eq!(ok["rete"], "meshtastic");
        assert!(parse(b"HTTP/1.0 404 No\r\n\r\n{}").is_err());
        assert!(parse(b"HTTP/1.0 200 OK\r\n\r\n[1]").is_err());
        assert!(parse(b"").is_err());
    }

    #[test]
    fn vista() {
        let v = json!({ "rete": "meshtastic", "collegata": true, "nodi": [1], "messaggi": [] });
        assert_eq!(view("meshtastic", &Ok(v.clone()))["nodes"], json!([1]));
        // scheda con l'altra rete: lo si dice, e non si mostra niente
        let altra = view("meshcore", &Ok(v));
        assert_eq!(altra["ok"], false);
        assert!(altra.get("nodes").is_none());
        let giu = json!({ "rete": "meshtastic", "collegata": false, "errore": "cavo" });
        assert_eq!(view("meshtastic", &Ok(giu))["error"], "cavo");
        assert_eq!(view("meshtastic", &Err("x".into()))["error"], "x");
    }

    #[tokio::test]
    async fn chimera_assente() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        drop(l);
        assert!(ask(&addr).await.is_err());
    }
}
