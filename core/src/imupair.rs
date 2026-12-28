//! Associazione di un nuovo giroscopio Esp-Now alla Heltec (firmware modem ≥ 0.3.1, comandi
//! `IMU?`, `IMU PAIR`, `IMU MAC aa:bb:cc:dd:ee:ff`, risposte `# imu ...`).
//!
//! La Heltec accetta un solo giroscopio e `IMU PAIR` lo dimentica **subito**, prima di trovarne
//! un altro (il primo che trasmette `$PNVIMU`, anche di un'altra barca). Quindi:
//! - serve la cartella dati: prima si legge il MAC attuale con `IMU?`, il montaggio torna "da
//!   verificare" e il MAC vecchio va su disco (`imu-pair.json`, scrittura sincronizzata);
//!   solo dopo si manda `IMU PAIR` / `IMU MAC`;
//! - se si annulla, scade il tempo, il nuovo non manda dati o la Heltec/il core si riavviano a
//!   metà, si rimette il MAC vecchio con `IMU MAC` e lo si controlla con `IMU?`; se non riesce
//!   si riprova da soli con pause crescenti (e subito dopo ogni READY) finché non riesce;
//! - un file `imu-pair.json` rovinato è un errore (non "niente in sospeso");
//! - riuscita solo con il MAC confermato da `IMU?` **e** frasi `$PNVIMU` valide il cui contatore
//!   avanza per almeno qualche secondo e ancora recenti alla fine;
//! - durante il cambio le frasi del giroscopio non vanno sugli schermi.
//!
//! Una sola operazione alla volta. I comandi passano dalla stessa porta della radio (con lo
//! stesso tempo massimo di scrittura) e non fermano GPS, LoRa, MOB o allarmi; i file si
//! scrivono fuori dai thread del server.

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

/// Firmware del modem con i comandi IMU.
const MIN_VERSION: (u32, u32, u32) = (0, 3, 1);
#[cfg(not(test))]
mod t {
    use std::time::Duration;
    pub const REPLY: Duration = Duration::from_secs(3);
    pub const PAIR: Duration = Duration::from_secs(120);
    pub const DATA: Duration = Duration::from_secs(15);
    /// i dati del nuovo devono arrivare per almeno questo tempo
    pub const DATA_SPAN: Duration = Duration::from_secs(3);
    pub const DATA_FRESH: Duration = Duration::from_millis(1500);
    pub const READY_SETTLE: Duration = Duration::from_secs(2);
    pub const RETRY_BASE: Duration = Duration::from_secs(5);
    pub const RETRY_MAX: Duration = Duration::from_secs(60);
    pub const POLL: Duration = Duration::from_millis(100);
}
#[cfg(test)]
mod t {
    use std::time::Duration;
    pub const REPLY: Duration = Duration::from_millis(400);
    pub const PAIR: Duration = Duration::from_millis(1500);
    pub const DATA: Duration = Duration::from_millis(1500);
    pub const DATA_SPAN: Duration = Duration::from_millis(300);
    pub const DATA_FRESH: Duration = Duration::from_millis(200);
    pub const READY_SETTLE: Duration = Duration::from_millis(50);
    pub const RETRY_BASE: Duration = Duration::from_millis(150);
    pub const RETRY_MAX: Duration = Duration::from_millis(600);
    pub const POLL: Duration = Duration::from_millis(20);
}
/// Frasi `$PNVIMU` diverse da vedere prima di dire "associato".
const DATA_PACKETS: u32 = 5;

static CMD: Mutex<Option<UnboundedSender<String>>> = Mutex::new(None);
static ST: Mutex<St> = Mutex::new(St::new());
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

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

/// Le frasi `$PNVIMU` arrivate dall'inizio del controllo.
#[derive(Default, Clone, Copy)]
struct Pnv {
    n: u32,
    last_cnt: Option<u64>,
    first_at: Option<Instant>,
    last_at: Option<Instant>,
}

