//! Associazione di un nuovo giroscopio Esp-Now alla Heltec (firmware modem ≥ 0.3.1, comandi
//! `IMU?`, `IMU PAIR`, `IMU MAC aa:bb:cc:dd:ee:ff`, risposte `# imu ...`).
//!
//! La Heltec accetta un solo giroscopio e `IMU PAIR` lo dimentica **subito**, prima di trovarne
//! un altro (il primo che trasmette `$PNVIMU`, anche di un'altra barca). Quindi:
//! - prima si legge il MAC attuale con `IMU?` e lo si salva su disco (`imu-pair.json`);
//! - se si annulla, scade il tempo, il nuovo non manda dati o la Heltec/il core si riavviano a
//!   metà, si rimette il MAC vecchio con `IMU MAC` e lo si controlla con `IMU?`; se non riesce
//!   resta in sospeso e si riprova al prossimo READY della Heltec;
//! - riuscita solo con il MAC confermato da `IMU?` **e** frasi del giroscopio arrivate davvero;
//! - dopo un cambio il montaggio torna "da verificare".
//!
//! Una sola operazione alla volta. I comandi passano dalla stessa porta della radio (con lo
//! stesso tempo massimo di scrittura) e non fermano GPS, LoRa, MOB o allarmi.

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

/// Firmware del modem con i comandi IMU.
const MIN_VERSION: (u32, u32, u32) = (0, 3, 1);
#[cfg(not(test))]
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(not(test))]
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(not(test))]
const DATA_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(not(test))]
const READY_SETTLE: Duration = Duration::from_secs(2);
#[cfg(test)]
const REPLY_TIMEOUT: Duration = Duration::from_millis(400);
#[cfg(test)]
const PAIR_TIMEOUT: Duration = Duration::from_millis(1500);
#[cfg(test)]
const DATA_TIMEOUT: Duration = Duration::from_millis(800);
#[cfg(test)]
const READY_SETTLE: Duration = Duration::from_millis(50);
/// Frasi del giroscopio da vedere prima di dire "associato".
const DATA_LINES: u64 = 3;
const POLL: Duration = Duration::from_millis(100);

static CMD: Mutex<Option<UnboundedSender<String>>> = Mutex::new(None);
static ST: Mutex<St> = Mutex::new(St::new());
static IMU_LINES: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq)]
struct Status {
    on: bool,
    mac: Option<String>,
    sentences: u64,
    dropped: u64,
    bad: u64,
    foreign: u64,
    at_ms: u64,
}

struct St {
    version: Option<String>,
    ready_seq: u64,
    status: Option<Status>,
    status_seq: u64,
    paired: Option<String>,
    paired_seq: u64,
    bad_seq: u64,
    /// cosa sta facendo (per lo schermo)
    phase: &'static str,
    message: Option<String>,
    ok: Option<bool>,
    at_ms: u64,
    /// MAC di prima dell'ultimo cambio riuscito (per tornare indietro)
    undo: Option<String>,
    /// MAC da rimettere (cambio interrotto), anche dopo un riavvio del core
    restore: Option<String>,
}

impl St {
    const fn new() -> Self {
        Self {
            version: None,
            ready_seq: 0,
            status: None,
            status_seq: 0,
            paired: None,
            paired_seq: 0,
            bad_seq: 0,
            phase: "idle",
            message: None,
            ok: None,
            at_ms: 0,
            undo: None,
            restore: None,
        }
    }
}

fn st() -> std::sync::MutexGuard<'static, St> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    crate::bus::now_ms()
}

/// All'avvio: un cambio rimasto a metà (core spento durante l'associazione) si sistema al
/// primo READY della Heltec.
pub fn init(data_dir: Option<&PathBuf>) {
    let path = data_dir.map(|d| d.join("imu-pair.json"));
    let old = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["restoreMac"].as_str().and_then(norm_mac));
    if let Some(m) = &old {
        tracing::warn!("giroscopio: associazione interrotta, al collegamento si rimette {m}");
    }
    st().restore = old;
    let _ = PATH.set(path);
}

/// Salvataggio immediato (non in coda): deve essere su disco prima di `IMU PAIR`.
fn save_restore(mac: Option<&str>) -> bool {
    let Some(Some(p)) = PATH.get() else {
        return true;
    };
    match mac {
        Some(m) => {
            let tmp = p.with_extension("json.tmp");
            std::fs::write(&tmp, json!({ "restoreMac": m }).to_string())
                .and_then(|_| std::fs::rename(&tmp, p))
                .is_ok()
        }
        None => match std::fs::remove_file(p) {
            Ok(()) => true,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        },
    }
}

