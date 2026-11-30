//! La stessa piccola API JSON dei nodi NavPlotter/Navigate (Navplotter-Linux docs/PROTOCOL.md §8),
//! così la web app NavPlotter (waypoint, rotte, traccia, MOB, meteo, chat), l'app Android e gli
//! schermi ESP32 funzionano con il Raspberry. Risponde anche alle richieste CORS.

use crate::lora::mono;
use crate::lora::node::Node;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;

const USERDATA_MAX: usize = 32 * 1024;
/// /meteo chiede le previsioni solo a questi server (web app: navplotter-meteo.js).
const METEO_HOSTS: [&str; 2] = [
    "https://api.open-meteo.com/",
    "https://marine-api.open-meteo.com/",
];

#[derive(Clone)]
pub struct NavApp {
    pub node: Arc<Mutex<Node>>,
    pub data_dir: Option<PathBuf>,
    /// waypoint e rotte quando non c'è una cartella dati
    pub userdata_mem: Arc<Mutex<String>>,
    pub host: String,
}

pub fn router(app: NavApp, tiles_dir: Option<PathBuf>) -> Router {
    let mut r = Router::new()
        .route("/api/state", get(state))
        .route("/api/config", get(config_get).post(config_post))
        .route("/api/userdata", get(userdata_get).post(userdata_post))
        .route("/api/messages", get(messages_get).post(messages_post))
        .route("/api/messages/read", post(messages_read))
        .route("/api/quiet", post(quiet))
        .route("/api/mute", post(ok)) // niente cicalino sul Raspberry
        .route("/api/track", get(track))
        .route("/api/track.gpx", get(track_gpx))
        .route("/api/track/new", post(track_new))
        .route("/meteo", get(meteo))
        .with_state(app);
    if let Some(dir) = tiles_dir {
        r = r.nest_service("/tiles", ServeDir::new(dir));
    }
    r.layer(CorsLayer::permissive())
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

fn bad() -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "ok": false }))).into_response()
}

async fn ok() -> Response {
    no_store(json!({ "ok": true }))
}

/// Parametri nel corpo (URLSearchParams) o nella query, come li accetta il server web degli ESP32.
fn form(query: Option<String>, body: &[u8]) -> HashMap<String, String> {
    let mut f: HashMap<String, String> =
        serde_urlencoded::from_str(query.as_deref().unwrap_or("")).unwrap_or_default();
    if let Ok(b) = std::str::from_utf8(body) {
        f.extend(serde_urlencoded::from_str::<HashMap<String, String>>(b).unwrap_or_default());
    }
    f
}

async fn state(State(app): State<NavApp>) -> Response {
    no_store(app.node.lock().unwrap().state_json(mono()))
}

async fn config_get(State(app): State<NavApp>) -> Response {
    no_store(app.node.lock().unwrap().config_json(&app.host))
}

async fn config_post(State(app): State<NavApp>, RawQuery(q): RawQuery, body: Bytes) -> Response {
    let mut n = app.node.lock().unwrap();
    n.apply_config(&form(q, &body));
    let mut reply = n.config_json(&app.host);
    reply["restart"] = json!(false);
    no_store(reply)
}

fn userdata_path(app: &NavApp) -> Option<PathBuf> {
    app.data_dir.as_ref().map(|d| d.join("userdata.json"))
}

async fn userdata_get(State(app): State<NavApp>) -> Response {
    let body = match userdata_path(&app) {
        Some(p) => std::fs::read_to_string(p).unwrap_or_else(|_| "{}".into()),
        None => app.userdata_mem.lock().unwrap().clone(),
    };
    let body = if body.is_empty() {
        "{}".to_string()
    } else {
        body
    };
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

async fn userdata_post(State(app): State<NavApp>, body: Bytes) -> Response {
    if body.is_empty() || body.len() > USERDATA_MAX || body[0] != b'{' {
        return bad();
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return bad();
    };
    match userdata_path(&app) {
        Some(p) => {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, text)
                .and_then(|_| std::fs::rename(&tmp, &p))
                .is_err()
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false })),
                )
                    .into_response();
            }
        }
        None => *app.userdata_mem.lock().unwrap() = text.to_string(),
    }
    no_store(json!({ "ok": true }))
}