struct St {
    version: Option<String>,
    ready_seq: u64,
    status: Option<Status>,
    status_seq: u64,
    paired: Option<String>,
    paired_seq: u64,
    bad_seq: u64,
    pnv: Pnv,
    /// numero dell'operazione (per lo schermo)
    op: u64,
    /// cosa sta facendo (per lo schermo)
    phase: &'static str,
    message: Option<String>,
    ok: Option<bool>,
    at_ms: u64,
    /// MAC di prima dell'ultimo cambio riuscito (per tornare indietro)
    undo: Option<String>,
    /// MAC da rimettere (cambio interrotto), anche dopo un riavvio del core
    restore: Option<String>,
    /// `imu-pair.json` c'è ma non si legge: non si sa cosa rimettere
    corrupt: bool,
    tries: u32,
    next_try: Option<Instant>,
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
            pnv: Pnv {
                n: 0,
                last_cnt: None,
                first_at: None,
                last_at: None,
            },
            op: 0,
            phase: "idle",
            message: None,
            ok: None,
            at_ms: 0,
            undo: None,
            restore: None,
            corrupt: false,
            tries: 0,
            next_try: None,
        }
    }
}

fn st() -> std::sync::MutexGuard<'static, St> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    crate::bus::now_ms()
}

/// Quando è partito il core: lo schermo capisce che i numeri delle operazioni sono ripartiti.
fn boot_ms() -> u64 {
    static BOOT: OnceLock<u64> = OnceLock::new();
    *BOOT.get_or_init(now_ms)
}

fn dir() -> Option<PathBuf> {
    DIR.get().cloned().flatten()
}

fn pending_path() -> Option<PathBuf> {
    dir().map(|d| d.join("imu-pair.json"))
}

fn prev_path() -> Option<PathBuf> {
    dir().map(|d| d.join("imu-prev.json"))
}

/// All'avvio: un cambio rimasto a metà (core spento durante l'associazione) si sistema appena
/// la Heltec risponde.
pub fn init(data_dir: Option<&PathBuf>) {
    let _ = DIR.set(data_dir.cloned());
    boot_ms();
    let mut s = st();
    if let Some(p) = pending_path() {
        match read_pending(&p) {
            Ok(None) => {}
            Ok(Some(m)) => {
                tracing::warn!(
                    "giroscopio: associazione interrotta, al collegamento si rimette {m}"
                );
                s.restore = Some(m);
                s.next_try = Some(Instant::now());
            }
            Err(()) => {
                tracing::error!(
                    "giroscopio: {} illeggibile: non so quale giroscopio rimettere",
                    p.display()
                );
                s.corrupt = true;
                s.ok = Some(false);
                s.message = Some(
                    "Il file dell'associazione del giroscopio è rovinato: non so quale giroscopio rimettere. Associa a mano il MAC giusto".into(),
                );
            }
        }
    }
    s.undo = prev_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["undoMac"].as_str().and_then(norm_mac));
}

/// `Ok(None)`: niente in sospeso; `Ok(Some(mac))`: da rimettere; `Err`: file rovinato (anche
/// vuoto, come dopo un blackout a metà scrittura).
fn read_pending(p: &std::path::Path) -> Result<Option<String>, ()> {
    match std::fs::read_to_string(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
        Ok(t) => serde_json::from_str::<Value>(&t)
            .ok()
            .filter(|v| v["state"] == "pending")
            .and_then(|v| v["oldMac"].as_str().and_then(norm_mac))
            .map(Some)
            .ok_or(()),
    }
}

/// Il giro che rimette il giroscopio di prima finché serve (con pause crescenti).
pub fn spawn() {
    tokio::spawn(async {
        loop {
            tokio::time::sleep(t::POLL).await;
            let due = {
                let s = st();
                s.restore.is_some()
                    && !s.corrupt
                    && s.version.as_deref().is_some_and(version_ok)
                    && s.next_try.is_some_and(|t| Instant::now() >= t)
            };
            if !due || !linked() || BUSY.swap(true, Ordering::SeqCst) {
                continue;
            }
            // ricontrollo con l'operazione presa
            let Some(old) = st().restore.clone() else {
                BUSY.store(false, Ordering::SeqCst);
                continue;
            };
            set_phase("restoring", "Rimetto il giroscopio di prima…");
            let r = put_back(&old).await;
            finish(
                r.is_ok(),
                r.err()
                    .unwrap_or_else(|| format!("Rimesso il giroscopio di prima ({old})")),
            );
        }
    });
}

