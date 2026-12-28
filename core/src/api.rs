//! HTTP + WebSocket: dati in tempo reale per l'interfaccia, file statici, comandi di sistema.

use crate::bus::{Bus, FRESH_MS, now_ms};
use crate::sources::Input;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tracing::{debug, info, warn};

/// Le variazioni sono raggruppate e inviate al massimo 10 volte al secondo.
const FLUSH: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub struct App {
    pub bus: Arc<Bus>,
    pub inputs: Arc<Vec<Arc<Input>>>,
    pub kiosk_exit_file: PathBuf,
    /// MOB anche dal WebSocket (non serve una connessione HTTP libera)
    pub onboard: Option<crate::onboard::Onboard>,
}

pub fn router(app: App, ui_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/api/v1/stream", get(stream))
        .route("/api/v1/info", get(info))
        .route("/api/v1/state", get(state))
        .route("/api/v1/kiosk/exit", post(kiosk_exit))
        .with_state(app);
    let router = match ui_dir {
        Some(dir) => api.fallback_service(ServeDir::new(dir)),
        None => api,
    };
    // Dopo un aggiornamento il kiosk deve vedere subito i file nuovi.
    router.layer(SetResponseHeaderLayer::overriding(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    ))
}

async fn info(State(app): State<App>) -> Json<Value> {
    Json(json!({
        // Identificativo per i programmi (ui/js/source.js, demo.js e pagine già aperte): non è il nome
        // mostrato, resta questo anche se il prodotto cambia nome.
        "name": "Navigate Core",
        "version": env!("CARGO_PKG_VERSION"),
        "simulator": crate::demo::active(),
        "demo": crate::demo::active(),
        "routeSim": crate::routesim::active(),
        // Tipo di barca scelto in Setup → Barca: per ora cambia solo il disegno (vela o motore).
        "boatKind": if crate::setup::section("boat")["kind"].as_str() == Some("motor") { "motor" } else { "sail" },
        // Voci del menu in basso da mostrare: solo ciò che c'è a bordo.
        "menu": crate::menu::view(&app.bus),
        "sources": app
            .inputs
            .iter()
            .filter(|i| crate::demo::active() || &*i.source.name != crate::sim::SOURCE_NAME)
            .filter(|i| &*i.source.name != crate::hardware::NAME || crate::hardware::enabled())
            .filter(|i| !crate::hardware::is_setup_heltec(i) || crate::hardware::heltec_enabled())
            .filter(|i| crate::hardware::board_shown(i))
            .map(|i| i.view())
            .collect::<Vec<_>>(),
    }))
}

/// Stato completo con età e sorgente di ogni valore (diagnostica: `curl .../api/v1/state`).
async fn state(State(app): State<App>) -> Json<Value> {
    let now = now_ms();
    let values: serde_json::Map<String, Value> = app
        .bus
        .dump()
        .into_iter()
        .map(|(p, e)| {
            let age = now.saturating_sub(e.ts);
            (p, json!({ "value": e.value, "src": &*e.src, "age_ms": age, "fresh": age <= FRESH_MS }))
        })
        .collect();
    Json(json!({ "ts": now, "values": values }))
}