/// La porta della Heltec è aperta (`Some`) o chiusa.
pub fn set_link(tx: Option<UnboundedSender<String>>) {
    *CMD.lock().unwrap_or_else(|e| e.into_inner()) = tx;
}

fn send(cmd: &str) -> bool {
    CMD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|t| t.send(format!("{cmd}\n")).is_ok())
}

fn version_ok(v: &str) -> bool {
    let mut p = v.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
    let t = (
        p.next().unwrap_or(0),
        p.next().unwrap_or(0),
        p.next().unwrap_or(0),
    );
    t >= MIN_VERSION
}

/// `READY <versione> <id> ...` della Heltec (avvio o riavvio della scheda).
pub fn on_ready(text: &str) {
    let restore = {
        let mut s = st();
        s.version = text.split_whitespace().nth(1).map(str::to_string);
        s.ready_seq += 1;
        s.restore.clone()
    };
    // Cambio interrotto: si rimette il giroscopio di prima (se nessuno sta già lavorando).
    if let Some(old) = restore
        && !BUSY.swap(true, Ordering::SeqCst)
    {
        tokio::spawn(async move {
            // la scheda ha appena finito di avviarsi
            tokio::time::sleep(READY_SETTLE).await;
            let r = put_back(&old).await;
            finish(
                r.is_ok(),
                r.err().unwrap_or_else(|| {
                    format!("Associazione interrotta: rimesso il giroscopio di prima ({old})")
                }),
            );
        });
    }
}

/// Una frase `IMU ...` del giroscopio è arrivata.
pub fn on_sentence() {
    IMU_LINES.fetch_add(1, Ordering::Relaxed);
}

/// Righe `# imu ...` della Heltec.
pub fn on_line(text: &str) {
    let Some(rest) = text.strip_prefix("# imu ") else {
        return;
    };
    let mut s = st();
    if let Some(mac) = rest.strip_prefix("paired with gyro ") {
        s.paired = norm_mac(mac);
        s.paired_seq += 1;
    } else if rest.starts_with("bad MAC") {
        s.bad_seq += 1;
    } else if let Some(st) = parse_status(rest) {
        s.status = Some(st);
        s.status_seq += 1;
    }
}

/// `on|off <mac|none> <frasi> <perse> <scartate> <altri>`
fn parse_status(rest: &str) -> Option<Status> {
    let f: Vec<&str> = rest.split_whitespace().collect();
    if f.len() != 6 || !(f[0] == "on" || f[0] == "off") {
        return None;
    }
    let n = |i: usize| f[i].parse::<u64>().ok();
    Some(Status {
        on: f[0] == "on",
        mac: if f[1] == "none" {
            None
        } else {
            Some(norm_mac(f[1])?)
        },
        sentences: n(2)?,
        dropped: n(3)?,
        bad: n(4)?,
        foreign: n(5)?,
        at_ms: now_ms(),
    })
}

/// `aa:bb:cc:dd:ee:ff` (anche maiuscolo o con `-`), minuscolo; altrimenti `None`.
fn norm_mac(m: &str) -> Option<String> {
    let m = m.trim().to_ascii_lowercase().replace('-', ":");
    let parts: Vec<&str> = m.split(':').collect();
    (parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
        && m != "00:00:00:00:00:00"
        && m != "ff:ff:ff:ff:ff:ff")
        .then_some(m)
}

fn set_phase(phase: &'static str, msg: impl Into<String>) {
    let mut s = st();
    s.phase = phase;
    s.message = Some(msg.into());
    s.ok = None;
    s.at_ms = now_ms();
}

fn finish(ok: bool, msg: String) {
    if ok {
        tracing::info!("giroscopio: {msg}");
    } else {
        tracing::warn!("giroscopio: {msg}");
    }
    {
        let mut s = st();
        s.phase = "idle";
        s.message = Some(msg);
        s.ok = Some(ok);
        s.at_ms = now_ms();
    }
    CANCEL.store(false, Ordering::SeqCst);
    BUSY.store(false, Ordering::SeqCst);
}

