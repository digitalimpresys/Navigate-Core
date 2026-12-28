//! Attivazione con codice: Navigate Core Major parte in dimostrazione finché non ha un codice valido.
//!
//! - Ogni Raspberry ha un "codice del Pi" (8 caratteri, dal numero di serie della scheda) che il
//!   cliente manda a chi vende Navigate Core Major.
//! - Il codice di attivazione è firmato (Ed25519) con una chiave privata che ha solo il
//!   venditore (tools/licenza.py); qui c'è solo la chiave pubblica, quindi il Pi controlla il
//!   codice da solo, senza Internet. Dentro il codice: codice del Pi, data di emissione,
//!   scadenza e numero progressivo.
//! - Per uscire dalla dimostrazione l'amministratore incolla il codice, accetta le condizioni
//!   d'uso e conferma di aver impostato tutto per la sua barca (POST /api/v1/licenza).
//! - Scadenza: navigazione, allarmi e pannello funzionano sempre, mai si torna da soli in
//!   dimostrazione. Da 30 giorni prima si avvisa; scaduto il codice il Setup non salva più
//!   finché non si incolla un codice nuovo.
//! - Rinnovo: se c'è un indirizzo di rinnovo, una volta al mese il Pi scarica
//!   `<indirizzo>/<codice-del-pi>.txt` e, se è un codice valido con scadenza più lontana, lo usa.
//!
//! Senza chiavi pubbliche compilate (PUBKEYS vuoto) l'attivazione è spenta: tutto come prima.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

/// Chiavi pubbliche del venditore (la prima è quella in uso; le altre restano valide per i codici
/// già dati). Si ottengono con `python3 tools/licenza.py nuova-chiave`.
#[cfg(not(test))]
const PUBKEYS: &[[u8; 32]] = &[
    // chiave di Gianni, creata il 6 dic 2026 (la privata è solo sul suo iMac)
    [
        0x02, 0x31, 0x7c, 0x62, 0xe9, 0x3b, 0x7e, 0x86, 0x9d, 0xda, 0x0a, 0x43, 0x6f, 0xfa, 0x7e,
        0x69, 0x91, 0xd1, 0xae, 0x92, 0x7c, 0xcf, 0x56, 0x99, 0xfd, 0xaa, 0xb1, 0x59, 0x6c, 0xcf,
        0x01, 0xf2,
    ],
];
#[cfg(test)]
const PUBKEYS: &[[u8; 32]] = &[tests::TEST_PUB];

/// Versione delle condizioni d'uso: se cambia, al prossimo codice si riaccettano.
pub const TERMS_VERSION: u32 = 1;
/// Giorni di avviso prima della scadenza.
const WARN_DAYS: i64 = 30;
/// Ogni quanto si cerca il rinnovo online.
const ONLINE_EVERY: Duration = Duration::from_secs(30 * 24 * 3600);
/// Inizio del conteggio dei giorni nel codice: 1 gennaio 2026.
const EPOCH_DAY: i64 = 20454; // giorni dal 1970-01-01
const MAGIC: &[u8] = b"NAVLIC1";
const PAYLOAD_LEN: usize = 12;
const CODE_LEN: usize = PAYLOAD_LEN + 64;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Cosa dice un codice di attivazione.
#[derive(Clone, Debug, PartialEq)]
pub struct Licence {
    pub pi: [u8; 5],
    pub issued: i64, // giorni dal 1970-01-01
    pub expires: i64,
    pub serial: u16,
}

