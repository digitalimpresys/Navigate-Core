//! Setup protetto: un account (email e password) e i dati di configurazione della barca, salvati
//! in `<data_dir>/setup.json`. Le pagine di Setup leggono tutto senza accesso, ma per cambiare
//! qualcosa serve una sessione aperta con la password: così chi tocca lo schermo al posto di
//! guida non modifica per sbaglio barca, schede, pannello, LoRa o giroscopio.
//!
//! La password non si salva mai: si salva un'impronta PBKDF2-HMAC-SHA256 con sale casuale.
//! Le sessioni stanno solo in memoria e scadono dopo 12 ore (o al riavvio del core).
//! Password dimenticata: `navigate-core account-reset [cartella dati]` cancella l'account
//! (va lanciato sul Raspberry, con sudo).

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const ITER: u32 = 100_000;
/// La sessione scade dopo 10 minuti senza richieste: ogni uso la rinnova.
const SESSION: Duration = Duration::from_secs(10 * 60);
/// Parti della configurazione che le pagine possono salvare (l'account no: ha le sue chiamate).
const SECTIONS: [&str; 15] = [
    "boat",
    "arch",
    "panel",
    "inputs",
    "sensors",
    "power",
    "maps",
    "traffic",
    "external",
    "cameras",
    "alarms",
    "polar",
    "autopilot",
    "selector",
    "hardware",
];
const MAX_BODY: usize = 128 * 1024;

#[derive(Default)]
struct State {
    data: Map<String, Value>,
    sessions: HashMap<String, Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

pub fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("setup.json")
}

/// Chiavi che non viaggiano mai con la configurazione di fabbrica (account e segreti).
const SECRET_KEYS: [&str; 3] = ["account", "cameraLogins", "victronKeys"];

/// Configurazione di fabbrica: `fabbrica/setup.json` accanto alla cartella `bin` del core
/// (/opt/navigate-core/fabbrica/setup.json). Si usa solo al primo avvio, quando manca setup.json:
/// il Raspberry nuovo parte con barca, architettura, impianto elettrico e pannelli d'esempio, in
/// dimostrazione finché non è attivato (licenza.rs). Account e segreti non ci sono mai.
fn factory() -> Option<Map<String, Value>> {
    let exe = std::env::current_exe().ok()?;
    let f = exe.parent()?.parent()?.join("fabbrica").join("setup.json");
    let mut m = serde_json::from_str::<Value>(&std::fs::read_to_string(f).ok()?)
        .ok()?
        .as_object()?
        .clone();
    for k in SECRET_KEYS {
        m.remove(k);
    }
    Some(m)
}

pub fn init(data_dir: Option<&PathBuf>) {
    let path = data_dir.map(|d| file(d));
    let first = path.as_ref().is_some_and(|p| !p.exists());
    let mut data = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut from_factory = false;
    if first && let Some(f) = factory() {
        tracing::info!("primo avvio: Setup preso dalla configurazione di fabbrica");
        data = f;
        from_factory = true;
    }
    with(|s| s.data = data);
    let _ = PATH.set(path);
    if from_factory {
        with(|s| save(&s.data));
    }
}

fn save(data: &Map<String, Value>) {
    if let Some(Some(p)) = PATH.get() {
        let body = serde_json::to_vec_pretty(&Value::Object(data.clone())).unwrap_or_default();
        crate::bgwrite::write(p.clone(), body);
    }
}

fn hash(password: &str, salt: &[u8]) -> String {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, ITER, &mut out);
    hex::encode(out)
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("generatore casuale del sistema");
    hex::encode(b)
}

fn has_account(s: &State) -> bool {
    s.data.get("account").is_some_and(|a| a["hash"].is_string())
}