/// Aspetta finché `f` dà un valore, al più `max`.
async fn wait<T>(max: Duration, mut f: impl FnMut(&St) -> Option<T>) -> Option<T> {
    let end = Instant::now() + max;
    loop {
        if let Some(v) = f(&st()) {
            return Some(v);
        }
        if Instant::now() >= end {
            return None;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// `IMU?` e la risposta.
async fn query() -> Option<Status> {
    let seq = st().status_seq;
    if !send("IMU?") {
        return None;
    }
    wait(REPLY_TIMEOUT, |s| {
        (s.status_seq > seq).then(|| s.status.clone()).flatten()
    })
    .await
}

/// `IMU MAC <mac>`, poi controllo con `IMU?`.
async fn set_mac(mac: &str) -> Result<(), String> {
    let (pseq, bseq) = {
        let s = st();
        (s.paired_seq, s.bad_seq)
    };
    if !send(&format!("IMU MAC {mac}")) {
        return Err("Heltec non collegata".into());
    }
    let r = wait(REPLY_TIMEOUT, |s| {
        if s.bad_seq > bseq {
            Some(Err("la Heltec dice che il MAC non è valido".to_string()))
        } else if s.paired_seq > pseq {
            Some(Ok(s.paired.clone()))
        } else {
            None
        }
    })
    .await
    .ok_or("la Heltec non ha risposto")??;
    if r.as_deref() != Some(mac) {
        return Err(format!(
            "la Heltec ha agganciato {} invece di {mac}",
            r.unwrap_or_default()
        ));
    }
    match query().await {
        Some(st) if st.mac.as_deref() == Some(mac) => Ok(()),
        Some(_) => Err("la Heltec non conferma il MAC".into()),
        None => Err("la Heltec non ha risposto a IMU?".into()),
    }
}

/// Rimette il giroscopio di prima; se non riesce resta da rimettere (anche dopo un riavvio).
async fn put_back(old: &str) -> Result<(), String> {
    match set_mac(old).await {
        Ok(()) => {
            save_restore(None);
            st().restore = None;
            Ok(())
        }
        Err(e) => {
            st().restore = Some(old.to_string());
            Err(format!(
                "NON sono riuscito a rimettere il giroscopio di prima ({old}): {e}. Riprovo quando la Heltec si ricollega, oppure premi Annulla/riprova"
            ))
        }
    }
}

/// Frasi del giroscopio arrivate da `since` (contatore), entro `max`.
async fn data_after(since: u64, max: Duration) -> bool {
    let end = Instant::now() + max;
    while Instant::now() < end {
        if IMU_LINES.load(Ordering::Relaxed) >= since + DATA_LINES {
            return true;
        }
        if CANCEL.load(Ordering::SeqCst) {
            return false;
        }
        tokio::time::sleep(POLL).await;
    }
    false
}

fn changed(old: Option<&str>, new: &str) {
    tracing::info!(
        "giroscopio associato: {new} (prima: {})",
        old.unwrap_or("nessuno")
    );
    st().undo = old.map(str::to_string);
    crate::imu::mark_unverified();
}

/// Prima del cambio: Heltec pronta e aggiornata, nessuna operazione in corso.
fn precheck() -> Result<(), &'static str> {
    let s = st();
    if CMD.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        return Err("La Heltec non è collegata");
    }
    match s.version.as_deref() {
        Some(v) if version_ok(v) => Ok(()),
        Some(_) => Err("Il firmware della Heltec è troppo vecchio (serve 0.3.1 o più)"),
        None => Err("La Heltec non si è ancora presentata (READY): riprova fra poco"),
    }
}

/// Associazione automatica: il primo giroscopio che trasmette.
async fn run_pair() {
    let Some(st0) = query().await else {
        return finish(
            false,
            "La Heltec non risponde a IMU?: niente cambiato".into(),
        );
    };
    let Some(old) = st0.mac else {
        // Senza un giroscopio di prima, IMU PAIR resterebbe aperto (0.3.2 non ha "annulla").
        return finish(
            false,
            "Nessun giroscopio associato ora: inserisci il MAC del nuovo a mano".into(),
        );
    };
    if !save_restore(Some(&old)) {
        return finish(
            false,
            "Non riesco a salvare il MAC di prima su disco: niente cambiato".into(),
        );
    }
    st().restore = Some(old.clone());
    let (pseq, rseq) = {
        let s = st();
        (s.paired_seq, s.ready_seq)
    };
    if !send("IMU PAIR") {
        let r = put_back(&old).await;
        return finish(false, r.err().unwrap_or("Heltec non collegata".into()));
    }
    set_phase(
        "waiting",
        "In attesa del nuovo giroscopio: deve essere acceso solo quello nuovo",
    );
    let got = wait(PAIR_TIMEOUT, |s| {
        if CANCEL.load(Ordering::SeqCst) {
            Some(Err("Annullato"))
        } else if s.ready_seq != rseq {
            Some(Err("La Heltec si è riavviata"))
        } else if s.paired_seq > pseq {
            Some(Ok(s.paired.clone()))
        } else {
            None
        }
    })
    .await
    .unwrap_or(Err("Nessun giroscopio nuovo in 2 minuti"));
    let new = match got {
        Ok(Some(m)) => m,
        Ok(None) | Err(_) => {
            let why = got.err().unwrap_or("Risposta della Heltec non valida");
            set_phase("restoring", "Rimetto il giroscopio di prima…");
            let r = put_back(&old).await;
            return finish(
                false,
                r.err()
                    .unwrap_or_else(|| format!("{why}: rimesso il giroscopio di prima ({old})")),
            );
        }
    };
    if new == old {
        save_restore(None);
        st().restore = None;
        return finish(
            false,
            format!(
                "È tornato lo stesso giroscopio di prima ({old}): era ancora acceso? Spegnilo e riprova"
            ),
        );
    }
    confirm_new(Some(old), new).await;
}

/// Il nuovo MAC è agganciato: conferma con IMU? e dati veri, altrimenti si torna indietro.
async fn confirm_new(old: Option<String>, new: String) {
    set_phase("checking", format!("Controllo il giroscopio {new}…"));
    let lines = IMU_LINES.load(Ordering::Relaxed);
    let confirmed = matches!(query().await, Some(s) if s.mac.as_deref() == Some(&new));
    let data = confirmed && data_after(lines, DATA_TIMEOUT).await;
    if confirmed && data {
        save_restore(None);
        st().restore = None;
        changed(old.as_deref(), &new);
        return finish(
            true,
            format!("Associato il giroscopio {new}. Montaggio da verificare con la prova"),
        );
    }
    let why = if !confirmed {
        "la Heltec non conferma il nuovo MAC"
    } else if CANCEL.load(Ordering::SeqCst) {
        "annullato"
    } else {
        "non arrivano dati dal nuovo giroscopio"
    };
    match old {
        Some(old) => {
            set_phase("restoring", "Rimetto il giroscopio di prima…");
            let r = put_back(&old).await;
            finish(
                false,
                r.err().unwrap_or_else(|| {
                    format!("{new}: {why}. Rimesso il giroscopio di prima ({old})")
                }),
            );
        }
        None => {
            // Non c'era niente da rimettere: resta il nuovo.
            changed(None, &new);
            finish(
                false,
                format!("Associato {new}, ma {why}: controlla che sia acceso e vicino"),
            );
        }
    }
}

/// Associazione a un MAC scritto a mano (anche "torna a quello di prima").
async fn run_mac(new: String) {
    let Some(st0) = query().await else {
        return finish(
            false,
            "La Heltec non risponde a IMU?: niente cambiato".into(),
        );
    };
    let old = st0.mac;
    if old.as_deref() == Some(&new) {
        return finish(true, format!("Il giroscopio {new} è già quello associato"));
    }
    if let Some(o) = &old {
        if !save_restore(Some(o)) {
            return finish(
                false,
                "Non riesco a salvare il MAC di prima su disco: niente cambiato".into(),
            );
        }
        st().restore = Some(o.clone());
    }
    set_phase("setting", format!("Imposto il giroscopio {new}…"));
    if let Err(e) = set_mac(&new).await {
        return match old {
            Some(o) => {
                let r = put_back(&o).await;
                finish(
                    false,
                    r.err()
                        .unwrap_or_else(|| format!("{e}: rimesso il giroscopio di prima ({o})")),
                )
            }
            None => finish(false, format!("{e}: niente cambiato")),
        };
    }
    confirm_new(old, new).await;
}

async fn get_state() -> Json<Value> {
    Json(state_json())
}

fn state_json() -> Value {
    let s = st();
    let link = CMD.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    json!({
        "connected": link,
        "version": s.version,
        "supported": s.version.as_deref().is_some_and(version_ok),
        "status": s.status.as_ref().map(|st| json!({
            "on": st.on, "mac": st.mac, "sentences": st.sentences, "dropped": st.dropped,
            "bad": st.bad, "foreign": st.foreign, "ageMs": now_ms().saturating_sub(st.at_ms),
        })),
        "busy": BUSY.load(Ordering::SeqCst),
        "phase": s.phase,
        "message": s.message,
        "ok": s.ok,
        "atMs": s.at_ms,
        "undo": s.undo,
        "restorePending": s.restore,
    })
}

fn bad(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// `{action: "status"|"pair"|"mac"|"undo"|"cancel", mac}`
async fn command(Json(b): Json<Value>) -> Response {
    let action = b["action"].as_str().unwrap_or("");
    if action == "cancel" {
        let restore = st().restore.clone();
        if BUSY.load(Ordering::SeqCst) {
            CANCEL.store(true, Ordering::SeqCst);
        } else if let Some(old) = restore {
            // Riprova a rimettere quello di prima.
            if let Err(e) = precheck() {
                return bad(StatusCode::CONFLICT, e);
            }
            BUSY.store(true, Ordering::SeqCst);
            tokio::spawn(async move {
                let r = put_back(&old).await;
                finish(
                    r.is_ok(),
                    r.err()
                        .unwrap_or_else(|| format!("Rimesso il giroscopio di prima ({old})")),
                );
            });
        }
        return Json(json!({ "ok": true, "state": state_json() })).into_response();
    }
    if action == "status" {
        if CMD.lock().unwrap_or_else(|e| e.into_inner()).is_some() && !BUSY.load(Ordering::SeqCst) {
            let _ = send("IMU?");
        }
        return Json(json!({ "ok": true, "state": state_json() })).into_response();
    }
    let undo = st().undo.clone();
    let mac = match action {
        "pair" => None,
        "mac" => match b["mac"].as_str().and_then(norm_mac) {
            Some(m) => Some(m),
            None => {
                return bad(
                    StatusCode::BAD_REQUEST,
                    "MAC non valido: scrivilo come aa:bb:cc:dd:ee:ff",
                );
            }
        },
        "undo" => match undo {
            Some(m) => Some(m),
            None => return bad(StatusCode::CONFLICT, "Non c'è un giroscopio precedente"),
        },
        _ => return bad(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    if let Err(e) = precheck() {
        return bad(StatusCode::CONFLICT, e);
    }
    if st().restore.is_some() {
        return bad(
            StatusCode::CONFLICT,
            "Prima va rimesso il giroscopio di prima (associazione interrotta): premi Riprova",
        );
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return bad(StatusCode::CONFLICT, "C'è già un'associazione in corso");
    }
    CANCEL.store(false, Ordering::SeqCst);
    set_phase("starting", "Leggo il giroscopio associato…");
    match mac {
        None => tokio::spawn(run_pair()),
        Some(m) => tokio::spawn(run_mac(m)),
    };
    Json(json!({ "ok": true, "state": state_json() })).into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/imu/pair", routing::get(get_state).post(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una Heltec finta con il firmware 0.3.2: risponde ai comandi come la vera.
    struct Fake {
        mac: Option<String>,
        /// non risponde a IMU MAC (scheda bloccata)
        deaf: bool,
        /// giroscopi accesi che trasmettono
        on: Vec<String>,
    }

    type FakeRef = std::sync::Arc<Mutex<Fake>>;

    fn fake(mac: Option<&str>) -> FakeRef {
        let f = std::sync::Arc::new(Mutex::new(Fake {
            mac: mac.map(str::to_string),
            deaf: false,
            on: Vec::new(),
        }));
        // I giroscopi accesi trasmettono di continuo.
        let fg = f.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let on = fg.lock().unwrap().on.clone();
                for g in on {
                    gyro_sends(&fg, &g, 1);
                }
            }
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        set_link(Some(tx));
        let ff = f.clone();
        tokio::spawn(async move {
            while let Some(c) = rx.recv().await {
                let c = c.trim().to_string();
                let reply = {
                    let mut f = ff.lock().unwrap();
                    if c == "IMU?" {
                        Some(format!(
                            "# imu on {} 10 0 0 0",
                            f.mac.clone().unwrap_or("none".into())
                        ))
                    } else if c == "IMU PAIR" {
                        f.mac = None;
                        Some("# imu waiting for a gyro".into())
                    } else if let Some(m) = c.strip_prefix("IMU MAC ") {
                        if f.deaf {
                            None
                        } else {
                            f.mac = Some(m.to_string());
                            Some(format!("# imu paired with gyro {m}"))
                        }
                    } else {
                        None
                    }
                };
                tokio::time::sleep(Duration::from_millis(5)).await;
                if let Some(r) = reply {
                    on_line(&r);
                }
            }
        });
        f
    }

    fn power(f: &FakeRef, on: &[&str]) {
        f.lock().unwrap().on = on.iter().map(|s| s.to_string()).collect();
    }

    /// Un giroscopio trasmette: la Heltec lo aggancia se è libera, poi passa le sue frasi.
    fn gyro_sends(f: &FakeRef, mac: &str, lines: u32) {
        let mut g = f.lock().unwrap();
        if g.mac.is_none() && !g.deaf {
            g.mac = Some(mac.to_string());
            on_line(&format!("# imu paired with gyro {mac}"));
        }
        if g.mac.as_deref() == Some(mac) {
            for _ in 0..lines {
                on_sentence();
            }
        }
    }

    async fn cmd(b: Value) -> StatusCode {
        command(Json(b)).await.status()
    }

    async fn done() -> (bool, String) {
        for _ in 0..200 {
            if !BUSY.load(Ordering::SeqCst) {
                let s = st();
                return (s.ok.unwrap_or(false), s.message.clone().unwrap_or_default());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("associazione mai finita");
    }

    async fn phase(p: &str) {
        for _ in 0..200 {
            if st().phase == p {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("fase {p} mai raggiunta");
    }

    const OLD: &str = "b8:f0:09:cd:01:30";
    const NEW: &str = "24:6f:28:aa:bb:cc";

    /// Tutti i casi in un test solo: lo stato è globale.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pairing_never_loses_the_old_gyro() {
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");

        // 1. riuscita: il vecchio è spento, il nuovo trasmette
        let f = fake(Some(OLD));
        crate::imu::init(None);
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        power(&f, &[NEW]);
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(NEW));
        assert_eq!(st().undo.as_deref(), Some(OLD));
        assert!(st().restore.is_none());
        assert!(!crate::imu::get().verified);

        // 2. torna indietro con "undo"
        power(&f, &[OLD]);
        assert_eq!(cmd(json!({ "action": "undo" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 3. il vecchio era ancora acceso: "è lo stesso"
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("stesso"), "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 4. nessun giroscopio nuovo entro il tempo: torna il vecchio
        power(&f, &[]);
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("rimesso"), "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 5. annullato durante l'attesa
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        assert_eq!(cmd(json!({ "action": "cancel" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.starts_with("Annullato"), "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 6. la Heltec si riavvia durante l'attesa
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("riavviata"), "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 7. MAC scritto a mano, ma il nuovo non trasmette: torna il vecchio
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": "zz" })).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": NEW })).await,
            StatusCode::OK
        );
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("non arrivano dati"), "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));

        // 8. la Heltec non rimette il vecchio: resta da rimettere, si riprova al READY
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        f.lock().unwrap().deaf = true;
        assert_eq!(cmd(json!({ "action": "cancel" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("NON sono riuscito"), "{msg}");
        assert_eq!(st().restore.as_deref(), Some(OLD));
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        f.lock().unwrap().deaf = false;
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        tokio::time::sleep(Duration::from_millis(30)).await;
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert_eq!(f.lock().unwrap().mac.as_deref(), Some(OLD));
        assert!(st().restore.is_none());

        // 9. nessun giroscopio associato: l'automatico è rifiutato (resterebbe aperto)
        f.lock().unwrap().mac = None;
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("a mano"), "{msg}");

        // 10. firmware vecchio, Heltec scollegata
        on_ready("READY 0.3.0 0000ABCD 869.525 7 14");
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        set_link(None);
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
    }

    #[test]
    fn status_lines_are_read() {
        let s = parse_status("on B8:F0:09:CD:01:30 120 1 2 3").unwrap();
        assert!(s.on);
        assert_eq!(s.mac.as_deref(), Some("b8:f0:09:cd:01:30"));
        assert_eq!((s.sentences, s.dropped, s.bad, s.foreign), (120, 1, 2, 3));
        assert_eq!(parse_status("off none 0 0 0 0").unwrap().mac, None);
        assert!(parse_status("ESP-NOW listening on channel 1, gyro x").is_none());
        assert!(parse_status("waiting for a gyro").is_none());
    }

    #[test]
    fn macs_and_versions() {
        assert_eq!(
            norm_mac("B8-F0-09-CD-01-30").as_deref(),
            Some("b8:f0:09:cd:01:30")
        );
        assert!(norm_mac("b8:f0:09:cd:01").is_none());
        assert!(norm_mac("b8:f0:09:cd:01:3g").is_none());
        assert!(norm_mac("ff:ff:ff:ff:ff:ff").is_none());
        assert!(version_ok("0.3.2") && version_ok("0.3.1") && version_ok("1.0"));
        assert!(!version_ok("0.3.0") && !version_ok("0.2.9") && !version_ok("x"));
    }
}