struct State {
    file: Option<PathBuf>,
    pi: [u8; 5],
    data: Value,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

/// L'attivazione è in funzione (ci sono chiavi pubbliche compilate).
pub fn enforced() -> bool {
    !PUBKEYS.is_empty()
}

// --- Codici --------------------------------------------------------------------------------

pub fn b32_encode(b: &[u8]) -> String {
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for &x in b {
        acc = (acc << 8) | x as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(CROCKFORD[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(CROCKFORD[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Decodifica base32 Crockford: ignora spazi, trattini e a capo; O→0, I/L→1.
pub fn b32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.chars() {
        let c = c.to_ascii_uppercase();
        if c.is_whitespace() || c == '-' {
            continue;
        }
        let c = match c {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let v = CROCKFORD.iter().position(|&x| x as char == c)? as u32;
        acc = ((acc << 5) | v) & 0xFFFF;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn group(s: &str, n: usize) -> String {
    s.as_bytes()
        .chunks(n)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("-")
}

/// Codice del Pi da mostrare: 8 caratteri, "ABCD-EFGH".
pub fn pi_code_str(pi: &[u8; 5]) -> String {
    group(&b32_encode(pi), 4)
}

/// Codice del Pi dal numero di serie della scheda (o machine-id se non è un Raspberry).
pub fn pi_from_serial(serial: &str) -> [u8; 5] {
    let h = Sha256::digest(format!("navigate-core-pi:{}", serial.trim().to_lowercase()));
    let mut out = [0u8; 5];
    out.copy_from_slice(&h[..5]);
    out
}

fn read_serial() -> String {
    let dt = std::fs::read("/sys/firmware/devicetree/base/serial-number")
        .ok()
        .map(|b| {
            String::from_utf8_lossy(&b)
                .trim_matches(char::from(0))
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());
    if let Some(s) = dt {
        return s;
    }
    if let Ok(c) = std::fs::read_to_string("/proc/cpuinfo") {
        for l in c.lines() {
            if let Some(v) = l.strip_prefix("Serial") {
                let v = v.trim_start_matches([' ', '\t', ':']).trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    let mid = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    if !mid.trim().is_empty() {
        return mid.trim().to_string();
    }
    // Senza numero di serie né machine-id (Docker): un identificativo fatto una volta e tenuto
    // nella cartella dei dati, così il codice resta lo stesso finché restano i dati.
    let Some(dir) = DATA_DIR.get().cloned().flatten() else {
        return String::new();
    };
    own_id(&dir)
}

static DATA_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

fn own_id(dir: &std::path::Path) -> String {
    let f = dir.join("identificativo");
    if let Ok(t) = std::fs::read_to_string(&f)
        && !t.trim().is_empty()
    {
        return t.trim().to_string();
    }
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        return String::new();
    }
    let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let _ = std::fs::write(&f, &id);
    id
}

/// Controlla firma e forma di un codice (non la scadenza né il Pi).
pub fn decode(code: &str) -> Result<Licence, &'static str> {
    let b = b32_decode(code).ok_or("Il codice contiene caratteri non validi")?;
    if b.len() != CODE_LEN {
        return Err("Il codice non è completo: incollalo tutto, così come ti è arrivato");
    }
    let (payload, sig) = b.split_at(PAYLOAD_LEN);
    if payload[0] != 1 {
        return Err("Codice di una versione più nuova: aggiorna Navigate Core Major");
    }
    let sig = Signature::from_slice(sig).map_err(|_| "Codice non valido")?;
    let mut msg = MAGIC.to_vec();
    msg.extend_from_slice(payload);
    let ok = PUBKEYS.iter().any(|k| {
        VerifyingKey::from_bytes(k)
            .map(|vk| vk.verify(&msg, &sig).is_ok())
            .unwrap_or(false)
    });
    if !ok {
        return Err("Codice non valido (controlla di averlo incollato tutto)");
    }
    let mut pi = [0u8; 5];
    pi.copy_from_slice(&payload[1..6]);
    let d = |i: usize| EPOCH_DAY + u16::from_be_bytes([payload[i], payload[i + 1]]) as i64;
    Ok(Licence {
        pi,
        issued: d(6),
        expires: d(8),
        serial: u16::from_be_bytes([payload[10], payload[11]]),
    })
}

/// Giorni dal 1970-01-01 → "aaaa-mm-gg".
pub fn day_str(days: i64) -> String {
    // algoritmo di Howard Hinnant (civil_from_days)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn today() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86400) as i64)
        .unwrap_or(0)
}

/// Stato della licenza a una certa data.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Mai attivato (o codice di un altro Pi): dimostrazione obbligatoria.
    None,
    Valid {
        lic: Licence,
        days_left: i64,
    },
    Expired {
        lic: Licence,
    },
}

/// Il codice vale per questo Pi a questa data? Con l'orologio indietro (prima dell'emissione,
/// Pi senza batteria dell'orologio) non si considera mai scaduto.
pub fn status_of(code: Option<&str>, pi: &[u8; 5], today: i64) -> Status {
    let Some(lic) = code.and_then(|c| decode(c).ok()) else {
        return Status::None;
    };
    if &lic.pi != pi {
        return Status::None;
    }
    if today < lic.issued || today <= lic.expires {
        let days_left = (lic.expires - today.max(lic.issued)).max(0);
        Status::Valid { lic, days_left }
    } else {
        Status::Expired { lic }
    }
}

// --- Stato salvato -------------------------------------------------------------------------

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let m = STATE.get_or_init(|| {
        Mutex::new(State {
            file: None,
            pi: pi_from_serial(&read_serial()),
            data: json!({}),
        })
    });
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

fn save(s: &State) {
    let Some(f) = &s.file else { return };
    let tmp = f.with_extension("json.tmp");
    let txt = serde_json::to_string_pretty(&s.data).unwrap_or_default();
    if let Err(e) = std::fs::write(&tmp, txt).and_then(|_| std::fs::rename(&tmp, f)) {
        warn!("licenza: non riesco a salvare {}: {e}", f.display());
    }
}

pub fn init(data_dir: Option<&PathBuf>) {
    let _ = DATA_DIR.set(data_dir.cloned());
    with(|s| {
        s.file = data_dir.map(|d| d.join("licenza.json"));
        if let Some(f) = &s.file
            && let Ok(t) = std::fs::read_to_string(f)
        {
            s.data = serde_json::from_str(&t).unwrap_or(json!({}));
        }
        info!("codice del Pi: {}", pi_code_str(&s.pi));
    });
    if enforced() {
        match status() {
            Status::None => info!("nessun codice di attivazione: si parte in dimostrazione"),
            Status::Valid { lic, days_left } => {
                info!(
                    "attivato fino al {} ({days_left} giorni)",
                    day_str(lic.expires)
                )
            }
            Status::Expired { lic } => warn!("codice scaduto il {}", day_str(lic.expires)),
        }
    }
}

pub fn status() -> Status {
    let (code, pi) = with(|s| (s.data["code"].as_str().map(str::to_string), s.pi));
    status_of(code.as_deref(), &pi, today())
}

/// Ci vuole la dimostrazione: attivazione in funzione e nessun codice valido per questo Pi.
pub fn demo_required() -> bool {
    enforced() && status() == Status::None
}

/// Codice scaduto: il Setup non salva più (navigazione e pannello vanno sempre).
pub fn setup_locked() -> bool {
    enforced() && matches!(status(), Status::Expired { .. })
}

pub fn locked_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "ok": false, "error": "Il codice di attivazione è scaduto: incolla il codice nuovo in Setup → Attivazione" })),
    )
        .into_response()
}

fn status_json() -> Value {
    let (pi, data) = with(|s| (s.pi, s.data.clone()));
    let mut v = json!({
        "enforced": enforced(),
        "pi": pi_code_str(&pi),
        "termsVersion": TERMS_VERSION,
        "accepted": data.get("accepted").cloned().unwrap_or(Value::Null),
        "renewUrl": data.get("renewUrl").cloned().unwrap_or(Value::Null),
        "lastOnline": data.get("lastOnline").cloned().unwrap_or(Value::Null),
    });
    match status() {
        Status::None => v["state"] = json!("none"),
        Status::Valid { lic, days_left } => {
            v["state"] = json!(if days_left <= WARN_DAYS {
                "expiring"
            } else {
                "valid"
            });
            v["expires"] = json!(day_str(lic.expires));
            v["issued"] = json!(day_str(lic.issued));
            v["daysLeft"] = json!(days_left);
            v["serial"] = json!(lic.serial);
        }
        Status::Expired { lic } => {
            v["state"] = json!("expired");
            v["expires"] = json!(day_str(lic.expires));
            v["serial"] = json!(lic.serial);
        }
    }
    v
}

fn bad(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": msg })),
    )
        .into_response()
}

/// Prova un codice per questo Pi: Ok(licenza) se vale oggi.
fn check_code(code: &str, pi: &[u8; 5]) -> Result<Licence, String> {
    let lic = decode(code).map_err(str::to_string)?;
    if &lic.pi != pi {
        return Err(format!(
            "Questo codice è per un altro Raspberry (codice del Pi {}), non per questo ({})",
            pi_code_str(&lic.pi),
            pi_code_str(pi)
        ));
    }
    match status_of(Some(code), pi, today()) {
        Status::Valid { lic, .. } => Ok(lic),
        _ => Err(format!(
            "Questo codice è scaduto il {}",
            day_str(lic.expires)
        )),
    }
}

async fn get_licenza() -> Json<Value> {
    Json(status_json())
}

/// POST /api/v1/licenza { code, name, accept, confirms: [...] } oppure { renewUrl }.
async fn post_licenza(headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !crate::setup::session_or_first(&headers) {
        return crate::setup::denied();
    }
    if let Some(u) = b.get("renewUrl") {
        let u = u.as_str().unwrap_or("").trim().to_string();
        if !u.is_empty() && !u.starts_with("https://") {
            return bad("L'indirizzo di rinnovo deve cominciare con https://");
        }
        with(|s| {
            s.data["renewUrl"] = if u.is_empty() { Value::Null } else { json!(u) };
            save(s);
        });
        if b.get("code").is_none() {
            return Json(json!({ "ok": true, "licenza": status_json() })).into_response();
        }
    }
    let code: String = b["code"]
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if code.is_empty() {
        return bad("Incolla il codice di attivazione");
    }
    let pi = with(|s| s.pi);
    let lic = match check_code(&code, &pi) {
        Ok(l) => l,
        Err(e) => return bad(&e),
    };
    // Condizioni d'uso: la prima volta (o se sono cambiate) si accettano con nome e conferme.
    let accepted_v = with(|s| s.data["accepted"]["terms"].as_u64().unwrap_or(0));
    let need_accept = accepted_v < TERMS_VERSION as u64;
    if need_accept || b.get("accept").is_some() {
        let name = b["name"].as_str().unwrap_or("").trim();
        if b["accept"] != true {
            return bad("Per attivare bisogna accettare le condizioni d'uso");
        }
        if name.chars().count() < 3 {
            return bad("Scrivi il nome di chi accetta (comandante o armatore)");
        }
        let confirms: Vec<Value> = b["confirms"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|v| v.is_string())
            .collect();
        if confirms.len() < CONFIRMS {
            return bad("Spunta tutte le conferme sulle impostazioni della barca");
        }
        let when = chrono_now();
        with(|s| {
            s.data["accepted"] = json!({
                "terms": TERMS_VERSION, "name": name.chars().take(80).collect::<String>(),
                "when": when, "confirms": confirms,
            });
        });
    }
    with(|s| {
        s.data["code"] = json!(code);
        s.data["activated"] = json!(chrono_now());
        save(s);
    });
    info!(
        "attivato con il codice n. {} fino al {}",
        lic.serial,
        day_str(lic.expires)
    );
    // Uscita dalla dimostrazione forzata.
    if crate::demo::active() {
        crate::demo::set(false);
    }
    Json(json!({ "ok": true, "licenza": status_json() })).into_response()
}

/// Quante conferme deve spuntare chi attiva (stesse della pagina Attivazione).
pub const CONFIRMS: usize = 4;

fn chrono_now() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (d, r) = (s.div_euclid(86400), s.rem_euclid(86400));
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        day_str(d),
        r / 3600,
        (r / 60) % 60,
        r % 60
    )
}

// --- Rinnovo online ------------------------------------------------------------------------

async fn fetch(url: &str) -> Option<String> {
    let out = tokio::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "20", url])
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn renew_once() {
    let (url, pi, last) = with(|s| {
        (
            s.data["renewUrl"].as_str().map(str::to_string),
            s.pi,
            s.data["lastOnline"].as_str().map(str::to_string),
        )
    });
    let Some(url) = url else { return };
    // una volta al mese (l'ultima data riuscita è in lastOnline)
    if let Some(d) = last.as_deref().and_then(|l| l.get(..10)) {
        // orologio indietro: si riprova più tardi
        if day_str(today()).as_str() < d {
            return;
        }
        let days = ONLINE_EVERY.as_secs() as i64 / 86400;
        if day_str(today() - days).as_str() < d {
            return;
        }
    }
    let target = format!("{}/{}.txt", url.trim_end_matches('/'), pi_code_str(&pi));
    let Some(text) = fetch(&target).await else {
        info!("licenza: rinnovo non raggiungibile ({target}), riprovo domani");
        return;
    };
    with(|s| {
        s.data["lastOnline"] = json!(chrono_now());
        save(s);
    });
    let code: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let Ok(new) = check_code(&code, &pi) else {
        info!("licenza: nessun codice nuovo valido su {target}");
        return;
    };
    let better = match status() {
        Status::Valid { lic, .. } | Status::Expired { lic } => new.expires > lic.expires,
        Status::None => false, // la prima attivazione la fa una persona (condizioni d'uso)
    };
    if better {
        with(|s| {
            s.data["code"] = json!(code);
            save(s);
        });
        info!("licenza rinnovata online fino al {}", day_str(new.expires));
    }
}

pub fn spawn() {
    if !enforced() {
        return;
    }
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            renew_once().await;
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });
}

