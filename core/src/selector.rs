//! Selettore batterie comandato da due uscite della 8DI8DO (teleruttore motore e teleruttore
//! servizi). Sezione "selector" del Setup:
//!   { "enabled": true, "engineOut": "M7", "houseOut": "M8", "engineIn": "I7", "houseIn": "I8" }
//! (gli ingressi di conferma, dai contatti ausiliari dei teleruttori, sono facoltativi).
//!
//! GET  /api/v1/selector         { configured, position, confirmed, error }
//! POST /api/v1/selector         { "position": "engine" | "house" | "off" }
//!
//! Sicurezza: le due batterie non vanno MAI collegate insieme. Per cambiare si spegne prima
//! tutto, si aspetta che la scheda confermi l'uscita spenta (e il contatto, se c'è) più una pausa,
//! poi si accende l'altra. Le due uscite non si comandano da sole (POST /api/v1/io/out le
//! rifiuta). Se la scheda risulta con tutte e due accese, il core le spegne subito.

use crate::sources;
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Mutex;
use tracing::{info, warn};

const BOARD: &str = "master";
/// Pausa tra lo spegnimento di un teleruttore e l'accensione dell'altro.
const GAP: Duration = Duration::from_millis(1500);
/// Attesa massima della conferma dalla scheda.
const CONFIRM: Duration = Duration::from_secs(4);

/// Un solo cambio alla volta.
static BUSY: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Debug, PartialEq)]
pub struct Cfg {
    engine_out: u32,
    house_out: u32,
    engine_in: Option<u32>,
    house_in: Option<u32>,
}

fn num(v: &Value, letter: char, max: u32) -> Option<u32> {
    let s = v.as_str()?;
    let n: u32 = s.strip_prefix(letter)?.parse().ok()?;
    (1..=max).contains(&n).then_some(n)
}

/// La configurazione salvata, se il selettore è attivo e valido.
pub fn parse(v: &Value) -> Result<Option<Cfg>, String> {
    if v.is_null() || v["enabled"] != true {
        return Ok(None);
    }
    let (Some(e), Some(h)) = (num(&v["engineOut"], 'M', 8), num(&v["houseOut"], 'M', 8)) else {
        return Err("scegli le due uscite (M1…M8) dei teleruttori".into());
    };
    if e == h {
        return Err("le uscite di motore e servizi devono essere diverse".into());
    }
    let ein = num(&v["engineIn"], 'I', 8);
    let hin = num(&v["houseIn"], 'I', 8);
    if ein.is_some() && ein == hin {
        return Err("gli ingressi di conferma devono essere diversi".into());
    }
    Ok(Some(Cfg {
        engine_out: e,
        house_out: h,
        engine_in: ein,
        house_in: hin,
    }))
}

fn cfg() -> Option<Cfg> {
    parse(&crate::setup::section("selector")).ok().flatten()
}

/// L'uscita (es. "M7") è uno dei teleruttori del selettore.
pub fn owns(id: &str) -> bool {
    cfg().is_some_and(|c| {
        id.strip_prefix('M')
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n == c.engine_out || n == c.house_out)
    })
}

fn bit(s: &str, n: u32) -> Option<bool> {
    s.as_bytes().get(n as usize - 1).map(|b| *b == b'1')
}

struct Read {
    connected: bool,
    engine: Option<bool>,
    house: Option<bool>,
    /// contatti ausiliari (None se non configurati o non letti)
    engine_fb: Option<bool>,
    house_fb: Option<bool>,
}

fn read(c: &Cfg) -> Read {
    let Some(b) = sources::io_board(BOARD) else {
        return Read {
            connected: false,
            engine: None,
            house: None,
            engine_fb: None,
            house_fb: None,
        };
    };
    let (di, dout) = b.io_bits();
    Read {
        connected: b.view().connected && !dout.is_empty(),
        engine: bit(&dout, c.engine_out),
        house: bit(&dout, c.house_out),
        engine_fb: c.engine_in.and_then(|n| bit(&di, n)),
        house_fb: c.house_in.and_then(|n| bit(&di, n)),
    }
}

fn position(engine: Option<bool>, house: Option<bool>) -> &'static str {
    match (engine, house) {
        (Some(true), Some(true)) => "both",
        (Some(true), Some(false)) => "engine",
        (Some(false), Some(true)) => "house",
        (Some(false), Some(false)) => "off",
        _ => "unknown",
    }
}

fn send(ch: u32, on: bool) -> bool {
    sources::io_board(BOARD)
        .is_some_and(|b| b.io_send(json!({ "t": "do", "ch": ch, "on": on }).to_string()))
}

