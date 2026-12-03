//! La stessa piccola API JSON dei nodi NavPlotter/Navigate (Navplotter-Linux docs/PROTOCOL.md §8),
//! così la web app NavPlotter (waypoint, rotte, traccia, MOB, meteo, chat), l'app Android e gli
//! schermi ESP32 funzionano con il Raspberry. Risponde anche alle richieste CORS.

use crate::lora::mono;
use crate::lora::node::Node;
use crate::waypoints::UserStore;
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
    /// waypoint e rotte (userdata.json), condivisi con la navigazione del core
    pub userdata: Arc<UserStore>,
    pub host: String,
}

pub fn router(app: NavApp, tiles_dir: Option<PathBuf>, layers_dir: Option<PathBuf>) -> Router {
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
    // Livelli sopra la mappa (profondità EMODnet, segnali OpenSeaMap) scaricati per l'uso offline.
    if let Some(dir) = layers_dir {
        r = r.nest_service("/layers", ServeDir::new(dir));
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

async fn config_post(
    State(app): State<NavApp>,
    RawQuery(q): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // nome e condivisione LoRa: impostazioni del Setup, con un account serve l'accesso
    if !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    let mut n = app.node.lock().unwrap();
    n.apply_config(&form(q, &body));
    let mut reply = n.config_json(&app.host);
    reply["restart"] = json!(false);
    no_store(reply)
}

/// Le richieste che leggono o scrivono il file dei waypoint girano fuori dai processi del server
/// (un disco lento non ferma il resto, come MOB e allarmi), al massimo poche alla volta.
static USERDATA_IO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

/// `None` = troppe richieste in corso (disco lento): si risponde 503. Il permesso si libera
/// solo quando il lavoro sul disco è finito, anche se chi ha chiesto se n'è andato.
async fn userdata_io<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let permit = USERDATA_IO.try_acquire().ok()?;
    tokio::task::spawn_blocking(move || {
        let r = f();
        drop(permit);
        r
    })
    .await
    .ok()
}

fn userdata_busy() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "ok": false, "error": "waypoint e rotte occupati (disco lento): riprova" })),
    )
        .into_response()
}

async fn userdata_get(State(app): State<NavApp>) -> Response {
    let store = app.userdata.clone();
    let Some(r) = userdata_io(move || store.load()).await else {
        return userdata_busy();
    };
    let body = match r {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": format!("waypoint e rotte illeggibili sul core: {e}") })),
            )
                .into_response();
        }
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

/// Ciò che il core tiene da sé nei waypoint, qualunque cosa mandi chi salva:
/// - le pressioni MOB che hanno già avuto il loro waypoint (`mobWpDone`, unione delle due liste:
///   un waypoint MOB tolto non viene ricreato dal core);
/// - chi salva senza `rev` (app vecchie che non conoscono i MOB) non cambia i waypoint MOB:
///   restano quelli del core (né aggiunti da una copia vecchia, né tolti);
/// - `nextId` mai più basso dell'id più alto + 1.
pub fn keep_core_fields(cur: &Value, new: &mut Value, with_rev: bool) {
    let mut done: Vec<Value> = new["mobWpDone"].as_array().cloned().unwrap_or_default();
    for i in cur["mobWpDone"].as_array().into_iter().flatten() {
        if !done.contains(i) {
            done.push(i.clone());
        }
    }
    done.retain(|i| i.is_string());
    if !done.is_empty() {
        new["mobWpDone"] = json!(done);
    }
    if !with_rev {
        let is_mob = |w: &Value| w["mob"] == true;
        // Copia di un waypoint MOB del core senza i campi mob/mobId (un'app che non li conosce):
        // stesso id e stessa posizione. Non è un waypoint nuovo: resta solo quello del core.
        let same_pos = |a: &Value, b: &Value| {
            let d = |k: &str| {
                (a[k].as_f64().unwrap_or(f64::NAN) - b[k].as_f64().unwrap_or(f64::NAN)).abs()
            };
            d("lat") <= 1e-7 && d("lon") <= 1e-7
        };
        let core_copy = |w: &Value| {
            cur["wps"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| is_mob(c) && c["id"] == w["id"] && same_pos(c, w))
        };
        let mut wps: Vec<Value> = new["wps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|w| !is_mob(w) && !core_copy(w))
            .cloned()
            .collect();
        for w in cur["wps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|w| is_mob(w))
        {
            let mut w = w.clone();
            if wps.iter().any(|n| n["id"] == w["id"]) {
                // id già usato da un altro waypoint: uno nuovo
                let next = wps
                    .iter()
                    .filter_map(|n| n["id"].as_u64())
                    .max()
                    .unwrap_or(0)
                    + 1;
                w["id"] = json!(next.max(new["nextId"].as_u64().unwrap_or(1)));
            }
            wps.push(w);
        }
        if new["wps"].is_array() || !wps.is_empty() {
            new["wps"] = json!(wps);
        }
    }
    let max = new["wps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["id"].as_u64())
        .max()
        .unwrap_or(0);
    if new["nextId"].as_u64().unwrap_or(0) <= max {
        new["nextId"] = json!(max + 1);
    }
}

async fn userdata_post(State(app): State<NavApp>, body: Bytes) -> Response {
    if body.is_empty() || body.len() > USERDATA_MAX || body[0] != b'{' {
        return bad();
    }
    let Ok(new) = serde_json::from_slice::<Value>(&body) else {
        return bad();
    };
    if !new.is_object() {
        return bad();
    }
    // Chi manda `rev` (la plancia) salva solo se nel frattempo nessuno ha cambiato i dati;
    // chi non lo manda (web app NavPlotter, app Android) sovrascrive come sui nodi ESP32.
    let store = app.userdata.clone();
    let r = userdata_io(move || {
        store.update(|cur| {
            let with_rev = new.get("rev").is_some();
            if let Some(rev) = new.get("rev")
                && rev.as_u64() != Some(cur["rev"].as_u64().unwrap_or(0))
            {
                return None;
            }
            let mut new = new;
            keep_core_fields(cur, &mut new, with_rev);
            *cur = new;
            Some(())
        })
    })
    .await;
    let Some(r) = r else {
        return userdata_busy();
    };
    match r {
        Ok(Some((ud, ()))) => no_store(json!({ "ok": true, "rev": ud["rev"] })),
        Ok(None) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "conflict": true })),
        )
            .into_response(),
        Err(e) => {
            tracing::warn!("userdata: salvataggio non riuscito: {e}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false })),
            )
                .into_response()
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn userdata_permit_is_held_until_the_disk_work_ends() {
        let before = USERDATA_IO.available_permits();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let t = tokio::spawn(userdata_io(move || rx.recv().ok()));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // chi ha chiesto se ne va: il lavoro sul disco continua, il permesso resta preso
        t.abort();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(USERDATA_IO.available_permits(), before - 1);
        tx.send(()).unwrap();
        for _ in 0..100 {
            if USERDATA_IO.available_permits() == before {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("permesso non liberato");
    }
}