fn check_password(s: &State, email: &str, password: &str) -> bool {
    let a = &s.data["account"];
    let (Some(e), Some(salt), Some(h)) =
        (a["email"].as_str(), a["salt"].as_str(), a["hash"].as_str())
    else {
        return false;
    };
    let Ok(salt) = hex::decode(salt) else {
        return false;
    };
    // confronto senza uscire al primo carattere diverso
    let got = hash(password, &salt);
    e.eq_ignore_ascii_case(email.trim())
        && got.len() == h.len()
        && got
            .bytes()
            .zip(h.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(|t| t.trim().to_string())
}

fn session_ok(s: &mut State, headers: &HeaderMap) -> bool {
    let now = Instant::now();
    s.sessions.retain(|_, exp| *exp > now);
    match token(headers).and_then(|t| s.sessions.get_mut(&t)) {
        Some(exp) => {
            *exp = now + SESSION;
            true
        }
        None => false,
    }
}

/// Per le chiamate che cambiano impostazioni delicate (giroscopio, Setup): se un account esiste
/// serve una sessione aperta. Senza account (prima configurazione) tutto resta permesso.
/// Con il codice di attivazione scaduto (licenza.rs) non si salva niente.
pub fn allowed(headers: &HeaderMap) -> bool {
    session_or_first(headers) && !crate::licenza::setup_locked()
}

/// Come `allowed` ma vale anche con il codice scaduto (serve per incollare il codice nuovo).
pub fn session_or_first(headers: &HeaderMap) -> bool {
    with(|s| !has_account(s) || session_ok(s, headers))
}

/// L'uscita (es. "M1") è in uno dei posti del pannello di guida scelti dall'amministratore.
pub fn in_panel(id: &str) -> bool {
    with(|s| {
        s.data
            .get("panel")
            .and_then(|p| p.get("slots"))
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(id)))
    })
}

/// Una sezione della configurazione salvata (Null se manca).
pub fn section(k: &str) -> Value {
    with(|s| s.data.get(k).cloned().unwrap_or(Value::Null))
}

/// C'è una sessione del Setup aperta (amministratore).
/// Con il codice di attivazione scaduto (licenza.rs) non si salva niente.
pub fn admin(headers: &HeaderMap) -> bool {
    with(|s| has_account(s) && session_ok(s, headers)) && !crate::licenza::setup_locked()
}