pub fn router() -> Router {
    Router::new().route("/api/v1/licenza", get(get_licenza).post(post_licenza))
}

/// Per i comandi da terminale: codice del Pi di questa scheda.
pub fn this_pi_code() -> String {
    pi_code_str(&pi_from_serial(&read_serial()))
}

#[cfg(test)]
mod own_id_tests {
    #[test]
    fn stays_the_same() {
        let d = std::env::temp_dir().join(format!("licid-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = super::own_id(&d);
        let b = super::own_id(&d);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(a.len(), 32);
        assert_eq!(a, b);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    // Solo per le prove: chiave inventata, non è quella del venditore.
    const TEST_SEED: [u8; 32] = [7u8; 32];
    pub const TEST_PUB: [u8; 32] = [
        0xea, 0x4a, 0x6c, 0x63, 0xe2, 0x9c, 0x52, 0x0a, 0xbe, 0xf5, 0x50, 0x7b, 0x13, 0x2e, 0xc5,
        0xf9, 0x95, 0x47, 0x76, 0xae, 0xbe, 0xbe, 0x7b, 0x92, 0x42, 0x1e, 0xea, 0x69, 0x14, 0x46,
        0xd2, 0x2c,
    ];

    fn make(pi: [u8; 5], issued: i64, expires: i64, serial: u16) -> String {
        let mut p = vec![1u8];
        p.extend_from_slice(&pi);
        p.extend_from_slice(&((issued - EPOCH_DAY) as u16).to_be_bytes());
        p.extend_from_slice(&((expires - EPOCH_DAY) as u16).to_be_bytes());
        p.extend_from_slice(&serial.to_be_bytes());
        let mut msg = MAGIC.to_vec();
        msg.extend_from_slice(&p);
        let sig = SigningKey::from_bytes(&TEST_SEED).sign(&msg);
        p.extend_from_slice(&sig.to_bytes());
        group(&b32_encode(&p), 5)
    }

    #[test]
    fn test_key_matches() {
        assert_eq!(
            SigningKey::from_bytes(&TEST_SEED)
                .verifying_key()
                .to_bytes(),
            TEST_PUB
        );
    }

    #[test]
    fn days() {
        assert_eq!(day_str(EPOCH_DAY), "2026-01-01");
        assert_eq!(day_str(20793), "2026-12-06");
    }

    #[test]
    fn base32_roundtrip() {
        let b: Vec<u8> = (0..=255u8).collect();
        assert_eq!(b32_decode(&b32_encode(&b)).unwrap(), b);
        assert_eq!(b32_decode("ol-1i").unwrap(), b32_decode("01 11").unwrap());
    }

    #[test]
    fn codes() {
        let pi = pi_from_serial("10000000abcdef01");
        let other = pi_from_serial("10000000abcdef02");
        let c = make(pi, 20793, 20793 + 365, 12);
        let lic = decode(&c).unwrap();
        assert_eq!(lic.serial, 12);
        assert_eq!(lic.pi, pi);
        // valido, in avviso, scaduto, altro Pi, orologio indietro
        assert!(matches!(
            status_of(Some(&c), &pi, 20800),
            Status::Valid { days_left: 358, .. }
        ));
        assert!(matches!(
            status_of(Some(&c), &pi, 20793 + 365),
            Status::Valid { days_left: 0, .. }
        ));
        assert!(matches!(
            status_of(Some(&c), &pi, 20793 + 366),
            Status::Expired { .. }
        ));
        assert_eq!(status_of(Some(&c), &other, 20800), Status::None);
        assert!(matches!(
            status_of(Some(&c), &pi, 100),
            Status::Valid { .. }
        ));
        assert_eq!(status_of(None, &pi, 20800), Status::None);
        // una lettera cambiata = firma sbagliata
        let mut bad = c.clone().into_bytes();
        let i = bad.iter().position(|&x| x == b'-').unwrap() + 3;
        bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
        assert!(decode(std::str::from_utf8(&bad).unwrap()).is_err());
        assert!(decode(&c[..40]).is_err());
        // minuscole e spazi vanno bene
        assert!(decode(&c.to_lowercase().replace('-', " ")).is_ok());
    }

    /// Codice fatto da tools/licenza.py con la chiave di prova: Python e Rust si capiscono.
    #[test]
    fn code_from_python_tool() {
        let c = "06H0D-Q7QWW-0N60P-0000K-YH14R-M26Z8-XX0JJ-7B822-14YK0-62QT5-9VEV6-6N73Q-RFC8M-YEN5B-C24RE-CRPAX-Z2V4T-T4G40-H9YJQ-A7W67-KGADB-D5YX6-D3FMX-S65WA-0C";
        let lic = decode(c).unwrap();
        assert_eq!(pi_code_str(&lic.pi), "M83D-SXZ7");
        assert_eq!(lic.pi, pi_from_serial("10000000abcdef01"));
        assert_eq!(day_str(lic.issued), "2026-12-06");
        assert_eq!(day_str(lic.expires), "2027-12-06");
        assert_eq!(lic.serial, 1);
    }

    #[test]
    fn pi_code_shape() {
        let s = pi_code_str(&pi_from_serial("x"));
        assert_eq!(s.len(), 9);
        assert_eq!(&s[4..5], "-");
    }
}