async fn messages_get(State(app): State<NavApp>) -> Response {
    no_store(app.node.lock().unwrap().chat.to_json(mono()))
}

async fn messages_post(State(app): State<NavApp>, RawQuery(q): RawQuery, body: Bytes) -> Response {
    let f = form(q, &body);
    let text = f
        .get("text")
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    let to = u32::from_str_radix(
        f.get("to")
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("0"),
        16,
    );
    let (Ok(to), false, true) = (to, text.is_empty(), text.chars().count() < 64) else {
        return bad();
    };
    let name = f.get("name").cloned().unwrap_or_default();
    app.node
        .lock()
        .unwrap()
        .send_message(to, &name, &text, mono());
    no_store(json!({ "ok": true }))
}

async fn messages_read(State(app): State<NavApp>, RawQuery(q): RawQuery, body: Bytes) -> Response {
    let f = form(q, &body);
    let peer = f
        .get("peer")
        .and_then(|p| u32::from_str_radix(p, 16).ok())
        .unwrap_or(0);
    app.node
        .lock()
        .unwrap()
        .messages_read(peer, f.contains_key("all"), mono());
    no_store(json!({ "ok": true }))
}

async fn quiet(State(app): State<NavApp>, RawQuery(q): RawQuery, body: Bytes) -> Response {
    let f = form(q, &body);
    if let Some(id) = f.get("id").and_then(|i| u32::from_str_radix(i, 16).ok()) {
        app.node
            .lock()
            .unwrap()
            .traffic
            .set_quiet(id, f.get("on").map(|s| s.as_str()) == Some("1"));
    }
    no_store(json!({ "ok": true }))
}

async fn track(State(app): State<NavApp>, Query(q): Query<HashMap<String, String>>) -> Response {
    let from = q.get("from").and_then(|f| f.parse().ok()).unwrap_or(0);
    no_store(app.node.lock().unwrap().track.points_json(from))
}

async fn track_gpx(State(app): State<NavApp>) -> Response {
    let n = app.node.lock().unwrap();
    let (gpx, id) = (n.track.gpx(&n.name()), n.track.id);
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gpx+xml"),
    );
    if let Ok(v) =
        HeaderValue::from_str(&format!("attachment; filename=\"navigate-track-{id}.gpx\""))
    {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    (h, gpx).into_response()
}

async fn track_new(State(app): State<NavApp>) -> Response {
    let _ = app.node.lock().unwrap().track.new_track();
    no_store(json!({ "ok": true }))
}

/// /meteo?url=... scarica una previsione Open-Meteo per il browser, che può non avere internet suo.
async fn meteo(Query(q): Query<HashMap<String, String>>) -> Response {
    let url = q.get("url").cloned().unwrap_or_default();
    if !METEO_HOSTS.iter().any(|h| url.starts_with(h)) || url.contains(char::is_whitespace) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": true, "reason": "non è un indirizzo Open-Meteo" })),
        )
            .into_response();
    }
    // curl c'è su ogni Raspberry Pi OS e non serve un client HTTPS nel core.
    let out = tokio::process::Command::new("curl")
        .args([
            "-sS",
            "--fail-with-body",
            "--max-time",
            "30",
            "-A",
            "Navigate-Core",
            "--",
            &url,
        ])
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            o.stdout,
        )
            .into_response(),
        Ok(o) if !o.stdout.is_empty() && o.stdout[0] == b'{' => (
            StatusCode::BAD_GATEWAY,
            [(header::CONTENT_TYPE, "application/json")],
            o.stdout,
        )
            .into_response(),
        Ok(o) => {
            let reason = format!(
                "niente internet sul Raspberry ({})",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": true, "reason": reason })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": true, "reason": format!("curl: {e}") })),
        )
            .into_response(),
    }
}