/// Chiavi Victron salvate dall'amministratore, per apparecchio (mac senza ":" in minuscolo).
/// Stanno in `setup.json` sotto "victronKeys", fuori dalle sezioni: GET /api/v1/setup non le dà.
pub fn victron_keys() -> HashMap<String, [u8; 16]> {
    with(|s| {
        s.data
            .get("victronKeys")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(id, k)| Some((id.clone(), crate::ble::parse_key(k.as_str()?)?)))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Cambia un campo di una telecamera nella sezione "cameras" e salva (taratura del brandeggio).
pub fn set_camera_fields(id: &str, fields: &[(&str, Value)]) -> bool {
    with(|s| {
        let Some(list) = s
            .data
            .get_mut("cameras")
            .and_then(|c| c.get_mut("list"))
            .and_then(Value::as_array_mut)
        else {
            return false;
        };
        let Some(c) = list
            .iter_mut()
            .find(|c| c["id"] == id)
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        for (k, v) in fields {
            c.insert((*k).to_string(), v.clone());
        }
        save(&s.data);
        true
    })
}

/// Utente e password di una telecamera (sotto "cameraLogins", fuori dalle sezioni: GET
/// /api/v1/setup non li dà, nessuna chiamata li restituisce).
pub fn camera_login(id: &str) -> Option<(String, String)> {
    with(|s| {
        let l = s.data.get("cameraLogins")?.get(id)?;
        Some((
            l["user"].as_str()?.to_string(),
            l["pass"].as_str().unwrap_or("").to_string(),
        ))
    })
}

/// Salva (o con utente vuoto cancella) utente e password di una telecamera. Solo amministratore.
async fn camera_login_put(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !admin(&headers) {
        return denied();
    }
    let id = b["id"].as_str().unwrap_or("");
    if !crate::cameras::valid_id(id) {
        return bad("Telecamera non valida");
    }
    let user = b["user"].as_str().unwrap_or("").trim().to_string();
    let pass = b["pass"].as_str().unwrap_or("").to_string();
    if user.len() > 64 || pass.len() > 64 || user.chars().chain(pass.chars()).any(char::is_control)
    {
        return bad("Utente o password troppo lunghi o con caratteri non validi");
    }
    with(|s| {
        let m = s
            .data
            .entry("cameraLogins")
            .or_insert_with(|| Value::Object(Map::new()));
        if !m.is_object() {
            *m = Value::Object(Map::new());
        }
        let m = m.as_object_mut().expect("oggetto");
        if user.is_empty() {
            m.remove(id);
        } else {
            m.insert(id.to_string(), json!({ "user": user, "pass": pass }));
        }
        save(&s.data);
    });
    crate::cameras::reset(Some(id));
    Json(json!({ "ok": true })).into_response()
}

/// Tester e BMS Bluetooth abbinati alle batterie nel Setup: (indirizzo, "bt-tester" | "bms").
pub fn ble_targets() -> Vec<(String, String)> {
    with(|s| {
        s.data
            .get("power")
            .and_then(|p| p.get("batteries"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|b| {
                        let mac = b["mac"].as_str()?;
                        let m = b["monitor"].as_str()?;
                        (crate::ble::mac_id(mac).len() == 12 && (m == "bt-tester" || m == "bms"))
                            .then(|| (mac.to_string(), m.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Salva (o con chiave vuota cancella) la chiave di un apparecchio Victron. Solo amministratore.
async fn victron_key(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !admin(&headers) {
        return denied();
    }
    let id = crate::ble::mac_id(b["mac"].as_str().unwrap_or(""));
    if id.len() != 12 {
        return bad("Indirizzo Bluetooth non valido");
    }
    let key = b["key"].as_str().unwrap_or("").replace([' ', ':', '-'], "");
    if !key.is_empty() && crate::ble::parse_key(&key).is_none() {
        return bad("La chiave deve avere 32 caratteri (0-9, a-f)");
    }
    with(|s| {
        let m = s
            .data
            .entry("victronKeys")
            .or_insert_with(|| Value::Object(Map::new()));
        if !m.is_object() {
            *m = Value::Object(Map::new());
        }
        let m = m.as_object_mut().expect("oggetto");
        if key.is_empty() {
            m.remove(&id);
        } else {
            m.insert(id.clone(), key.to_ascii_lowercase().into());
        }
        save(&s.data);
    });
    if key.is_empty() {
        crate::ble::forget(&id);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn ble_status() -> Json<Value> {
    Json(crate::ble::status())
}

/// Cerca gli apparecchi Bluetooth per qualche minuto (anche senza chiavi). Solo amministratore.
async fn ble_search(headers: HeaderMap) -> Response {
    if !admin(&headers) {
        return denied();
    }
    crate::ble::search();
    Json(json!({ "ok": true })).into_response()
}

pub fn denied() -> Response {
    if crate::licenza::setup_locked() {
        return crate::licenza::locked_response();
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "ok": false, "error": "Serve l'accesso al Setup (email e password)" })),
    )
        .into_response()
}

fn open_session(s: &mut State) -> String {
    let t = random_hex(24);
    s.sessions.insert(t.clone(), Instant::now() + SESSION);
    t
}

fn valid_email(e: &str) -> bool {
    let e = e.trim();
    e.len() <= 120 && e.contains('@') && !e.contains(char::is_whitespace)
}

async fn get_setup(headers: HeaderMap) -> Json<Value> {
    with(|s| {
        let logged = has_account(s) && session_ok(s, &headers);
        let mut out = Map::new();
        out.insert("account".into(), has_account(s).into());
        out.insert("session".into(), logged.into());
        if logged {
            out.insert("email".into(), s.data["account"]["email"].clone());
        }
        for k in SECTIONS {
            out.insert(k.into(), s.data.get(k).cloned().unwrap_or(Value::Null));
        }
        Json(Value::Object(out))
    })
}

async fn put_setup(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if b.to_string().len() > MAX_BODY {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "ok": false }))).into_response();
    }
    with(|s| {
        if !has_account(s) {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "error": "Crea prima l'account del Setup" })),
            )
                .into_response();
        }
        if !session_ok(s, &headers) {
            return denied();
        }
        if let Some(v) = b.get("selector")
            && let Err(e) = crate::selector::parse(v)
        {
            return bad(&format!("Selettore batterie: {e}"));
        }
        if let Some(p) = b.get("polar")
            && let Err(e) = crate::polar::validate(p)
        {
            return bad(&format!("Polare: {e}"));
        }
        for k in SECTIONS {
            if let Some(v) = b.get(k) {
                s.data.insert(k.into(), v.clone());
            }
        }
        save(&s.data);
        if b.get("cameras").is_some() {
            crate::cameras::reset(None);
        }
        if b.get("polar").is_some() || b.get("boat").is_some() {
            crate::polar::reset();
        }
        Json(json!({ "ok": true })).into_response()
    })
}

async fn login(Json(b): Json<Value>) -> Response {
    let email = b["email"].as_str().unwrap_or("").to_string();
    let password = b["password"].as_str().unwrap_or("").to_string();
    // il calcolo dell'impronta è lento apposta: fuori dal blocco e fuori dal runtime
    let snapshot = with(|s| s.data.get("account").cloned());
    let ok = tokio::task::spawn_blocking(move || {
        let mut tmp = State::default();
        if let Some(a) = snapshot {
            tmp.data.insert("account".into(), a);
        }
        check_password(&tmp, &email, &password)
    })
    .await
    .unwrap_or(false);
    if !ok {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Email o password sbagliate" })),
        )
            .into_response();
    }
    let t = with(open_session);
    Json(json!({ "ok": true, "token": t })).into_response()
}