/// La porta della Heltec è aperta (`Some`) o chiusa. Alla chiusura versione e stato non valgono
/// più (fino al prossimo READY / IMU?).
pub fn set_link(tx: Option<UnboundedSender<String>>) {
    let closed = tx.is_none();
    *CMD.lock().unwrap_or_else(|e| e.into_inner()) = tx;
    if closed {
        let mut s = st();
        s.version = None;
        s.status = None;
    }
}

fn linked() -> bool {
    CMD.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub(crate) fn send(cmd: &str) -> bool {
    CMD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|t| t.send(format!("{cmd}\n")).is_ok())
}

/// Versione del firmware della Heltec collegata (dal READY).
pub(crate) fn modem_version() -> Option<String> {
    st().version.clone()
}

fn version_ok(v: &str) -> bool {
    version_at_least(v, MIN_VERSION)
}

pub(crate) fn version_at_least(v: &str, min: (u32, u32, u32)) -> bool {
    let mut p = v.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
    let t = (
        p.next().unwrap_or(0),
        p.next().unwrap_or(0),
        p.next().unwrap_or(0),
    );
    t >= min
}

/// `READY <versione> <id> ...` della Heltec (avvio o riavvio della scheda).
pub fn on_ready(text: &str) {
    let mut s = st();
    s.version = text.split_whitespace().nth(1).map(str::to_string);
    s.ready_seq += 1;
    if s.restore.is_some() {
        // si riprova subito (appena la scheda ha finito di avviarsi)
        s.tries = 0;
        s.next_try = Some(Instant::now() + t::READY_SETTLE);
    }
}

/// Durante un cambio le frasi del giroscopio non vanno sugli schermi (potrebbe essere quello
/// di un'altra barca).
/// Anche con un ripristino in sospeso o il file rovinato: la Heltec potrebbe essersi agganciata
/// da sola a un giroscopio estraneo.
pub fn hold() -> bool {
    if BUSY.load(Ordering::SeqCst) {
        return true;
    }
    let s = st();
    s.restore.is_some() || s.corrupt
}

/// Una frase del giroscopio valida (checksum e campi buoni) è arrivata.
pub fn on_valid(nmea: &str) {
    let Some(rest) = nmea.trim().strip_prefix("$PNVIMU,") else {
        return;
    };
    let Some(cnt) = rest
        .split([',', '*'])
        .next()
        .and_then(|c| c.parse::<u64>().ok())
    else {
        return;
    };
    let now = Instant::now();
    let mut s = st();
    let p = &mut s.pnv;
    if p.last_cnt == Some(cnt) {
        return; // stessa frase ripetuta: non conta
    }
    if p.n == 0 {
        p.first_at = Some(now);
    }
    p.n += 1;
    p.last_cnt = Some(cnt);
    p.last_at = Some(now);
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
        if s.restore.is_some() {
            // ripristino ancora da fare: il giro di fondo riprova con pause crescenti
            let wait = (t::RETRY_BASE * 2u32.saturating_pow(s.tries.min(6))).min(t::RETRY_MAX);
            s.tries += 1;
            s.next_try = Some(Instant::now() + wait);
        } else {
            s.tries = 0;
            s.next_try = None;
        }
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
        tokio::time::sleep(t::POLL).await;
    }
}