async fn kiosk_exit(
    State(app): State<App>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> impl IntoResponse {
    let ip = addr.ip();
    let local = ip.is_loopback()
        || matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()));
    if !local {
        return (StatusCode::FORBIDDEN, "Solo dallo schermo di bordo").into_response();
    }
    match std::fs::write(&app.kiosk_exit_file, now_ms().to_string()) {
        Ok(()) => {
            info!("richiesta uscita dal kiosk");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => {
            warn!("{}: {e}", app.kiosk_exit_file.display());
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

async fn stream(
    ws: WebSocketUpgrade,
    State(app): State<App>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| client(socket, app, addr))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ClientMsg {
    Subscribe {
        paths: Vec<String>,
    },
    Command {
        path: String,
        value: Value,
    },
    /// pressione MOB: `body` come per `POST /api/v1/mob`; risposta `{type: "mobResult", body}`
    Mob {
        body: Value,
    },
}

struct Filter(Vec<String>);

impl Filter {
    fn matches(&self, path: &str) -> bool {
        self.0.iter().any(|p| {
            p == "*"
                || p == path
                || p.strip_suffix('*')
                    .is_some_and(|prefix| path.starts_with(prefix))
        })
    }
}

async fn client(socket: WebSocket, app: App, addr: SocketAddr) {
    debug!("client collegato: {addr}");
    let (mut tx, mut rx) = socket.split();
    let mut updates = app.bus.subscribe();
    let mut filter = Filter(Vec::new());
    let mut pending: HashMap<String, Value> = HashMap::new();
    let mut flush = tokio::time::interval(FLUSH);
    // risposte ai MOB (preparate in un task a parte: il collegamento non si ferma ad aspettarle)
    let (rtx, mut rrx) = tokio::sync::mpsc::unbounded_channel::<String>();
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let snapshot = |filter: &Filter| {
        let values = app.bus.snapshot(|p| filter.matches(p));
        json!({ "type": "snapshot", "ts": now_ms(), "values": values }).to_string()
    };

    loop {
        tokio::select! {
            msg = rx.next() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else { continue };
                match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(ClientMsg::Subscribe { paths }) => {
                        filter = Filter(paths);
                        pending.clear();
                        if tx.send(Message::Text(snapshot(&filter).into())).await.is_err() { break }
                    }
                    Ok(ClientMsg::Command { path, value }) => {
                        // I comandi (pannello elettrico) arriveranno con le schede KinCony.
                        info!("comando non ancora gestito da {addr}: {path} = {value}");
                        let alarm = json!({ "type": "alarm", "id": "command.unsupported", "level": "info",
                            "message": format!("Comando non ancora disponibile: {path}") });
                        if tx.send(Message::Text(alarm.to_string().into())).await.is_err() { break }
                    }
                    Ok(ClientMsg::Mob { body }) => {
                        let Some(ob) = app.onboard.clone() else { continue };
                        let rtx = rtx.clone();
                        tokio::spawn(async move {
                            let r = crate::onboard::press_mob(&ob, body).await;
                            let _ = rtx.send(json!({ "type": "mobResult", "body": r }).to_string());
                        });
                    }
                    Err(e) => debug!("messaggio non valido da {addr}: {e}"),
                }
            }
            Some(reply) = rrx.recv() => {
                if tx.send(Message::Text(reply.into())).await.is_err() { break }
            }
            delta = updates.recv() => match delta {
                Ok(delta) => {
                    for (path, value) in &delta.values {
                        if filter.matches(path) {
                            pending.insert(path.clone(), value.clone());
                        }
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    // Client troppo lento: si riparte da un'istantanea completa.
                    pending.clear();
                    if tx.send(Message::Text(snapshot(&filter).into())).await.is_err() { break }
                }
                Err(RecvError::Closed) => break,
            },
            _ = flush.tick() => {
                if pending.is_empty() { continue }
                let values: serde_json::Map<String, Value> = pending.drain().collect();
                let msg = json!({ "type": "delta", "ts": now_ms(), "values": values }).to_string();
                if tx.send(Message::Text(msg.into())).await.is_err() { break }
            }
        }
    }
    debug!("client scollegato: {addr}");
}

#[cfg(test)]
mod tests {
    use super::Filter;

    #[test]
    fn filter() {
        let f = Filter(vec!["nav.*".into(), "wind.aws".into()]);
        assert!(f.matches("nav.sog"));
        assert!(f.matches("wind.aws"));
        assert!(!f.matches("wind.awa"));
        assert!(Filter(vec!["*".into()]).matches("x"));
        assert!(!Filter(vec![]).matches("x"));
    }
}