async fn logout(headers: HeaderMap) -> Json<Value> {
    if let Some(t) = token(&headers) {
        with(|s| s.sessions.remove(&t));
    }
    Json(json!({ "ok": true }))
}

/// Crea l'account (solo se non c'è) oppure, con una sessione aperta e la password attuale,
/// cambia email e password.
async fn account(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let email = b["email"].as_str().unwrap_or("").trim().to_string();
    let password = b["password"].as_str().unwrap_or("").to_string();
    if !valid_email(&email) {
        return bad("Email non valida");
    }
    if password.chars().count() < 6 {
        return bad("La password deve avere almeno 6 caratteri");
    }
    let (exists, logged, current) = with(|s| {
        (
            has_account(s),
            session_ok(s, &headers),
            s.data.get("account").cloned(),
        )
    });
    if exists {
        if !logged {
            return denied();
        }
        let old = b["oldPassword"].as_str().unwrap_or("").to_string();
        let old_email = current
            .as_ref()
            .and_then(|a| a["email"].as_str())
            .unwrap_or("")
            .to_string();
        let ok = tokio::task::spawn_blocking(move || {
            let mut tmp = State::default();
            if let Some(a) = current {
                tmp.data.insert("account".into(), a);
            }
            check_password(&tmp, &old_email, &old)
        })
        .await
        .unwrap_or(false);
        if !ok {
            return bad("La password attuale è sbagliata");
        }
    }
    let salt = random_hex(16);
    let salt_bytes = hex::decode(&salt).unwrap_or_default();
    let h = tokio::task::spawn_blocking(move || hash(&password, &salt_bytes))
        .await
        .unwrap_or_default();
    let t = with(|s| {
        s.data.insert(
            "account".into(),
            json!({ "email": email, "salt": salt, "hash": h, "iter": ITER }),
        );
        save(&s.data);
        // cambiando password si chiudono le altre sessioni
        s.sessions.clear();
        open_session(s)
    });
    Json(json!({ "ok": true, "token": t })).into_response()
}

fn bad(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": msg })),
    )
        .into_response()
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/setup", routing::get(get_setup).put(put_setup))
        .route("/api/v1/setup/login", routing::post(login))
        .route("/api/v1/setup/logout", routing::post(logout))
        .route("/api/v1/setup/account", routing::post(account))
        .route("/api/v1/setup/victron-key", routing::put(victron_key))
        .route("/api/v1/setup/camera-login", routing::put(camera_login_put))
        .route("/api/v1/ble", routing::get(ble_status))
        .route("/api/v1/ble/search", routing::post(ble_search))
}

/// `navigate-core account-reset [cartella]`: cancella l'account del Setup (password dimenticata).
/// Il resto della configurazione resta.
pub fn reset_account(dir: &Path) -> Result<(), String> {
    let p = file(dir);
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if let Some(o) = v.as_object_mut() {
        o.remove("account");
    }
    std::fs::write(&p, serde_json::to_vec_pretty(&v).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_check() {
        let mut s = State::default();
        let salt = [7u8; 16];
        s.data.insert(
            "account".into(),
            json!({ "email": "a@b.it", "salt": hex::encode(salt), "hash": hash("segreta1", &salt) }),
        );
        assert!(has_account(&s));
        assert!(check_password(&s, "A@B.it ", "segreta1"));
        assert!(!check_password(&s, "a@b.it", "segreta2"));
        assert!(!check_password(&s, "x@b.it", "segreta1"));
        let mut h = HeaderMap::new();
        assert!(!session_ok(&mut s, &h));
        let t = open_session(&mut s);
        h.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {t}").parse().unwrap(),
        );
        assert!(session_ok(&mut s, &h));
    }
}