/// Aspetta che la scheda (e il contatto, se c'è) dica che il teleruttore è `on`.
async fn wait_for(c: &Cfg, engine: bool, on: bool) -> bool {
    let until = tokio::time::Instant::now() + CONFIRM;
    loop {
        let r = read(c);
        let (out, fb) = if engine {
            (r.engine, r.engine_fb)
        } else {
            (r.house, r.house_fb)
        };
        if out == Some(on) && fb.is_none_or(|f| f == on) {
            return true;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

async fn get_selector() -> Json<Value> {
    match parse(&crate::setup::section("selector")) {
        Err(e) => Json(json!({ "configured": false, "error": e })),
        Ok(None) => Json(json!({ "configured": false })),
        Ok(Some(c)) => {
            let r = read(&c);
            let pos = position(r.engine, r.house);
            // conferma dai contatti: concordano con le uscite (null se non ci sono contatti)
            let fb_pos = (c.engine_in.is_some() || c.house_in.is_some())
                .then(|| position(r.engine_fb.or(r.engine), r.house_fb.or(r.house)));
            Json(json!({
                "configured": true,
                "connected": r.connected,
                "position": if r.connected { pos } else { "unknown" },
                "confirmed": fb_pos.map(|p| p == pos),
                "contacts": fb_pos,
                "busy": BUSY.try_lock().is_err(),
            }))
        }
    }
}

async fn post_selector(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let _ = headers; // chiunque al timone: il selettore è nel pannello per scelta dell'amministratore
    let Some(c) = cfg() else {
        return err(
            StatusCode::CONFLICT,
            "Selettore non configurato (Setup → Ingressi e uscite)",
        );
    };
    let target = match b["position"].as_str() {
        Some(p @ ("engine" | "house" | "off")) => p,
        _ => return err(StatusCode::BAD_REQUEST, "position: engine, house o off"),
    };
    let Ok(_g) = BUSY.try_lock() else {
        return err(
            StatusCode::CONFLICT,
            "Il selettore sta già cambiando: aspetta",
        );
    };
    if !read(&c).connected {
        return err(StatusCode::SERVICE_UNAVAILABLE, "8DI8DO non collegata");
    }
    // 1) spegne quello che non deve restare acceso
    for (engine, ch) in [(true, c.engine_out), (false, c.house_out)] {
        let keep = (engine && target == "engine") || (!engine && target == "house");
        if !keep {
            if !send(ch, false) {
                return err(StatusCode::SERVICE_UNAVAILABLE, "8DI8DO non collegata");
            }
            if !wait_for(&c, engine, false).await {
                warn!(
                    "selettore: il teleruttore {} non conferma lo spegnimento",
                    if engine { "motore" } else { "servizi" }
                );
                return err(
                    StatusCode::GATEWAY_TIMEOUT,
                    "Il teleruttore non conferma lo spegnimento: l'altro NON è stato acceso",
                );
            }
        }
    }
    if target == "off" {
        info!("selettore batterie: OFF");
        return Json(json!({ "ok": true, "position": "off" })).into_response();
    }
    // 2) pausa, poi accende quello scelto
    tokio::time::sleep(GAP).await;
    let (engine, ch) = if target == "engine" {
        (true, c.engine_out)
    } else {
        (false, c.house_out)
    };
    if !send(ch, true) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "8DI8DO non collegata");
    }
    if !wait_for(&c, engine, true).await {
        return err(
            StatusCode::GATEWAY_TIMEOUT,
            "Il teleruttore non conferma l'accensione: controlla a bordo",
        );
    }
    info!(
        "selettore batterie: {}",
        if engine { "motore" } else { "servizi" }
    );
    Json(json!({ "ok": true, "position": target })).into_response()
}

/// Guardia: se la scheda risulta con tutti e due i teleruttori accesi (es. comandati a mano
/// sulla scheda), li spegne subito.
pub fn spawn() {
    tokio::spawn(async {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            let Some(c) = cfg() else { continue };
            let r = read(&c);
            if r.connected && r.engine == Some(true) && r.house == Some(true) {
                warn!("selettore batterie: motore e servizi accesi INSIEME, spengo tutti e due");
                send(c.engine_out, false);
                send(c.house_out, false);
            }
        }
    });
}

pub fn router() -> Router {
    Router::new().route(
        "/api/v1/selector",
        routing::get(get_selector).post(post_selector),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config() {
        assert_eq!(parse(&Value::Null), Ok(None));
        assert_eq!(
            parse(&json!({ "enabled": false, "engineOut": "M1" })),
            Ok(None)
        );
        assert!(parse(&json!({ "enabled": true, "engineOut": "M7", "houseOut": "M7" })).is_err());
        assert!(parse(&json!({ "enabled": true, "engineOut": "M9", "houseOut": "M7" })).is_err());
        let c = parse(
            &json!({ "enabled": true, "engineOut": "M7", "houseOut": "M8", "engineIn": "I7" }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (c.engine_out, c.house_out, c.engine_in, c.house_in),
            (7, 8, Some(7), None)
        );
    }

    #[test]
    fn positions() {
        assert_eq!(position(Some(true), Some(true)), "both");
        assert_eq!(position(Some(true), Some(false)), "engine");
        assert_eq!(position(Some(false), Some(false)), "off");
        assert_eq!(position(None, Some(false)), "unknown");
    }
}