/// `IMU?` e la risposta.
async fn query() -> Option<Status> {
    let seq = st().status_seq;
    if !send("IMU?") {
        return None;
    }
    wait(t::REPLY, |s| {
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
    let r = wait(t::REPLY, |s| {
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

// ---------- file (sincronizzati, fuori dai thread del server) ----------

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
}

/// Prima del cambio: montaggio "da verificare" e MAC di prima su disco, sincronizzati.
async fn save_pending(old: Option<&str>) -> Result<(), String> {
    crate::imu::mark_unverified_sync()
        .await
        .map_err(|e| format!("non riesco a salvare il montaggio: {e}"))?;
    let Some(p) = pending_path() else {
        return Err("manca la cartella dati".into());
    };
    let Some(old) = old else {
        return Ok(()); // niente da rimettere
    };
    let body = json!({ "state": "pending", "oldMac": old }).to_string();
    blocking(move || crate::onboard::write_atomic(&p, &body))
        .await
        .map_err(|e| format!("non riesco a salvare il MAC di prima: {e}"))?;
    st().restore = Some(old.to_string());
    Ok(())
}

/// Cambio finito (o rimesso il vecchio): niente più in sospeso, anche dopo un blackout.
async fn clear_pending() -> Result<(), String> {
    let Some(p) = pending_path() else {
        return Ok(());
    };
    blocking(move || crate::onboard::remove(&p))
        .await
        .map_err(|e| format!("non riesco a cancellare il file dell'associazione: {e}"))?;
    let mut s = st();
    s.restore = None;
    s.corrupt = false;
    Ok(())
}

async fn save_undo(old: Option<&str>) {
    st().undo = old.map(str::to_string);
    if let Some(p) = prev_path() {
        let body = json!({ "undoMac": old }).to_string();
        if let Err(e) = blocking(move || crate::onboard::write_atomic(&p, &body)).await {
            tracing::warn!(
                "giroscopio: non riesco a salvare il MAC di prima per 'torna indietro': {e}"
            );
        }
    }
}

/// Rimette il giroscopio di prima; se non riesce resta da rimettere (si riprova da soli).
async fn put_back(old: &str) -> Result<(), String> {
    let r = match set_mac(old).await {
        Ok(()) => clear_pending().await,
        Err(e) => Err(e),
    };
    r.map_err(|e| {
        st().restore = Some(old.to_string());
        format!(
            "NON sono riuscito a rimettere il giroscopio di prima ({old}): {e}. Riprovo da solo; puoi anche premere Riprova"
        )
    })
}

/// Il nuovo giroscopio trasmette davvero: frasi `$PNVIMU` diverse per almeno `DATA_SPAN`,
/// l'ultima recente. Falso se scade il tempo o si annulla.
async fn data_ok() -> bool {
    st().pnv = Pnv::default();
    let end = Instant::now() + t::DATA;
    while Instant::now() < end {
        if CANCEL.load(Ordering::SeqCst) {
            return false;
        }
        let p = st().pnv;
        if let (Some(a), Some(b)) = (p.first_at, p.last_at)
            && p.n >= DATA_PACKETS
            && b.duration_since(a) >= t::DATA_SPAN
            && b.elapsed() <= t::DATA_FRESH
        {
            return true;
        }
        tokio::time::sleep(t::POLL).await;
    }
    false
}

/// Prima del cambio: Heltec pronta e aggiornata, cartella dati presente.
fn precheck() -> Result<(), &'static str> {
    if dir().is_none() {
        return Err("Manca la cartella dati del core: non posso salvare il giroscopio di prima");
    }
    if !linked() {
        return Err("La Heltec non è collegata");
    }
    match st().version.as_deref() {
        Some(v) if version_ok(v) => Ok(()),
        Some(_) => Err("Il firmware della Heltec è troppo vecchio (serve 0.3.1 o più)"),
        None => Err("La Heltec non si è ancora presentata (READY): riprova fra poco"),
    }
}

async fn back_to(old: &str, why: &str) {
    set_phase("restoring", "Rimetto il giroscopio di prima…");
    let r = put_back(old).await;
    finish(
        false,
        r.err()
            .unwrap_or_else(|| format!("{why}: rimesso il giroscopio di prima ({old})")),
    );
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
    if let Err(e) = save_pending(Some(&old)).await {
        return finish(false, format!("{e}: niente cambiato"));
    }
    if CANCEL.load(Ordering::SeqCst) {
        return back_to(&old, "Annullato").await;
    }
    let (pseq, rseq) = {
        let s = st();
        (s.paired_seq, s.ready_seq)
    };
    if !send("IMU PAIR") {
        return back_to(&old, "Heltec non collegata").await;
    }
    set_phase(
        "waiting",
        "In attesa del nuovo giroscopio: deve essere acceso solo quello nuovo",
    );
    let got = wait(t::PAIR, |s| {
        if CANCEL.load(Ordering::SeqCst) {
            Some(Err("Annullato"))
        } else if s.ready_seq != rseq {
            Some(Err("La Heltec si è riavviata"))
        } else if s.paired_seq > pseq {
            Some(s.paired.clone().ok_or("Risposta della Heltec non valida"))
        } else {
            None
        }
    })
    .await
    .unwrap_or(Err("Nessun giroscopio nuovo in 2 minuti"));
    let new = match got {
        Ok(m) => m,
        Err(why) => return back_to(&old, why).await,
    };
    if new == old {
        let r = clear_pending().await;
        return finish(
            false,
            r.err().unwrap_or_else(|| {
                format!(
                    "È tornato lo stesso giroscopio di prima ({old}): era ancora acceso? Spegnilo e riprova"
                )
            }),
        );
    }
    confirm_new(Some(old), new).await;
}

/// Il nuovo MAC è agganciato: conferma con IMU? e dati veri, altrimenti si torna indietro.
async fn confirm_new(old: Option<String>, new: String) {
    set_phase("checking", format!("Controllo il giroscopio {new}…"));
    let confirmed = matches!(query().await, Some(s) if s.mac.as_deref() == Some(&new));
    let data = confirmed && data_ok().await;
    // "Annulla" vale fino all'ultimo momento
    let cancelled = CANCEL.load(Ordering::SeqCst);
    if confirmed && data && !cancelled {
        if let Err(e) = clear_pending().await {
            // Nessun ripristino adesso (il nuovo è buono); al riavvio il vecchio file
            // rimetterebbe il giroscopio di prima: lo si dice.
            st().restore = None;
            return finish(
                false,
                format!(
                    "Associato {new}, ma {e}: al riavvio del core potrebbe tornare quello di prima"
                ),
            );
        }
        save_undo(old.as_deref()).await;
        return finish(
            true,
            format!("Associato il giroscopio {new}. Montaggio da verificare con la prova"),
        );
    }
    let why = if cancelled {
        "Annullato".to_string()
    } else if !confirmed {
        format!("{new}: la Heltec non conferma il nuovo MAC")
    } else {
        format!("{new}: non arrivano dati regolari dal nuovo giroscopio")
    };
    match old {
        Some(old) => back_to(&old, &why).await,
        None => {
            // Non c'era niente da rimettere: resta il nuovo.
            save_undo(None).await;
            finish(
                false,
                format!(
                    "{why}. Resta associato {new} (prima non ce n'era nessuno): controlla che sia acceso e vicino"
                ),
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
    // Con il file rovinato il MAC attuale della Heltec può essere un estraneo agganciato da solo:
    // non è "quello di prima" (niente ripristino verso di lui, l'avviso resta fino alla conferma).
    let corrupt = st().corrupt;
    let old = if corrupt { None } else { st0.mac };
    if !corrupt && old.as_deref() == Some(&new) {
        let _ = clear_pending().await; // anche un file rovinato è risolto
        return finish(
            true,
            format!(
                "Il giroscopio {new} è già quello associato (i suoi dati non sono stati controllati)"
            ),
        );
    }
    if let Err(e) = save_pending(old.as_deref()).await {
        return finish(false, format!("{e}: niente cambiato"));
    }
    if CANCEL.load(Ordering::SeqCst) {
        return match old {
            Some(o) => back_to(&o, "Annullato").await,
            None => finish(false, "Annullato: niente cambiato".into()),
        };
    }
    set_phase("setting", format!("Imposto il giroscopio {new}…"));
    if let Err(e) = set_mac(&new).await {
        return match old {
            Some(o) => back_to(&o, &e).await,
            None => {
                let now = query().await.and_then(|s| s.mac);
                finish(
                    false,
                    match now {
                        Some(m) => format!("{e}. Esito incerto: ora la Heltec ha {m}"),
                        None => format!(
                            "{e}. Esito sconosciuto: la Heltec non dice quale giroscopio ha"
                        ),
                    },
                )
            }
        };
    }
    confirm_new(old, new).await;
}

async fn get_state() -> Json<Value> {
    Json(state_json())
}

fn state_json() -> Value {
    let link = linked();
    let s = st();
    json!({
        "boot": boot_ms(),
        "connected": link,
        "version": s.version,
        "supported": s.version.as_deref().is_some_and(version_ok),
        "status": s.status.as_ref().map(|st| json!({
            "on": st.on, "mac": st.mac, "sentences": st.sentences, "dropped": st.dropped,
            "bad": st.bad, "foreign": st.foreign, "ageMs": now_ms().saturating_sub(st.at_ms),
        })),
        "busy": BUSY.load(Ordering::SeqCst),
        "op": s.op,
        "phase": s.phase,
        "message": s.message,
        "ok": s.ok,
        "atMs": s.at_ms,
        "undo": s.undo,
        "restorePending": s.restore,
        "corrupt": s.corrupt,
    })
}

fn bad(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// `{action: "status"|"pair"|"mac"|"undo"|"cancel", mac}`
async fn command(headers: axum::http::HeaderMap, Json(b): Json<Value>) -> Response {
    let action = b["action"].as_str().unwrap_or("");
    if action != "status" && !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    if action == "status" {
        if linked() && !BUSY.load(Ordering::SeqCst) {
            let _ = send("IMU?");
        }
        return Json(json!({ "ok": true, "state": state_json() })).into_response();
    }
    if action == "cancel" {
        if BUSY.load(Ordering::SeqCst) {
            CANCEL.store(true, Ordering::SeqCst);
            return Json(json!({ "ok": true, "cancelRequested": true, "state": state_json() }))
                .into_response();
        }
        let mut s = st();
        if s.restore.is_some() {
            // "Riprova": il giro di fondo ci prova subito
            s.tries = 0;
            s.next_try = Some(Instant::now());
            drop(s);
            return Json(json!({ "ok": true, "retry": true, "state": state_json() }))
                .into_response();
        }
        return bad(StatusCode::CONFLICT, "Nessuna associazione in corso");
    }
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
        "undo" => {
            let u = st().undo.clone();
            match u {
                Some(m) => Some(m),
                None => return bad(StatusCode::CONFLICT, "Non c'è un giroscopio precedente"),
            }
        }
        _ => return bad(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    if BUSY.swap(true, Ordering::SeqCst) {
        return bad(StatusCode::CONFLICT, "C'è già un'associazione in corso");
    }
    let refuse = |msg: &str| {
        BUSY.store(false, Ordering::SeqCst);
        bad(StatusCode::CONFLICT, msg)
    };
    if let Err(e) = precheck() {
        return refuse(e);
    }
    {
        let s = st();
        if s.restore.is_some() {
            drop(s);
            return refuse(
                "Prima va rimesso il giroscopio di prima (associazione interrotta): premi Riprova",
            );
        }
        if s.corrupt && mac.is_none() {
            drop(s);
            return refuse("Il file dell'associazione è rovinato: associa a mano il MAC giusto");
        }
    }
    CANCEL.store(false, Ordering::SeqCst);
    st().op += 1;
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
        /// non risponde a niente (scheda appena riavviata o bloccata)
        deaf: bool,
        /// giroscopi accesi che trasmettono
        on: Vec<String>,
        cnt: u64,
    }

    type FakeRef = std::sync::Arc<Mutex<Fake>>;

    fn fake(mac: Option<&str>) -> FakeRef {
        let f = std::sync::Arc::new(Mutex::new(Fake {
            mac: mac.map(str::to_string),
            deaf: false,
            on: Vec::new(),
            cnt: 0,
        }));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        set_link(Some(tx));
        let ff = f.clone();
        tokio::spawn(async move {
            while let Some(c) = rx.recv().await {
                let c = c.trim().to_string();
                let reply = {
                    let mut f = ff.lock().unwrap();
                    if f.deaf {
                        None
                    } else if c == "IMU?" {
                        Some(format!(
                            "# imu on {} 10 0 0 0",
                            f.mac.clone().unwrap_or("none".into())
                        ))
                    } else if c == "IMU PAIR" {
                        f.mac = None;
                        Some("# imu waiting for a gyro".into())
                    } else if let Some(m) = c.strip_prefix("IMU MAC ") {
                        f.mac = Some(m.to_string());
                        Some(format!("# imu paired with gyro {m}"))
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
        // I giroscopi accesi trasmettono di continuo.
        let fg = f.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let on = fg.lock().unwrap().on.clone();
                for g in on {
                    gyro_sends(&fg, &g);
                }
            }
        });
        f
    }

    fn power(f: &FakeRef, on: &[&str]) {
        f.lock().unwrap().on = on.iter().map(|s| s.to_string()).collect();
    }

    /// Un giroscopio trasmette: la Heltec lo aggancia se è libera, poi passa le sue frasi.
    fn gyro_sends(f: &FakeRef, mac: &str) {
        let mut g = f.lock().unwrap();
        if g.deaf {
            return;
        }
        if g.mac.is_none() {
            g.mac = Some(mac.to_string());
            on_line(&format!("# imu paired with gyro {mac}"));
        }
        if g.mac.as_deref() == Some(mac) {
            g.cnt += 1;
            on_valid(&format!("$PNVIMU,{},3*00", g.cnt));
        }
    }

    async fn cmd(b: Value) -> StatusCode {
        command(Default::default(), Json(b)).await.status()
    }

    async fn done() -> (bool, String) {
        tokio::time::sleep(Duration::from_millis(30)).await;
        for _ in 0..400 {
            if !BUSY.load(Ordering::SeqCst) {
                let s = st();
                return (s.ok.unwrap_or(false), s.message.clone().unwrap_or_default());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("associazione mai finita");
    }

    async fn phase(p: &str) {
        for _ in 0..300 {
            if st().phase == p {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("fase {p} mai raggiunta");
    }

    fn mac_of(f: &FakeRef) -> Option<String> {
        f.lock().unwrap().mac.clone()
    }

    const OLD: &str = "b8:f0:09:cd:01:30";
    const NEW: &str = "24:6f:28:aa:bb:cc";

    /// Tutti i casi in un test solo: lo stato è globale.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn pairing_never_loses_the_old_gyro() {
        let dir = std::env::temp_dir().join(format!("nc-imupair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::imu::init(Some(&dir));
        init(Some(&dir));
        spawn();
        let pending = dir.join("imu-pair.json");
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");

        // 1. riuscita: il vecchio è spento, il nuovo trasmette; il MAC vecchio era su disco
        let f = fake(Some(OLD));
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        assert_eq!(read_pending(&pending), Ok(Some(OLD.to_string())));
        assert!(hold());
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        power(&f, &[NEW]);
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(NEW));
        assert_eq!(st().undo.as_deref(), Some(OLD));
        assert_eq!(read_pending(&pending), Ok(None));
        assert!(!crate::imu::get().verified);
        assert!(!hold());

        // 2. torna indietro con "undo"
        power(&f, &[OLD]);
        assert_eq!(cmd(json!({ "action": "undo" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

        // 3. il vecchio era ancora acceso: "è lo stesso"
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("stesso"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));
        assert_eq!(read_pending(&pending), Ok(None));

        // 4. nessun giroscopio nuovo entro il tempo: torna il vecchio
        power(&f, &[]);
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("rimesso"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

        // 5. annullato durante l'attesa
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        assert_eq!(cmd(json!({ "action": "cancel" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.starts_with("Annullato"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));
        assert_eq!(
            cmd(json!({ "action": "cancel" })).await,
            StatusCode::CONFLICT
        );

        // 6. la Heltec si riavvia durante l'attesa
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("riavviata"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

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
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

        // 8. "Annulla" subito dopo il MAC a mano, con il nuovo che trasmette: torna il vecchio
        power(&f, &[NEW]);
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": NEW })).await,
            StatusCode::OK
        );
        phase("checking").await;
        assert_eq!(cmd(json!({ "action": "cancel" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("Annullato"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

        // 9. solo due pacchetti dal nuovo, poi niente: non è "associato"
        power(&f, &[]);
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": NEW })).await,
            StatusCode::OK
        );
        phase("checking").await;
        gyro_sends(&f, NEW);
        gyro_sends(&f, NEW);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("non arrivano dati"), "{msg}");
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));

        // 10. la Heltec si riavvia e resta muta: il core riprova da solo (senza nuovo READY)
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        phase("waiting").await;
        f.lock().unwrap().deaf = true;
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("NON sono riuscito"), "{msg}");
        assert_eq!(st().restore.as_deref(), Some(OLD));
        assert_eq!(read_pending(&pending), Ok(Some(OLD.to_string())));
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        power(&f, &[NEW]); // un altro giroscopio acceso, ma la Heltec è muta
        tokio::time::sleep(Duration::from_millis(300)).await;
        power(&f, &[]);
        f.lock().unwrap().deaf = false;
        for _ in 0..100 {
            if st().restore.is_none() && !BUSY.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(st().restore.is_none(), "{:?}", st().message);
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));
        assert_eq!(read_pending(&pending), Ok(None));

        // 10b. file rovinato: la Heltec si è agganciata da sola a un estraneo
        const FOREIGN: &str = "aa:aa:aa:aa:aa:01";
        st().corrupt = true;
        f.lock().unwrap().mac = Some(FOREIGN.into());
        power(&f, &[FOREIGN]);
        assert!(hold());
        assert_eq!(
            crate::imu::set_mount(Default::default(), Json(json!({ "verified": true })))
                .await
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        // il MAC giusto a mano, ma la Heltec non risponde: l'estraneo non diventa "quello di prima"
        f.lock().unwrap().deaf = true;
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": OLD })).await,
            StatusCode::OK
        );
        let (ok, msg) = done().await;
        assert!(!ok, "{msg}");
        assert!(st().corrupt && st().restore.is_none());
        assert!(hold());
        // riprova con la Heltec che risponde e il giroscopio giusto acceso
        f.lock().unwrap().deaf = false;
        power(&f, &[OLD]);
        assert_eq!(
            cmd(json!({ "action": "mac", "mac": OLD })).await,
            StatusCode::OK
        );
        let (ok, msg) = done().await;
        assert!(ok, "{msg}");
        assert!(!st().corrupt && !hold());
        assert_eq!(mac_of(&f).as_deref(), Some(OLD));
        power(&f, &[]);

        // 11. nessun giroscopio associato: l'automatico è rifiutato (resterebbe aperto)
        f.lock().unwrap().mac = None;
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::OK);
        let (ok, msg) = done().await;
        assert!(!ok && msg.contains("a mano"), "{msg}");

        // 12. firmware vecchio, Heltec scollegata
        on_ready("READY 0.3.0 0000ABCD 869.525 7 14");
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        on_ready("READY 0.3.2 0000ABCD 869.525 7 14");
        set_link(None);
        assert_eq!(cmd(json!({ "action": "pair" })).await, StatusCode::CONFLICT);
        assert!(st().version.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_pending_file_is_an_error() {
        let dir = std::env::temp_dir().join(format!("nc-imupair-f-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("imu-pair.json");
        assert_eq!(read_pending(&p), Ok(None));
        std::fs::write(&p, "").unwrap(); // blackout a metà
        assert_eq!(read_pending(&p), Err(()));
        std::fs::write(&p, "{\"state\":\"pending\",\"oldMac\":\"x\"}").unwrap();
        assert_eq!(read_pending(&p), Err(()));
        std::fs::write(
            &p,
            format!("{{\"state\":\"pending\",\"oldMac\":\"{OLD}\"}}"),
        )
        .unwrap();
        assert_eq!(read_pending(&p), Ok(Some(OLD.to_string())));
        let _ = std::fs::remove_dir_all(&dir);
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
