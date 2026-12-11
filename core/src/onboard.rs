//! Sicurezza a bordo: uomo a mare (MOB) e allarme d'ancora, gestiti dal core così l'allarme
//! resta attivo anche se lo schermo si ricarica e tutti gli schermi vedono la stessa cosa.
//!
//! - MOB: `POST /api/v1/mob` accende l'allarme **sempre**, anche senza GPS: lo stato sta in
//!   `<data_dir>/mob-log.jsonl`, separato dai waypoint, e si spegne solo con `POST /api/v1/mob/clear`
//!   che elenca le pressioni viste (una persona segnalata nel frattempo non si chiude). Lo stato
//!   è un registro a sola aggiunta (`mob-log.jsonl`, vedi sotto).
//!   Il primo punto non cambia più: altre pressioni si aggiungono come punti in più. Ogni punto
//!   con posizione diventa waypoint (una volta sola, da un processo a parte); il primo diventa
//!   anche destinazione quando il suo waypoint nasce, se la posizione era fresca e verificata.
//!   `alarm.mob` = `{name, t, lat, lon, fixAgeMs, rev, persons, others, ids, pending, unsaved,
//!   closing, linking, unknown, diskStalled, ...}` appena cambia e almeno ogni secondo.
//! - Ancora: `POST /api/v1/anchor` (`action` = `drop` | `raise` | `radius`, `radius` in metri) con
//!   stato in `<data_dir>/anchor.json`. Ogni secondo `anchor.*` (`anchor.gps` = `ok` | `lost`) e,
//!   se si è fuori dal cerchio o senza posizione da più di `GPS_LOST_MS`, `alarm.anchor`.
//!
//! Le età della posizione si misurano con un orologio monotono: se l'ora di sistema cambia
//! (NTP, GPS) gli allarmi non sbagliano.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use crate::waypoints::{LatLon, UserStore, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Senza posizione per più di così, l'allarme d'ancora suona.
pub const GPS_LOST_MS: u64 = 30_000;
const RADIUS_MIN: f64 = 10.0;
const RADIUS_MAX: f64 = 500.0;
const RADIUS_DEFAULT: f64 = 40.0;

/// Scrive un file per intero (temporaneo, sync, rinomina, sync della cartella): o il vecchio o il
/// nuovo, mai a metà. Un errore in qualunque passo si restituisce: chi chiama non deve dire
/// "salvato" se la rinomina potrebbe non essere su disco.
pub fn write_atomic(p: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, p)?;
    sync_dir(p)
}

fn sync_dir(p: &Path) -> std::io::Result<()> {
    match p.parent() {
        Some(d) => std::fs::File::open(d)?.sync_all(),
        None => Ok(()),
    }
}

/// Toglie un file (se c'è) e sincronizza la cartella, così non ricompare dopo un blackout.
pub fn remove(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(()) => sync_dir(p),
    }
}

/// Legge un file di stato. `Ok(None)` = non c'è. `Err(copiato)` = c'è ma non si legge (errore di
/// lettura, testo non UTF-8, JSON non valido): se ne fa prima una copia `.illeggibile-<ms>`; se
/// la copia non riesce, chi chiama non deve più toccare l'originale (niente salvataggi: lo stato
/// resta in memoria, con l'allarme "non salvato").
fn read_state<T>(p: &Path, parse: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, bool> {
    let parsed = match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => None,
        Ok(b) => String::from_utf8(b)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| parse(&v)),
    };
    if let Some(x) = parsed {
        return Ok(Some(x));
    }
    let bad = p.with_extension(format!("json.illeggibile-{}", now_ms()));
    let copied = std::fs::copy(p, &bad).is_ok();
    tracing::error!(
        "{}: illeggibile; {}",
        p.display(),
        if copied {
            format!("copia in {}", bad.display())
        } else {
            "copia non riuscita: il file non verrà toccato".into()
        }
    );
    Err(copied)
}

// ---------- Posizione con età monotona ----------

/// Una posizione vista sul bus: id (avvio del core + numero), posizione, istante di arrivo
/// (orologio monotono, non l'ora di sistema).
#[derive(Clone)]
struct Fix {
    id: String,
    pos: LatLon,
    seen: Instant,
    /// posizione inventata (simulatore o simulazione di rotta): resta segnata per sempre
    sim: bool,
    /// posizione della navigazione stimata (GPS perso)
    est: bool,
}

/// Posizioni viste sul bus negli ultimi minuti: servono a sapere dov'era la barca al momento di
/// una pressione e quanto era vecchia la posizione che lo schermo mostrava. Ogni posizione ha un
/// id (`nav.fix` = `{id, lat, lon}`) che lo schermo rimanda quando si preme MOB.
pub struct PosTracker {
    boot: String,
    hist: Mutex<(std::collections::VecDeque<Fix>, u64, u64)>, // posizioni, ts del bus, contatore
}

impl Default for PosTracker {
    fn default() -> Self {
        // Diverso a ogni avvio: un id di prima del riavvio non si confonde con uno nuovo.
        let boot = format!("{:x}{:x}", now_ms(), std::process::id());
        Self {
            boot,
            hist: Default::default(),
        }
    }
}

const HISTORY: Duration = Duration::from_secs(15 * 60);
/// Tolleranza per riconoscere la stessa posizione senza id (conversioni dei numeri): ~1 cm.
const SAME_POS_DEG: f64 = 1e-7;

fn same_pos(a: LatLon, b: LatLon) -> bool {
    (a.lat - b.lat).abs() <= SAME_POS_DEG && (a.lon - b.lon).abs() <= SAME_POS_DEG
}

impl PosTracker {
    /// Da chiamare spesso: nota quando il valore sul bus cambia. Restituisce la nuova posizione
    /// con il suo id (da pubblicare come `nav.fix`).
    pub fn poll(&self, bus: &Bus) -> Option<Value> {
        let e = bus.get("nav.position")?;
        let (Some(lat), Some(lon)) = (e.value["lat"].as_f64(), e.value["lon"].as_f64()) else {
            return None;
        };
        let mut g = lk(&self.hist);
        let (h, last_ts, n) = &mut *g;
        if !h.is_empty() && *last_ts == e.ts {
            return None;
        }
        // Al primo giro l'età vera non si sa: si stima dall'ora del bus, poi si va col monotono.
        let age = if h.is_empty() {
            Duration::from_millis(now_ms().saturating_sub(e.ts))
        } else {
            Duration::ZERO
        };
        *n += 1;
        *last_ts = e.ts;
        let sim = crate::routesim::is_sim_source(&e.src) || e.value["sim"] == true;
        let est = &*e.src == crate::stima::SOURCE_NAME;
        let fix = Fix {
            id: format!("{}-{}", self.boot, n),
            pos: LatLon { lat, lon },
            seen: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
            sim,
            est,
        };
        let mut v = if sim {
            json!({ "id": fix.id, "lat": lat, "lon": lon, "sim": true })
        } else {
            json!({ "id": fix.id, "lat": lat, "lon": lon })
        };
        if est {
            v["est"] = json!(true);
        }
        h.push_back(fix);
        while h.front().is_some_and(|f| f.seen.elapsed() > HISTORY) {
            h.pop_front();
        }
        Some(v)
    }

    /// La posizione di `ago_ms` fa può essere inventata: quella di allora era simulata, o una
    /// posizione simulata è arrivata nei `ago_ms` + 10 s prima di adesso.
    pub fn sim_at(&self, ago_ms: u64) -> bool {
        let g = lk(&self.hist);
        let ago = Duration::from_millis(ago_ms);
        let recent = ago + Duration::from_secs(10);
        g.0.iter()
            .rev()
            .any(|f| f.sim && f.seen.elapsed() <= recent)
            || g.0
                .iter()
                .rev()
                .find(|f| f.seen.elapsed() >= ago)
                .is_some_and(|f| f.sim)
    }

    /// Ultima posizione vera (non stimata) e la sua età in ms: l'ancora non si controlla con
    /// una stima.
    pub fn real(&self) -> Option<(LatLon, u64)> {
        let g = lk(&self.hist);
        g.0.iter()
            .rev()
            .find(|f| !f.est)
            .map(|f| (f.pos, f.seen.elapsed().as_millis() as u64))
    }

    /// Dov'era la barca `ago_ms` fa: l'ultima posizione arrivata **non dopo** quel momento, con la
    /// sua età in quel momento. Mai una posizione successiva.
    pub fn at(&self, ago_ms: u64) -> Option<(LatLon, u64)> {
        let g = lk(&self.hist);
        let ago = Duration::from_millis(ago_ms);
        g.0.iter()
            .rev()
            .find(|f| f.seen.elapsed() >= ago)
            .map(|f| (f.pos, (f.seen.elapsed() - ago).as_millis() as u64))
    }

    /// La posizione che lo schermo mostrava, ritrovata nella cronologia: per id (`fix_id`) o, se
    /// manca, per coordinate (tolleranza ~1 cm), solo fra quelle arrivate **non dopo** la
    /// pressione (`ago_ms` fa). Restituisce la posizione del core e la sua età alla pressione.
    pub fn find(&self, fix_id: Option<&str>, p: LatLon, ago_ms: u64) -> Option<(LatLon, u64)> {
        let g = lk(&self.hist);
        let ago = Duration::from_millis(ago_ms);
        g.0.iter()
            .rev()
            .filter(|f| f.seen.elapsed() >= ago)
            .find(|f| match fix_id {
                Some(id) => f.id == id,
                None => same_pos(f.pos, p),
            })
            .map(|f| (f.pos, (f.seen.elapsed() - ago).as_millis() as u64))
    }
}

// ---------- Uomo a mare: registro a sola aggiunta ----------
//
// Tutto lo stato MOB sta in `<data_dir>/mob-log.jsonl`, un evento per riga, solo aggiunte. Ogni
// riga è `<crc32 esadecimale> <json>`, e il json ha `v` (versione), `ep` (avvio del core) e `seq`
// (numero progressivo da 1 in ogni avvio): una riga rovinata, sconosciuta, con dati non validi o
// mancante in mezzo dà lo stato "sconosciuto" e non vale.
// - `press`: una pressione (id, nome, punto);
// - `link`: una pressione successiva è la stessa persona di un'altra (`same`) o un'altra persona
//   (`other`); si può correggere (vale l'ultima); nessuna pressione si cancella;
// - `close`: chiude **quegli** id (una o più persone intere);
// - `ack`: chi è a bordo ha visto le righe illeggibili indicate.
//
// L'allarme vive in memoria e si pubblica subito; la scrittura su disco la fa un processo a
// parte, in ordine, così un disco lento non ritarda mai l'allarme. Una pressione è "salvata" solo
// quando la sua riga è su disco (sync del file e della cartella). Chiusure e conferme valgono
// solo da quando sono su disco: fino ad allora l'allarme resta ("chiusura in corso").

#[derive(Clone, Debug, PartialEq)]
pub struct MobPoint {
    /// posizione principale
    pub pos: Option<LatLon>,
    /// sua età al momento della pressione (ms)
    pub fix_age_ms: Option<u64>,
    /// ora della pressione (ms, ora di sistema: solo da mostrare)
    pub t: u64,
    /// quanto dopo la pressione è partita la richiesta (ms), se lo schermo l'ha detto
    pub delay_ms: Option<u64>,
    /// ora, età o posizione non verificate: il punto non diventa destinazione da solo
    pub uncertain: bool,
    /// da dove viene la posizione principale: "schermo" o "core"
    pub src: Option<&'static str>,
    /// l'altra posizione nota alla pressione, se diversa, con età e provenienza
    pub alt: Option<LatLon>,
    pub alt_age_ms: Option<u64>,
    pub alt_src: Option<&'static str>,
    /// il core usava il simulatore: posizione inventata
    pub sim: bool,
}

fn ll(v: &Value, lat: &str, lon: &str) -> Option<LatLon> {
    Some(LatLon {
        lat: v[lat].as_f64()?,
        lon: v[lon].as_f64()?,
    })
}

fn src_of(v: &Value) -> Option<&'static str> {
    match v.as_str() {
        Some("core") => Some("core"),
        Some("schermo") => Some("schermo"),
        _ => None,
    }
}

fn point_json(p: &MobPoint) -> Value {
    json!({ "lat": p.pos.map(|p| p.lat), "lon": p.pos.map(|p| p.lon), "fixAgeMs": p.fix_age_ms,
            "t": p.t, "delayMs": p.delay_ms, "uncertain": p.uncertain, "src": p.src,
            "altLat": p.alt.map(|p| p.lat), "altLon": p.alt.map(|p| p.lon),
            "altAgeMs": p.alt_age_ms, "altSrc": p.alt_src, "sim": p.sim })
}

fn point_from(v: &Value) -> MobPoint {
    MobPoint {
        pos: ll(v, "lat", "lon"),
        fix_age_ms: v["fixAgeMs"].as_u64(),
        t: v["t"].as_u64().unwrap_or(0),
        delay_ms: v["delayMs"].as_u64(),
        uncertain: v["uncertain"].as_bool().unwrap_or(false),
        src: src_of(&v["src"]),
        alt: ll(v, "altLat", "altLon"),
        alt_age_ms: v["altAgeMs"].as_u64(),
        alt_src: src_of(&v["altSrc"]),
        sim: v["sim"].as_bool().unwrap_or(false),
    }
}

/// Un id di pressione accettato così com'è.
pub fn valid_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Id da usare per una richiesta: quello dello schermo se valido; se no uno ricavato **sempre
/// uguale** dallo stesso testo (così un nuovo tentativo non crea un doppione); senza id, nuovo.
pub fn press_id(raw: Option<&str>) -> String {
    match raw {
        Some(i) if valid_id(i) => i.to_string(),
        Some(i) if !i.is_empty() => {
            // FNV-1a 64 bit: stabile fra versioni (non dipende dalla libreria standard)
            let h = i.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
            });
            format!("h-{h:016x}")
        }
        _ => format!(
            "core-{}-{}",
            now_ms(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// CRC-32 (IEEE), per riconoscere una riga rovinata.
fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// Un evento del registro è valido solo con tutti i campi giusti.
fn valid_event(ev: &Value) -> bool {
    let id_ok = |v: &Value| v.as_str().is_some_and(valid_id);
    let ids_ok = |v: &Value| {
        v.as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(id_ok))
    };
    let coord = |lat: &Value, lon: &Value| match (lat, lon) {
        (Value::Null, Value::Null) => true,
        (a, b) => a
            .as_f64()
            .zip(b.as_f64())
            .is_some_and(|(a, b)| (-90.0..=90.0).contains(&a) && (-180.0..=180.0).contains(&b)),
    };
    match ev["ev"].as_str() {
        Some("press") => {
            id_ok(&ev["id"])
                && ev["name"].as_str().is_some_and(|n| n.chars().count() <= 40)
                && ev["t"].is_u64()
                && coord(&ev["lat"], &ev["lon"])
                && coord(&ev["altLat"], &ev["altLon"])
                && (ev["destOk"].is_null() || ev["destOk"].is_boolean())
        }
        Some("link") => {
            id_ok(&ev["id"]) && (id_ok(&ev["same"]) || ev["other"].as_bool() == Some(true))
        }
        Some("closereq") | Some("reopen") => ids_ok(&ev["ids"]),
        Some("close") => ids_ok(&ev["ids"]) && (ev["req"].is_null() || ev["req"].is_u64()),
        Some("ack") => ev["lines"]
            .as_array()
            .is_some_and(|a| a.iter().all(|n| n.is_u64())),
        _ => false,
    }
}

/// Waypoint di una pressione aperta.
#[derive(Clone, Debug, PartialEq)]
pub struct MobWp {
    pub id: String,
    pub name: String,
    pub pos: LatLon,
    pub t: u64,
    /// può diventare destinazione quando il suo waypoint nasce
    pub dest: bool,
}

/// Una pressione successiva alla prima di una persona: altra persona, stessa persona o da decidere.
#[derive(Clone, Debug, PartialEq)]
pub enum Person {
    Pending,
    Other,
    Same(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PressRec {
    pub id: String,
    pub name: String,
    pub point: MobPoint,
    /// alla pressione si poteva farne la destinazione (prima pressione, posizione fresca e certa)
    pub dest_ok: bool,
    /// quando è arrivata (solo per le pressioni di questo avvio)
    pub pressed_at: Option<Instant>,
}

/// Il MOB in corso, ricavato dal registro.
#[derive(Clone, Debug, PartialEq)]
pub struct Mob {
    /// pressioni non chiuse, nell'ordine, con la scelta della persona
    pub presses: Vec<(PressRec, Person)>,
    /// persone: id di ogni pressione del gruppo (la prima è quella della persona)
    pub groups: Vec<Vec<String>>,
    /// versione: cambia a ogni evento applicato (per non chiudere ciò che non si è visto)
    pub rev: u64,
}

impl Mob {
    pub fn first(&self) -> &PressRec {
        &self.presses[0].0
    }
    pub fn ids(&self) -> Vec<String> {
        self.presses.iter().map(|(p, _)| p.id.clone()).collect()
    }
    pub fn pending(&self) -> usize {
        self.presses
            .iter()
            .filter(|(_, k)| *k == Person::Pending)
            .count()
    }
    fn press(&self, id: &str) -> Option<&PressRec> {
        self.presses.iter().map(|(p, _)| p).find(|p| p.id == id)
    }
    pub fn to_json(&self) -> Value {
        let f = self.first();
        let mut v = point_json(&f.point);
        v["name"] = json!(f.name);
        v["id"] = json!(f.id);
        v["rev"] = json!(self.rev);
        v["presses"] = json!(self.presses.len());
        v["pending"] = json!(self.pending());
        v["persons"] = json!(
            self.groups
                .iter()
                .enumerate()
                .map(|(n, ids)| {
                    let p = self.press(&ids[0]).expect("gruppo con pressioni aperte");
                    let mut o = point_json(&p.point);
                    o["n"] = json!(n + 1);
                    o["id"] = json!(p.id);
                    o["name"] = json!(p.name);
                    o["ids"] = json!(ids);
                    o
                })
                .collect::<Vec<_>>()
        );
        v["others"] = json!(
            self.presses
                .iter()
                .skip(1)
                .map(|(p, k)| {
                    let mut o = point_json(&p.point);
                    o["id"] = json!(p.id);
                    match k {
                        Person::Pending => o["person"] = json!("pending"),
                        Person::Other => o["person"] = json!("other"),
                        Person::Same(of) => {
                            o["person"] = json!("same");
                            o["same"] = json!(of);
                        }
                    }
                    o
                })
                .collect::<Vec<_>>()
        );
        v["ids"] = json!(self.ids());
        v
    }
}

/// Esito di una pressione.
#[derive(Debug, PartialEq)]
pub enum Press {
    First,
    Another,
    /// stessa pressione già registrata (ripetuta dopo un errore di rete)
    Repeated,
    /// pressione di un MOB già chiuso: non lo si riapre
    AlreadyClosed,
}

/// Perché una chiusura non si fa.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// nessun MOB in corso
    Nothing,
    /// il MOB è cambiato da quando lo schermo l'ha visto
    Changed,
    /// ci sono pressioni da decidere (stessa o altra persona?)
    Undecided,
    /// gli id non sono persone intere del MOB in corso
    NotPersons,
    /// una chiusura che tocca queste pressioni è già in scrittura (o già chiesta)
    Closing,
}

/// Un evento in attesa di essere scritto. Il numero di riga (`seq`) si assegna al primo tentativo
/// di scrittura e da lì non cambia più: un evento mai tentato si può ancora togliere dalla coda
/// (nessuna riga mancante), uno tentato no (potrebbe essere già nel file).
#[derive(Debug)]
struct Queued {
    qid: u64,
    ev: Value,
    seq: Option<u64>,
}

/// Una chiusura chiesta in questo avvio. Si chiude in due passi: prima la richiesta (`closereq`),
/// poi, solo quando la richiesta è su disco e nessuna scelta l'ha annullata, la conferma
/// (`close`). Vale solo la conferma scritta: una richiesta senza conferma non chiude niente,
/// nemmeno dopo un blackout.
#[derive(Clone, Debug, PartialEq)]
enum ReqState {
    /// richiesta in scrittura
    Writing,
    /// conferma in coda (qid)
    Committing(u64),
    /// annullata da una scelta fatta prima che la conferma fosse in scrittura
    Cancelled,
    /// conferma su disco (o in memoria senza cartella dati)
    Done,
    /// conferma già tentata (qid) quando è arrivata una correzione: quando è su disco non vale
    /// in memoria e si scrive subito una riapertura
    Objected(u64),
    /// riapertura in coda (qid)
    Reopening(u64),
}

#[derive(Clone, Debug)]
struct CloseReq {
    qid: u64,
    ids: Vec<String>,
    state: ReqState,
    /// riapertura già in coda (correzione arrivata con la conferma già tentata)
    reopen: Option<u64>,
}

/// Esito di una chiusura chiesta.
#[derive(Debug, PartialEq)]
pub enum CloseStatus {
    Done,
    Cancelled,
    Waiting,
}

/// Esito di una scelta accettata.
#[derive(Debug, PartialEq)]
pub enum Linked {
    Done,
    /// la scelta ha fermato una chiusura già in scrittura: la si riapre appena è su disco
    Reopening,
}

/// Esito di una richiesta di chiusura accettata.
#[derive(Debug, PartialEq)]
pub enum Closing {
    /// da aspettare (`close_status` con questo id)
    Queued(u64),
    /// senza cartella dati: chiusa solo in memoria
    MemoryOnly,
    /// già chiuse (ripetizione di una chiusura riuscita, anche dopo un riavvio)
    AlreadyClosed,
}

/// Quante risposte a operazioni (`op`) si ricordano.
const OPS_KEPT: usize = 2000;

#[derive(Default)]
struct LogState {
    presses: Vec<PressRec>,
    /// scelta della persona per pressione (l'ultima scritta), con il suo numero d'ordine
    links: HashMap<String, (Person, u64)>,
    link_order: u64,
    /// le scelte "stessa persona" fatte prima di questo numero non valgono più (dopo c'è una riga
    /// rovinata o mancante che poteva correggerle): tornano da decidere
    distrust_before: u64,
    /// id chiusi (conferme scritte)
    closed: HashSet<String>,
    /// conferme di chiusura lette o scritte, in ordine: (avvio, id)
    close_log: Vec<(String, Vec<String>)>,
    /// id riaperti per prudenza (chiusi, ma con una riga rovinata o mancante dopo nello stesso avvio)
    prudent: HashSet<String>,
    /// chiusure chieste in questo avvio
    reqs: Vec<CloseReq>,
    /// righe che non valgono (numero di riga da 1; 0 = il file era illeggibile), da confermare
    damaged: Vec<u64>,
    /// il file non si legge per niente: lo stato di prima è sconosciuto (si riprova sempre)
    read_error: bool,
    /// l'avviso "file illeggibile" è stato visto e confermato (si continua a rileggere)
    read_error_acked: bool,
    rev: u64,
    next_seq: u64,
    next_qid: u64,
    /// eventi non ancora su disco, nell'ordine
    queue: VecDeque<Queued>,
    /// ultimo qid scritto su disco
    written: u64,
    /// ultimo errore di scrittura
    write_error: Option<String>,
    /// i dati letti all'avvio sono sicuramente su disco (file e cartella sincronizzati)
    durable: bool,
    /// ultimo giro del processo di scrittura (per accorgersi di un disco fermo)
    writer_beat: Option<Instant>,
    /// risposte già date a un'operazione: op → (richiesta, risposta)
    ops: HashMap<String, (String, Value)>,
    ops_order: VecDeque<String>,
}

impl LogState {
    /// Applica un evento scritto (o letto dal file).
    fn apply(&mut self, ev: &Value) {
        let ids = |v: &Value| -> Vec<String> {
            v["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        match ev["ev"].as_str() {
            Some("press") => {
                let Some(id) = ev["id"].as_str() else { return };
                // già in memoria (scritta ora): niente cambia, la versione resta
                if self.presses.iter().any(|p| p.id == id) {
                    return;
                }
                {
                    self.presses.push(PressRec {
                        id: id.into(),
                        name: ev["name"].as_str().unwrap_or("MOB").into(),
                        point: point_from(ev),
                        dest_ok: ev["destOk"].as_bool().unwrap_or(false),
                        pressed_at: None,
                    });
                }
            }
            Some("link") => {
                let Some(id) = ev["id"].as_str() else { return };
                let k = match ev["same"].as_str() {
                    Some(of) => Person::Same(of.into()),
                    None => Person::Other,
                };
                self.link_order += 1;
                self.links.insert(id.into(), (k, self.link_order));
                // Il core accetta scelte solo su pressioni aperte: una scelta scritta dopo la
                // chiusura della sua pressione vuol dire che quella chiusura era stata fermata
                // (la riapertura può mancare, per un arresto): la si riapre tutta.
                // Vale anche per una chiusura già riaperta per prudenza: ora è riaperta di
                // sicuro, e non più solo per prudenza.
                if (self.closed.contains(id) || self.prudent.contains(id))
                    && let Some((_, ids)) = self
                        .close_log
                        .iter()
                        .rev()
                        .find(|(_, c)| c.iter().any(|x| x == id))
                {
                    for i in ids.clone() {
                        self.closed.remove(&i);
                        self.prudent.remove(&i);
                    }
                }
            }
            // una richiesta da sola non chiude niente (e non cambia la versione)
            Some("closereq") => return,
            Some("close") => {
                let ids = ids(ev);
                self.close_log.push((
                    ev["ep"].as_str().unwrap_or_default().to_string(),
                    ids.clone(),
                ));
                // una chiusura nuova vale più della riapertura per prudenza di una vecchia
                for i in &ids {
                    self.prudent.remove(i);
                }
                self.closed.extend(ids);
            }
            Some("reopen") => {
                for i in ids(ev) {
                    self.closed.remove(&i);
                    self.prudent.remove(&i);
                }
            }
            Some("ack") => {
                let lines: Vec<u64> = ev["lines"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|n| n.as_u64()).collect())
                    .unwrap_or_default();
                self.damaged.retain(|n| !lines.contains(n));
            }
            _ => return,
        }
        self.rev += 1;
    }

    /// Una riga rovinata o mancante: le scelte "stessa persona" fatte fin qui tornano da decidere
    /// (poteva esserci una correzione), anche dopo la conferma dell'avviso. Le chiusure no: una
    /// conferma si scrive solo se nessuna scelta l'ha preceduta, quindi nessuna riga successiva
    /// poteva annullarla.
    fn distrust(&mut self, ep: Option<&str>) {
        self.distrust_before = self.link_order + 1;
        // La riga che manca poteva essere la riapertura di una chiusura di quell'avvio (si scrive
        // solo nello stesso avvio): le chiusure di quell'avvio tornano aperte, per prudenza.
        if let Some(ep) = ep {
            for (e, ids) in &self.close_log {
                if e == ep {
                    for i in ids {
                        if self.closed.remove(i) {
                            self.prudent.insert(i.clone());
                        }
                    }
                }
            }
        }
    }

    /// Scelta in attesa di essere scritta per una pressione (l'ultima).
    fn queued_link(&self, id: &str) -> Option<Person> {
        self.queue
            .iter()
            .rev()
            .find(|q| q.ev["ev"] == "link" && q.ev["id"] == id)
            .map(|q| match q.ev["same"].as_str() {
                Some(s) => Person::Same(s.into()),
                None => Person::Other,
            })
    }

    fn mob(&self) -> Option<Mob> {
        let open: Vec<&PressRec> = self
            .presses
            .iter()
            .filter(|p| !self.closed.contains(&p.id))
            .collect();
        if open.is_empty() {
            return None;
        }
        let is_open = |id: &str| open.iter().any(|p| p.id == id);
        // La persona di una pressione: si segue "stessa di" fino a una pressione aperta che sia
        // la prima, o "altra persona", o da decidere (allora conta come persona possibile). Una
        // scelta non ancora scritta: da decidere (conta come persona in più) finché non lo è.
        let kind = |id: &str| -> Person {
            if id == open[0].id {
                return Person::Other;
            }
            if self.queued_link(id).is_some() {
                return Person::Pending;
            }
            match self.links.get(id) {
                Some((Person::Same(of), n))
                    if is_open(of) && of != id && *n >= self.distrust_before =>
                {
                    Person::Same(of.clone())
                }
                Some((Person::Other, _)) => Person::Other,
                _ => Person::Pending,
            }
        };
        let root = |id: &str| -> Option<String> {
            let mut cur = id.to_string();
            for _ in 0..64 {
                match kind(&cur) {
                    Person::Same(of) => cur = of,
                    Person::Other => return Some(cur),
                    Person::Pending => return None,
                }
            }
            None // giro chiuso: da decidere
        };
        let mut groups: Vec<Vec<String>> = vec![];
        let presses = open
            .iter()
            .map(|p| {
                let mut k = kind(&p.id);
                match root(&p.id) {
                    Some(r) => match groups.iter_mut().find(|g| g[0] == r) {
                        Some(g) => g.push(p.id.clone()),
                        None if r == p.id => groups.push(vec![r]),
                        // "stessa di" una pressione successiva: si aggiunge quando arriva
                        None => groups.push(vec![r, p.id.clone()]),
                    },
                    None => k = Person::Pending,
                }
                ((*p).clone(), k)
            })
            .collect();
        for g in &mut groups {
            let mut seen = HashSet::new();
            g.retain(|i| seen.insert(i.clone()));
        }
        Some(Mob {
            presses,
            groups,
            rev: self.rev,
        })
    }

    fn queued_press(&self, id: &str) -> Option<u64> {
        self.queue
            .iter()
            .find(|q| q.ev["ev"] == "press" && q.ev["id"] == id)
            .map(|q| q.qid)
    }

    /// Id con una chiusura chiesta e non ancora confermata su disco.
    fn closing(&self) -> Vec<String> {
        self.reqs_in(|s| matches!(s, ReqState::Writing | ReqState::Committing(_)))
    }

    /// Id di una chiusura già in scrittura che una correzione ha fermato: si riaprono quando la
    /// chiusura è su disco (finché la riapertura non è scritta, un riavvio li troverebbe chiusi).
    fn reopening(&self) -> Vec<String> {
        self.reqs_in(|s| matches!(s, ReqState::Objected(_) | ReqState::Reopening(_)))
    }

    fn reqs_in(&self, f: impl Fn(&ReqState) -> bool) -> Vec<String> {
        self.reqs
            .iter()
            .filter(|r| f(&r.state))
            .flat_map(|r| r.ids.iter().cloned())
            .collect()
    }

    /// Id delle pressioni con una scelta non ancora su disco (vale solo da scritta).
    fn linking(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .queue
            .iter()
            .filter(|q| q.ev["ev"] == "link")
            .filter_map(|q| q.ev["id"].as_str().map(String::from))
            .collect();
        v.dedup();
        v
    }

    fn op_get(&self, op: Option<&str>, req: &str) -> Option<Value> {
        let (r, v) = self.ops.get(op?)?;
        (r == req).then(|| v.clone())
    }

    fn op_put(&mut self, op: Option<&str>, req: &str, v: Value) {
        let Some(op) = op else { return };
        if self.ops.insert(op.into(), (req.into(), v)).is_none() {
            self.ops_order.push_back(op.into());
        }
        while self.ops_order.len() > OPS_KEPT {
            if let Some(o) = self.ops_order.pop_front() {
                self.ops.remove(&o);
            }
        }
    }
}

/// Legge il registro: eventi validi applicati in ordine; righe rovinate, non valide o mancanti
/// annotate (restano nel file, non valgono). `Err` se il file c'è ma non si legge per niente.
fn read_log(p: &Path) -> std::io::Result<LogState> {
    let mut st = LogState::default();
    let bytes = match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(st),
        r => r?,
    };
    // righe viste per avvio (ep) e numero: per riconoscere doppioni (nuovo tentativo dopo un
    // errore, stessa riga) e righe mancanti in mezzo
    let mut seen: HashMap<(String, u64), u32> = Default::default();
    let mut high: HashMap<String, u64> = Default::default();
    let mut last_ep: Option<String> = None;
    for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
        let n = n as u64 + 1;
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let parsed = (|| {
            let t = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
            let (crc, json) = t.split_once(' ')?;
            let crc = u32::from_str_radix(crc, 16).ok()?;
            if crc32(json.as_bytes()) != crc {
                return None;
            }
            let ev: Value = serde_json::from_str(json).ok()?;
            (ev["v"] == 1 && valid_event(&ev)).then_some(())?;
            Some((ev["ep"].as_str()?.to_string(), ev["seq"].as_u64()?, crc, ev))
        })();
        let Some((ep, seq, crc, ev)) = parsed else {
            st.damaged.push(n);
            st.distrust(last_ep.as_deref());
            continue;
        };
        last_ep = Some(ep.clone());
        match seen.get(&(ep.clone(), seq)) {
            Some(&c) if c == crc => continue,
            // stesso numero, contenuto diverso: non vale (il primo resta com'era)
            Some(_) => {
                st.damaged.push(n);
                st.distrust(Some(&ep));
                continue;
            }
            None => {}
        }
        let hi = high.get(&ep).copied().unwrap_or(0);
        if seq != hi + 1 {
            st.damaged.push(n);
            st.distrust(Some(&ep));
        }
        seen.insert((ep.clone(), seq), crc);
        high.insert(ep, hi.max(seq));
        st.apply(&ev);
    }
    Ok(st)
}

/// Aggiunge righe in fondo e le porta su disco. Una riga vuota prima di ognuna: una riga rimasta
/// a metà (blackout) non si attacca alla successiva.
fn append(p: &Path, lines: &str, dir_synced: &mut bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)?;
    f.write_all(lines.as_bytes())?;
    f.sync_all()?;
    // La cartella si sincronizza finché non riesce (il file nuovo deve esserci dopo un blackout).
    if !*dir_synced {
        sync_dir(p)?;
        *dir_synced = true;
    }
    Ok(())
}

/// All'avvio: ciò che si è letto potrebbe essere solo nella memoria del sistema (arresto prima
/// del sync). Si sincronizzano file e cartella prima di dire "salvato".
fn sync_existing(p: &Path) -> std::io::Result<()> {
    match std::fs::File::open(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(f) => {
            f.sync_all()?;
            sync_dir(p)
        }
    }
}

fn line(ev: &Value) -> String {
    let j = ev.to_string();
    format!("\n{:08x} {j}\n", crc32(j.as_bytes()))
}

/// Un blocco che resta usabile anche dopo un errore interno in chi lo teneva.
fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct MobStore {
    path: Option<PathBuf>,
    epoch: String,
    st: Mutex<LogState>,
    wake: std::sync::Condvar,
    /// prova: fa fallire (o fermare) le scritture
    #[cfg(test)]
    pub fail: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub stall: Mutex<()>,
    /// prova: scrive davvero, ma dice che non è riuscito (sync fallito dopo la scrittura)
    #[cfg(test)]
    pub fail_after: std::sync::atomic::AtomicBool,
}

impl MobStore {
    /// Legge il registro e fa partire il processo che scrive su disco.
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        Self::open(data_dir, true)
    }

    /// Prova: senza processo di scrittura (si scrive a mano con `step`).
    #[cfg(test)]
    fn paused(data_dir: &PathBuf) -> Arc<Self> {
        Self::open(Some(data_dir), false)
    }

    fn open(data_dir: Option<&PathBuf>, spawn: bool) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("mob-log.jsonl"));
        let mut st = match &path {
            None => LogState::default(),
            Some(p) => read_log(p).unwrap_or_else(|e| {
                tracing::error!("{}: non si legge ({e}): stato MOB sconosciuto", p.display());
                LogState {
                    read_error: true,
                    ..Default::default()
                }
            }),
        };
        st.durable = match &path {
            Some(p) if !st.read_error => sync_existing(p).is_ok(),
            _ => false,
        };
        if !st.damaged.is_empty() {
            tracing::error!("registro MOB: righe non valide {:?}", st.damaged);
        }
        if st.mob().is_some() {
            tracing::warn!("MOB ancora attivo dall'avvio precedente");
        }
        let s = Arc::new(Self {
            path,
            epoch: format!(
                "{:x}{:x}{:x}",
                now_ms(),
                std::process::id(),
                NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            st: Mutex::new(LogState {
                next_seq: 1,
                next_qid: 1,
                ..st
            }),
            wake: Default::default(),
            #[cfg(test)]
            fail: Default::default(),
            #[cfg(test)]
            stall: Default::default(),
            #[cfg(test)]
            fail_after: Default::default(),
        });
        if s.path.is_some() && spawn {
            let w = s.clone();
            std::thread::Builder::new()
                .name("mob-log".into())
                .spawn(move || {
                    // Se si ferma per un errore interno riparte: la coda resta in memoria.
                    loop {
                        let r =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.writer()));
                        tracing::error!(
                            "registro MOB: processo di scrittura fermo ({r:?}): riparte"
                        );
                        std::thread::sleep(Duration::from_secs(1));
                    }
                })
                .expect("processo di scrittura MOB");
        }
        s
    }

    /// Il processo che scrive. A ogni giro: (ogni 10 s) riprova a leggere un registro illeggibile
    /// e a sincronizzare quello letto all'avvio; poi prende la coda (dà il numero di riga a chi
    /// non l'ha), la scrive senza tenere il blocco, e toglie dalla coda solo ciò che ha scritto.
    /// Gli eventi valgono da scritti; una richiesta di chiusura scritta, se nessuno l'ha
    /// annullata, mette in coda la sua conferma. Se non riesce riprova ogni secondo.
    fn writer(&self) {
        let Some(p) = self.path.clone() else { return };
        let mut dir_synced = false;
        let mut last_try: Option<Instant> = None;
        loop {
            // Prima di prendere la coda, mai in mezzo a una scrittura.
            if last_try.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                last_try = Some(Instant::now());
                self.retry_read();
                self.retry_durable();
            }
            let batch = self.take_batch(true);
            if batch.is_empty() {
                continue;
            }
            let r = self.write_lines(&p, &batch, &mut dir_synced);
            let failed = r.is_err();
            self.finish(&batch, r, dir_synced);
            if failed {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }

    /// Prende la coda da scrivere: chi non ha ancora il numero di riga lo riceve ora (e non lo
    /// cambia più). `wait`: se la coda è vuota aspetta al massimo un secondo.
    fn take_batch(&self, wait: bool) -> Vec<(u64, Value)> {
        let mut st = lk(&self.st);
        st.writer_beat = Some(Instant::now());
        if wait && st.queue.is_empty() {
            st = self
                .wake
                .wait_timeout(st, Duration::from_secs(1))
                .unwrap_or_else(|e| e.into_inner())
                .0;
            st.writer_beat = Some(Instant::now());
        }
        let mut next = st.next_seq;
        for q in st.queue.iter_mut() {
            if q.seq.is_none() {
                q.seq = Some(next);
                q.ev["v"] = json!(1);
                q.ev["ep"] = json!(self.epoch);
                q.ev["seq"] = json!(next);
                next += 1;
            }
        }
        st.next_seq = next;
        st.queue.iter().map(|q| (q.qid, q.ev.clone())).collect()
    }

    /// Dopo la scrittura: se riuscita, toglie dalla coda solo gli eventi scritti (stesso qid in
    /// testa) e li fa valere; se no restano, con il loro numero di riga.
    fn finish(&self, batch: &[(u64, Value)], r: std::io::Result<()>, dir_synced: bool) {
        let mut st = lk(&self.st);
        match r {
            Ok(()) => {
                for (qid, _) in batch {
                    if let Some(q) = st.queue.pop_front_if(|q| q.qid == *qid) {
                        self.on_written(&mut st, q);
                    }
                }
                st.written = batch.last().map(|b| b.0).unwrap_or(st.written);
                st.write_error = None;
                // sync_all del file porta su disco anche ciò che c'era prima
                if dir_synced {
                    st.durable = true;
                }
            }
            Err(e) => {
                if st.write_error.is_none() {
                    tracing::error!("registro MOB: scrittura non riuscita: {e}");
                }
                st.write_error = Some(e.to_string());
            }
        }
    }

    /// Prova: un giro di scrittura senza il processo a parte. `false` se la scrittura non è
    /// riuscita.
    #[cfg(test)]
    fn step(&self) -> bool {
        let batch = self.take_batch(false);
        if batch.is_empty() {
            return true;
        }
        let mut ds = false;
        let r = self.write_lines(self.path.as_ref().unwrap(), &batch, &mut ds);
        let ok = r.is_ok();
        self.finish(&batch, r, ds);
        ok
    }

    /// Un evento è su disco: vale. Una richiesta di chiusura ancora valida mette in coda la sua
    /// conferma; una conferma chiude.
    fn on_written(&self, st: &mut LogState, q: Queued) {
        st.apply(&q.ev);
        match q.ev["ev"].as_str() {
            Some("closereq") => {
                let Some(i) = st.reqs.iter().position(|r| r.qid == q.qid) else {
                    return;
                };
                if st.reqs[i].state == ReqState::Writing {
                    let ids = st.reqs[i].ids.clone();
                    let cq = self.enqueue(st, json!({ "ev": "close", "ids": ids, "req": q.seq }));
                    st.reqs[i].state = ReqState::Committing(cq.unwrap_or(0));
                }
            }
            Some("close") => {
                for i in 0..st.reqs.len() {
                    match st.reqs[i].state {
                        ReqState::Committing(c) if c == q.qid => st.reqs[i].state = ReqState::Done,
                        ReqState::Objected(c) if c == q.qid => {
                            // Una correzione l'ha fermata: in memoria resta aperta; la
                            // riapertura è già in coda subito dopo.
                            let ids = st.reqs[i].ids.clone();
                            for id in &ids {
                                st.closed.remove(id);
                            }
                            st.reqs[i].state = ReqState::Reopening(st.reqs[i].reopen.unwrap_or(0));
                        }
                        _ => {}
                    }
                }
            }
            Some("reopen") => {
                for r in st.reqs.iter_mut() {
                    if r.reopen == Some(q.qid) {
                        r.state = ReqState::Cancelled;
                    }
                }
            }
            _ => {}
        }
    }

    fn write_lines(
        &self,
        p: &Path,
        batch: &[(u64, Value)],
        dir_synced: &mut bool,
    ) -> std::io::Result<()> {
        #[cfg(test)]
        {
            let _g = lk(&self.stall);
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::other("disco in errore (prova)"));
            }
        }
        let text: String = batch.iter().map(|(_, ev)| line(ev)).collect();
        append(p, &text, dir_synced)?;
        #[cfg(test)]
        if self.fail_after.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::other("sync non riuscito (prova)"));
        }
        Ok(())
    }

    fn retry_durable(&self) {
        let Some(p) = &self.path else { return };
        let need = {
            let st = lk(&self.st);
            !st.durable && !st.read_error
        };
        // il sync senza tenere il blocco: un disco fermo non ferma pressioni e allarmi
        if need && sync_existing(p).is_ok() {
            let mut st = lk(&self.st);
            if !st.read_error {
                st.durable = true;
            }
        }
    }

    /// Registro illeggibile: si riprova sempre a leggerlo (anche dopo la conferma dell'avviso),
    /// dal processo di scrittura stesso, mai mentre scrive. Lettura e sync senza tenere il blocco.
    /// Se ora si legge, i MOB che contiene tornano subito, insieme a ciò che è arrivato nel
    /// frattempo; un nuovo avviso (riga 0) va confermato.
    fn retry_read(&self) {
        let Some(p) = &self.path else { return };
        if !lk(&self.st).read_error {
            return;
        }
        let Ok(mut fresh) = read_log(p) else { return };
        let durable = sync_existing(p).is_ok();
        let mut st = lk(&self.st);
        // Gli eventi di questo avvio scritti sono già in fondo al file appena letto; quelli in
        // coda valgono come prima (le pressioni subito, il resto da scritto).
        for p in &st.presses {
            if !fresh.presses.iter().any(|x| x.id == p.id) {
                fresh.presses.push(p.clone());
            } else if let Some(x) = fresh.presses.iter_mut().find(|x| x.id == p.id) {
                x.pressed_at = p.pressed_at;
            }
        }
        fresh.closed.extend(st.closed.iter().cloned());
        // Chiusure non ancora valide (conferma non confermata dal disco) o fermate da una
        // correzione: anche se la conferma è già nel file, restano aperte.
        for r in &st.reqs {
            if matches!(
                r.state,
                ReqState::Committing(_) | ReqState::Objected(_) | ReqState::Reopening(_)
            ) {
                for i in &r.ids {
                    fresh.closed.remove(i);
                }
            }
        }
        fresh.damaged.insert(0, 0);
        fresh.rev = st.rev.max(fresh.rev) + 1;
        fresh.next_seq = st.next_seq;
        fresh.next_qid = st.next_qid;
        fresh.queue = std::mem::take(&mut st.queue);
        fresh.reqs = std::mem::take(&mut st.reqs);
        fresh.ops = std::mem::take(&mut st.ops);
        fresh.ops_order = std::mem::take(&mut st.ops_order);
        fresh.written = st.written;
        fresh.write_error = st.write_error.take();
        fresh.writer_beat = st.writer_beat;
        fresh.durable = durable;
        *st = fresh;
        tracing::warn!("registro MOB di nuovo leggibile: da confermare");
    }

    /// Mette un evento in coda (la versione cambia). Senza cartella dati non c'è disco: vale
    /// subito, solo in memoria, e restituisce `None`.
    fn enqueue(&self, st: &mut LogState, ev: Value) -> Option<u64> {
        // Una richiesta di chi è a bordo cambia la versione subito; conferme e riaperture che il
        // core mette in coda da sé la cambiano solo quando valgono (scritte).
        if !matches!(ev["ev"].as_str(), Some("close" | "reopen")) {
            st.rev += 1;
        }
        if self.path.is_none() {
            st.apply(&ev);
            if ev["ev"] == "closereq" {
                let ids = ev["ids"].clone();
                st.apply(&json!({ "ev": "close", "ids": ids }));
            }
            return None;
        }
        let qid = st.next_qid;
        st.next_qid += 1;
        // la pressione vale subito (una persona in più); il resto da scritto
        if ev["ev"] == "press" {
            st.apply(&ev);
        }
        st.queue.push_back(Queued { qid, ev, seq: None });
        self.wake.notify_one();
        Some(qid)
    }

    /// Versione del MOB come la vede lo schermo: cambia a ogni evento e a ogni avvio del core.
    fn rev_tag(&self, rev: u64) -> String {
        format!("{}:{rev}", self.epoch)
    }

    /// L'evento `qid` è su disco (in questo avvio).
    pub fn written(&self, qid: u64) -> bool {
        self.path.is_some() && lk(&self.st).written >= qid
    }

    /// La pressione `id` è su disco. Mai vero senza cartella dati o se ciò che si è letto
    /// all'avvio non è ancora sicuramente su disco.
    pub fn saved(&self, id: &str) -> bool {
        let st = lk(&self.st);
        self.path.is_some()
            && st.durable
            && st.presses.iter().any(|p| p.id == id)
            && st.queued_press(id).is_none()
    }

    /// Una chiusura chiesta (`qid`): fatta (su disco), annullata o ancora in attesa.
    pub fn close_status(&self, qid: u64) -> CloseStatus {
        let st = lk(&self.st);
        match st.reqs.iter().find(|r| r.qid == qid).map(|r| &r.state) {
            Some(ReqState::Done) => CloseStatus::Done,
            Some(ReqState::Writing | ReqState::Committing(_)) => CloseStatus::Waiting,
            // annullata, o fermata da una correzione (si riapre)
            _ => CloseStatus::Cancelled,
        }
    }

    /// C'è almeno una pressione MOB aperta (anche da decidere)?
    pub fn any_open(&self) -> bool {
        lk(&self.st).mob().is_some()
    }

    #[cfg(test)]
    pub fn get(&self) -> Option<Mob> {
        lk(&self.st).mob()
    }

    /// Versione del MOB aperto adesso (vuota senza MOB).
    pub fn mob_rev(&self) -> String {
        let st = lk(&self.st);
        st.mob().map(|m| self.rev_tag(m.rev)).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn rev(&self) -> String {
        let st = lk(&self.st);
        self.rev_tag(st.rev)
    }

    /// Righe non valide non confermate, o file illeggibile non confermato.
    pub fn unknown(&self) -> bool {
        let st = lk(&self.st);
        (st.read_error && !st.read_error_acked) || !st.damaged.is_empty()
    }

    /// Stato da pubblicare: MOB (con `unsaved`, `closing`, `linking`, `unknown`, `damaged`,
    /// `diskStalled`), o solo lo stato sconosciuto, o niente.
    pub fn alarm(&self) -> Value {
        let st = lk(&self.st);
        let unknown = (st.read_error && !st.read_error_acked) || !st.damaged.is_empty();
        let mut v = match st.mob() {
            Some(m) => m.to_json(),
            None if unknown => json!({ "name": "STATO MOB SCONOSCIUTO" }),
            None => return Value::Null,
        };
        v["rev"] = json!(self.rev_tag(st.rev));
        v["unknown"] = json!(unknown);
        v["damaged"] = json!(st.damaged);
        v["readError"] = json!(st.read_error && !st.read_error_acked);
        v["unsaved"] = json!(
            self.path.is_none() || !st.durable || st.queue.iter().any(|q| q.ev["ev"] == "press")
        );
        v["noDisk"] = json!(self.path.is_none());
        v["writeError"] = json!(st.write_error);
        v["closing"] = json!(st.closing());
        v["linking"] = json!(st.linking());
        v["reopening"] = json!(st.reopening());
        let mut prudent: Vec<&String> = st
            .prudent
            .iter()
            .filter(|i| !st.closed.contains(*i))
            .collect();
        prudent.sort();
        v["prudentReopen"] = json!(prudent);
        // la scelta in attesa per ogni pressione: "other" o l'id della pressione "stessa di"
        v["linkingTo"] = json!(
            st.linking()
                .iter()
                .map(|id| {
                    let k = match st.queued_link(id) {
                        Some(Person::Same(of)) => json!(of),
                        _ => json!("other"),
                    };
                    (id.clone(), k)
                })
                .collect::<serde_json::Map<String, Value>>()
        );
        // Coda ferma da più di 10 s: il disco non risponde (o il processo di scrittura è fermo).
        v["diskStalled"] = json!(
            !st.queue.is_empty()
                && st
                    .writer_beat
                    .is_none_or(|b| b.elapsed() > Duration::from_secs(10))
        );
        v
    }

    /// Una pressione: subito in memoria (l'allarme si pubblica subito), poi su disco dal processo
    /// di scrittura. Restituisce anche il qid da aspettare per sapere se è su disco.
    pub fn press(
        &self,
        p: MobPoint,
        name: &str,
        id: &str,
        dest_ok: bool,
    ) -> (Option<Mob>, Press, Option<u64>) {
        let mut st = lk(&self.st);
        if st.presses.iter().any(|x| x.id == id) {
            let kind = if st.closed.contains(id) {
                Press::AlreadyClosed
            } else {
                Press::Repeated
            };
            let wait = st.queued_press(id);
            return (st.mob(), kind, wait);
        }
        let kind = if st.mob().is_some() {
            Press::Another
        } else {
            Press::First
        };
        let mut ev = point_json(&p);
        ev["ev"] = json!("press");
        ev["id"] = json!(id);
        ev["name"] = json!(name);
        ev["destOk"] = json!(dest_ok && kind == Press::First);
        let qid = self.enqueue(&mut st, ev);
        if let Some(x) = st.presses.iter_mut().find(|x| x.id == id) {
            x.pressed_at = Some(Instant::now());
        }
        (st.mob(), kind, qid)
    }

    /// Stessa persona di `same`, o altra persona (`None`), sulla versione vista (`rev`). Vale da
    /// scritta su disco; fino ad allora la pressione conta come persona possibile. Una scelta
    /// uguale a quella già fatta (anche dopo un riavvio) o una ripetizione della stessa `op`
    /// danno lo stesso esito. Annulla le chiusure chieste che toccano la pressione, se la loro
    /// conferma non è ancora in scrittura; altrimenti è rifiutata (`Closing`).
    pub fn link(
        &self,
        id: &str,
        same: Option<&str>,
        rev: &str,
        op: Option<&str>,
    ) -> Result<Linked, Refused> {
        let mut st = lk(&self.st);
        let req = format!("link {id} {same:?}");
        if let Some(v) = st.op_get(op, &req) {
            return Ok(if v["reopening"] == true {
                Linked::Reopening
            } else {
                Linked::Done
            });
        }
        let want = match same {
            Some(s) => Person::Same(s.into()),
            None => Person::Other,
        };
        let current = st
            .queued_link(id)
            .or_else(|| st.links.get(id).map(|(k, _)| k.clone()));
        let Some(m) = st.mob() else {
            return Err(Refused::Nothing);
        };
        let ids = m.ids();
        let ok = ids.iter().skip(1).any(|i| i == id)
            && same.is_none_or(|s| s != id && ids.iter().any(|i| i == s));
        if !ok {
            return Err(Refused::NotPersons);
        }
        // Già così (e non da rifare per una riga rovinata): nulla da fare.
        let trusted = st
            .links
            .get(id)
            .is_some_and(|(_, n)| *n >= st.distrust_before)
            || st.queued_link(id).is_some();
        if current.as_ref() == Some(&want) && trusted {
            st.op_put(op, &req, json!({ "reopening": false }));
            return Ok(Linked::Done);
        }
        if self.rev_tag(m.rev) != rev {
            return Err(Refused::Changed);
        }
        // Chiusure chieste che toccano questa pressione: annullate se la conferma non è ancora
        // stata tentata (la si toglie dalla coda: senza numero di riga, nessuna riga manca);
        // se è già in scrittura, la scelta arriva tardi.
        let touched: Vec<usize> = (0..st.reqs.len())
            .filter(|&i| st.reqs[i].ids.iter().any(|x| x == id))
            .collect();
        let mut out = Linked::Done;
        for i in touched {
            match st.reqs[i].state.clone() {
                ReqState::Writing => st.reqs[i].state = ReqState::Cancelled,
                // conferma già tentata (forse su disco): non vale in memoria, poi si riapre
                ReqState::Committing(cq)
                    if st.queue.iter().any(|q| q.qid == cq && q.seq.is_some()) =>
                {
                    // La riapertura va in coda subito, prima della scelta: su disco viene dopo
                    // la conferma (già davanti in coda) e prima della scelta.
                    let ids = st.reqs[i].ids.clone();
                    let rq = self.enqueue(&mut st, json!({ "ev": "reopen", "ids": ids }));
                    st.reqs[i].state = ReqState::Objected(cq);
                    st.reqs[i].reopen = rq;
                    out = Linked::Reopening;
                }
                ReqState::Committing(cq) => {
                    st.queue.retain(|q| q.qid != cq);
                    st.reqs[i].state = ReqState::Cancelled;
                }
                ReqState::Objected(_) | ReqState::Reopening(_) => out = Linked::Reopening,
                _ => {}
            }
        }
        let ev = match same {
            Some(s) => json!({ "ev": "link", "id": id, "same": s }),
            None => json!({ "ev": "link", "id": id, "other": true }),
        };
        self.enqueue(&mut st, ev);
        st.op_put(op, &req, json!({ "reopening": out == Linked::Reopening }));
        Ok(out)
    }

    /// Chiede di chiudere le persone `ids` (gruppi interi) del MOB visto alla versione `rev`.
    /// Rifiutata se il MOB è cambiato, se ci sono pressioni da decidere o scelte non ancora
    /// salvate, se gli id sono già in chiusura o non sono persone intere. Vale solo quando la
    /// conferma è su disco. Una ripetizione della stessa `op` dà la stessa chiusura.
    pub fn close(&self, ids: &[String], rev: &str, op: Option<&str>) -> Result<Closing, Refused> {
        let mut st = lk(&self.st);
        let mut want: Vec<String> = ids.to_vec();
        want.sort();
        want.dedup();
        let req = format!("close {want:?}");
        if let Some(v) = st.op_get(op, &req) {
            return Ok(match v["qid"].as_u64() {
                Some(q) => Closing::Queued(q),
                None => Closing::MemoryOnly,
            });
        }
        if !want.is_empty() && want.iter().all(|i| st.closed.contains(i)) {
            return Ok(Closing::AlreadyClosed);
        }
        let Some(m) = st.mob() else {
            return Err(Refused::Nothing);
        };
        if self.rev_tag(m.rev) != rev {
            return Err(Refused::Changed);
        }
        if m.pending() > 0 || !st.linking().is_empty() {
            return Err(Refused::Undecided);
        }
        if st
            .closing()
            .iter()
            .chain(st.reopening().iter())
            .any(|i| want.contains(i))
        {
            return Err(Refused::Closing);
        }
        let mut groups: Vec<String> = m
            .groups
            .iter()
            .filter(|g| g.iter().any(|i| want.contains(i)))
            .flatten()
            .cloned()
            .collect();
        groups.sort();
        if want.is_empty() || want != groups {
            return Err(Refused::NotPersons);
        }
        let ev = json!({ "ev": "closereq", "ids": want });
        let r = match self.enqueue(&mut st, ev) {
            Some(qid) => {
                st.reqs.push(CloseReq {
                    qid,
                    ids: want,
                    state: ReqState::Writing,
                    reopen: None,
                });
                st.op_put(op, &req, json!({ "qid": qid }));
                Closing::Queued(qid)
            }
            None => {
                st.op_put(op, &req, json!({}));
                Closing::MemoryOnly
            }
        };
        Ok(r)
    }

    /// Conferma ciò che lo schermo ha mostrato: le righe non valide (`lines`) e, se `read_error`,
    /// l'avviso "registro illeggibile" (che silenzia soltanto: il core continua a rileggerlo).
    pub fn ack(&self, lines: &[u64], read_error: bool) -> Option<u64> {
        let mut st = lk(&self.st);
        if read_error && st.read_error && !st.read_error_acked {
            st.read_error_acked = true;
            st.rev += 1;
        }
        let seen: Vec<u64> = st
            .damaged
            .iter()
            .copied()
            .filter(|n| lines.contains(n))
            .collect();
        if seen.is_empty() {
            return None;
        }
        self.enqueue(&mut st, json!({ "ev": "ack", "lines": seen }))
    }

    /// Per i waypoint: pressioni aperte con posizione e id chiusi. Il primo punto aperto può
    /// diventare destinazione (una volta sola, alla creazione del suo waypoint) se la pressione lo
    /// permetteva ed è di questo avvio e recente: un waypoint creato in ritardo (file dei
    /// waypoint a lungo non disponibile) non cambia una destinazione scelta nel frattempo.
    pub fn wp_view(&self) -> (Vec<MobWp>, Vec<String>) {
        let st = lk(&self.st);
        let open = st
            .mob()
            .map(|m| {
                m.presses
                    .iter()
                    .enumerate()
                    .filter_map(|(i, (p, _))| {
                        let name = if i == 0 {
                            p.name.clone()
                        } else {
                            format!("{} ({})", p.name, i + 1)
                        };
                        p.point.pos.map(|pos| MobWp {
                            id: p.id.clone(),
                            name,
                            pos,
                            t: p.point.t,
                            dest: i == 0
                                && p.dest_ok
                                && p.pressed_at.is_some_and(|t| t.elapsed() < MOB_DEST_WINDOW),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        (open, st.closed.iter().cloned().collect())
    }
}

/// Un waypoint MOB creato più tardi di così dopo la pressione non diventa destinazione.
const MOB_DEST_WINDOW: Duration = Duration::from_secs(60);

// ---------- Ancora ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: LatLon,
    pub radius: f64,
    /// quando è stata calata (ms, ora di sistema: solo da mostrare)
    pub t: u64,
}

pub struct AnchorStore {
    path: Option<PathBuf>,
    cur: Mutex<Option<(Anchor, Instant)>>,
    /// anchor.json c'è ma non si legge: non si sa se l'ancora è giù
    unknown: Mutex<bool>,
    /// anchor.json illeggibile e non copiato: non lo si tocca
    frozen: bool,
    /// una scrittura alla volta (senza bloccare chi legge)
    writing: Mutex<()>,
    /// comandi in attesa di essere eseguiti (per lo schermo: "in salvataggio")
    saving: std::sync::atomic::AtomicUsize,
    /// coda dei comandi, eseguiti in ordine da un processo a parte
    cmds: Mutex<Option<std::sync::mpsc::Sender<AnchorJob>>>,
}

/// Un comando per l'ancora, calcolato sullo stato del momento in cui si esegue.
#[derive(Clone, Copy, Debug)]
pub enum AnchorCmd {
    Drop { pos: LatLon, radius: Option<f64> },
    Raise,
    Radius(f64),
}

type AnchorJob = (AnchorCmd, tokio::sync::oneshot::Sender<Result<(), String>>);

impl AnchorStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("anchor.json"));
        let parse = |v: &Value| {
            Some(Anchor {
                pos: LatLon {
                    lat: v["lat"].as_f64()?,
                    lon: v["lon"].as_f64()?,
                },
                radius: v["radius"].as_f64().unwrap_or(RADIUS_DEFAULT),
                t: v["t"].as_u64().unwrap_or(0),
            })
        };
        let (cur, unknown, frozen) = match path.as_ref().map(|p| read_state(p, parse)) {
            Some(Ok(a)) => (a, false, false),
            Some(Err(copied)) => {
                tracing::error!("stato dell'ancora sconosciuto");
                (None, true, !copied)
            }
            None => (None, false, false),
        };
        Arc::new(Self {
            path,
            cur: Mutex::new(cur.map(|a| (a, Instant::now()))),
            unknown: Mutex::new(unknown),
            frozen,
            writing: Mutex::new(()),
            saving: Default::default(),
            cmds: Mutex::new(None),
        })
    }

    pub fn unknown(&self) -> bool {
        *lk(&self.unknown)
    }

    pub fn get(&self) -> Option<Anchor> {
        lk(&self.cur).map(|(a, _)| a)
    }

    /// Da quanto è giù (o da quando il core è ripartito), in ms monotoni.
    fn down_for_ms(&self) -> u64 {
        lk(&self.cur)
            .map(|(_, since)| since.elapsed().as_millis() as u64)
            .unwrap_or(0)
    }

    /// Esegue un comando in ordine d'arrivo, in un processo a parte (il disco non ferma il
    /// server): il nuovo stato si calcola su quello aggiornato dai comandi precedenti.
    pub async fn command(self: &Arc<Self>, c: AnchorCmd) -> Result<(), String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut g = lk(&self.cmds);
            if g.is_none() {
                let (stx, srx) = std::sync::mpsc::channel::<AnchorJob>();
                let me = self.clone();
                std::thread::Builder::new()
                    .name("ancora".into())
                    .spawn(move || {
                        while let Ok((c, reply)) = srx.recv() {
                            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                me.run(c)
                            }))
                            .unwrap_or_else(|_| Err("errore interno".into()));
                            me.saving.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                            let _ = reply.send(r);
                        }
                    })
                    .map_err(|e| e.to_string())?;
                *g = Some(stx);
            }
            self.saving
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if g.as_ref().unwrap().send((c, tx)).is_err() {
                self.saving
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                *g = None;
                return Err("comandi dell'ancora non disponibili".into());
            }
        }
        rx.await.unwrap_or_else(|_| Err("errore interno".into()))
    }

    /// Comandi in attesa di essere salvati.
    pub fn saving(&self) -> bool {
        self.saving.load(std::sync::atomic::Ordering::Relaxed) > 0
    }

    fn run(&self, c: AnchorCmd) -> Result<(), String> {
        let cur = self.get();
        let next = match c {
            AnchorCmd::Drop { pos, radius } => Some(Anchor {
                pos,
                radius: radius.or(cur.map(|a| a.radius)).unwrap_or(RADIUS_DEFAULT),
                t: now_ms(),
            }),
            AnchorCmd::Raise => None,
            AnchorCmd::Radius(r) => match cur {
                Some(a) => Some(Anchor { radius: r, ..a }),
                None => return Err("Ancora non calata".into()),
            },
        };
        self.set(next).map_err(|e| e.to_string())
    }

    /// Salva e poi aggiorna la memoria. La scrittura tiene solo il proprio blocco: chi legge
    /// lo stato (il giro degli allarmi) non aspetta mai il disco.
    fn set(&self, a: Option<Anchor>) -> std::io::Result<()> {
        let _w = lk(&self.writing);
        if self.frozen {
            return Err(std::io::Error::other(
                "anchor.json illeggibile e non copiato: non lo tocco",
            ));
        }
        if let Some(p) = &self.path {
            match a {
                Some(a) => {
                    let v =
                        json!({ "lat": a.pos.lat, "lon": a.pos.lon, "radius": a.radius, "t": a.t });
                    write_atomic(p, &v.to_string())?;
                }
                None => remove(p)?,
            }
        }
        let mut cur = lk(&self.cur);
        // Cambiando solo il raggio il tempo concesso senza GPS non riparte.
        let since = match (*cur, a) {
            (Some((old, s)), Some(new)) if old.pos == new.pos => s,
            _ => Instant::now(),
        };
        *cur = a.map(|a| (a, since));
        *lk(&self.unknown) = false;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Onboard {
    pub bus: Arc<Bus>,
    pub userdata: Arc<UserStore>,
    pub anchor: Arc<AnchorStore>,
    pub mob: Arc<MobStore>,
    pub pos: Arc<PosTracker>,
}

pub fn router(app: Onboard) -> Router {
    Router::new()
        .route("/api/v1/mob", post(mob))
        .route("/api/v1/mob/link", post(mob_link))
        .route("/api/v1/mob/clear", post(mob_clear))
        .route("/api/v1/anchor", post(anchor))
        .with_state(app)
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// Aggiunge il waypoint di una pressione MOB (con il suo id), se non c'è già; se `dest`, diventa
/// la destinazione (fuori da ogni rotta), ma solo quando nasce: un waypoint che c'è già non cambia
/// la destinazione scelta a bordo. `None` se non cambia niente.
pub fn add_mob(
    ud: &mut Value,
    pos: LatLon,
    t: u64,
    name: &str,
    mob_id: &str,
    dest: bool,
) -> Option<Value> {
    if ud["wps"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|w| w["mobId"] == mob_id)
    {
        return None;
    }
    let id = ud["nextId"].as_u64().unwrap_or(1).max(
        ud["wps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["id"].as_u64())
            .max()
            .unwrap_or(0)
            + 1,
    );
    let wp = json!({ "id": id, "name": name, "lat": pos.lat, "lon": pos.lon, "mob": true,
                     "mobId": mob_id, "t": t });
    if !ud["wps"].is_array() {
        ud["wps"] = json!([]);
    }
    ud["wps"].as_array_mut().unwrap().push(wp.clone());
    ud["nextId"] = json!(id + 1);
    if dest {
        ud["dest"] = json!(id);
        ud["route"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    Some(wp)
}

/// Waypoint MOB come dice il registro. Ogni pressione aperta con posizione ha il suo waypoint una
/// volta sola (annotata in `mobWpDone`: se lo si toglie a mano non ricompare); il primo punto
/// diventa destinazione solo quando il suo waypoint nasce e se la pressione lo permetteva. I
/// waypoint delle pressioni chiuse (`closed`) e quelli MOB di versioni vecchie senza id si
/// tolgono; se uno tolto era la destinazione, niente destinazione.
pub fn sync_mob_wps(ud: &mut Value, open: &[MobWp], closed: &[String]) -> bool {
    let mut changed = false;
    if let Some(wps) = ud["wps"].as_array_mut() {
        let gone = |w: &Value| {
            w["mob"].as_bool() == Some(true)
                && match w["mobId"].as_str() {
                    Some(i) => closed.iter().any(|x| x == i),
                    None => true,
                }
        };
        let removed: Vec<Value> = wps
            .iter()
            .filter(|w| gone(w))
            .map(|w| w["id"].clone())
            .collect();
        if !removed.is_empty() {
            wps.retain(|w| !gone(w));
            if removed.contains(&ud["dest"]) {
                ud["dest"] = Value::Null;
                ud["leg"] = Value::Null;
            }
            changed = true;
        }
    }
    let mut done: Vec<Value> = ud["mobWpDone"].as_array().cloned().unwrap_or_default();
    let before = done.clone();
    // Le pressioni chiuse non si riaprono: non serve più ricordarle.
    done.retain(|i| i.as_str().is_some_and(|i| !closed.iter().any(|c| c == i)));
    for w in open {
        if done.iter().any(|d| d == w.id.as_str()) {
            continue;
        }
        add_mob(ud, w.pos, w.t, &w.name, &w.id, w.dest);
        done.push(json!(w.id));
    }
    if done != before {
        ud["mobWpDone"] = json!(done);
        changed = true;
    }
    changed
}

/// Oltre quest'età la posizione è solo "ultima nota": non diventa la destinazione da sola.
pub const MOB_DEST_MAX_AGE_MS: u64 = 120_000;

/// Una richiesta partita più di così dopo la pressione ha ora incerta.
pub const MOB_LATE_MS: u64 = 600_000;

/// Il punto di una pressione. Lo schermo manda la posizione che mostrava (con il suo id `fixId`
/// se ce l'ha), la sua età misurata con il proprio orologio monotono (`fixAgeMs`) e quanto prima
/// dell'invio è stata premuta (`pressedAgoMs`; `clockUnverified` se non si è potuto misurare).
///
/// - `find(id, pos, ago)`: la posizione dello schermo ritrovata nella cronologia del core (per id,
///   o per coordinate), arrivata non dopo la pressione, con la sua età vera. Se le età non
///   concordano vale la maggiore e il punto è incerto; se non si ritrova, incerto.
/// - `fix_at(ago)`: l'ultima posizione del core alla pressione. Resta sempre la seconda posizione
///   (mai la principale): se è più recente di oltre 5 s, o lontana più di quanto la barca può
///   fare, il punto è incerto. Le due si tengono entrambe, con provenienza (ed età se certa).
/// - Senza posizione dello schermo: quella del core, incerta e senza età.
/// - Client vecchio (niente `pressedAgoMs`): la pressione è adesso, posizione del core.
pub fn press_point(
    b: &Value,
    fix_at: impl Fn(u64) -> Option<(LatLon, u64)>,
    find: impl Fn(Option<&str>, LatLon, u64) -> Option<(LatLon, u64)>,
    now: u64,
) -> MobPoint {
    let legacy = b.get("pressedAgoMs").is_none();
    let raw = if legacy {
        0
    } else {
        b["pressedAgoMs"].as_i64().unwrap_or(-1)
    };
    let verified = legacy
        || ((0..=MOB_LATE_MS as i64).contains(&raw)
            && b["clockUnverified"].as_bool() != Some(true));
    let mut uncertain = !verified;
    let ago = raw.clamp(0, MOB_LATE_MS as i64 * 100) as u64;
    let screen = match (b["lat"].as_f64(), b["lon"].as_f64()) {
        (Some(lat), Some(lon))
            if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) =>
        {
            Some(LatLon { lat, lon })
        }
        _ => None,
    };
    let core = fix_at(ago);
    let mut p = MobPoint {
        pos: None,
        fix_age_ms: None,
        t: now.saturating_sub(ago),
        delay_ms: (!legacy).then_some(ago),
        uncertain: false,
        src: None,
        alt: None,
        alt_age_ms: None,
        alt_src: None,
        sim: false,
    };
    let Some(sp) = screen else {
        if let Some((cp, ca)) = core {
            // Senza la posizione dello schermo: quella del core, ma il momento della pressione non
            // è certo (la richiesta può essere partita tardi), quindi neanche la sua età.
            uncertain |= !legacy;
            let age = if legacy { Some(ca) } else { None };
            (p.pos, p.fix_age_ms, p.src) = (Some(cp), age, Some("core"));
        }
        p.uncertain = uncertain;
        return p;
    };
    let fix_id = b["fixId"].as_str();
    let s_age = b["fixAgeMs"].as_u64();
    let found = find(fix_id, sp, ago);
    // Ritrovata per id: vale la copia del core (stessi numeri, senza conversioni).
    let sp = match (fix_id, found) {
        (Some(_), Some((cp, _))) => cp,
        _ => sp,
    };
    let age = match (s_age, found.map(|f| f.1)) {
        (Some(a), Some(c)) => {
            if a.abs_diff(c) > 3000 {
                uncertain = true;
            }
            Some(a.max(c))
        }
        (a, c) => {
            uncertain = true;
            a.or(c)
        }
    };
    (p.pos, p.fix_age_ms, p.src) = (Some(sp), age, Some("schermo"));
    if let Some((cp, ca)) = core
        && !same_pos(cp, sp)
    {
        let a = age.unwrap_or(u64::MAX);
        let (d, _) = dist_brg(sp, cp);
        if d > 25.0 + 8.0 * (a.min(3_600_000).abs_diff(ca) as f64 / 1000.0) {
            uncertain = true;
        }
        if a > ca.saturating_add(5000) {
            // Il core aveva una posizione più recente di quella mostrata: la si tiene come
            // seconda posizione, mai come principale (il momento della pressione non è certo).
            uncertain = true;
        }
        // Età della posizione del core solo se il momento della pressione è verificato.
        (p.alt, p.alt_age_ms, p.alt_src) = (Some(cp), verified.then_some(ca), Some("core"));
    }
    p.uncertain = uncertain;
    p
}

/// Aspetta (senza fermare il server) che `seq` sia su disco, al massimo `ms`.
async fn wait_written(app: &Onboard, seq: u64, ms: u64) -> bool {
    let until = Instant::now() + Duration::from_millis(ms);
    loop {
        if app.mob.written(seq) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    Json(press_mob(&app, b).await).into_response()
}

/// Una pressione MOB (dalla richiesta HTTP o dal collegamento WebSocket già aperto dello schermo,
/// che non aspetta connessioni libere): la risposta è la stessa.
pub async fn press_mob(app: &Onboard, b: Value) -> Value {
    if let Some(fix) = app.pos.poll(&app.bus) {
        app.bus.publish(&Source::new("mob", 20), [("nav.fix", fix)]);
    }
    let name = b["name"]
        .as_str()
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    let id = press_id(b["id"].as_str());
    let mut point = press_point(
        &b,
        |ago| app.pos.at(ago),
        |fid, p, ago| app.pos.find(fid, p, ago),
        now_ms(),
    );
    // Posizione inventata: simulazione di rotta accesa, una posizione simulata vista poco prima
    // (o quella di allora), o lo schermo che dice di mostrare una posizione simulata.
    let route_sim = crate::routesim::active();
    let ago = b["pressedAgoMs"]
        .as_u64()
        .unwrap_or(0)
        .min(MOB_LATE_MS * 100);
    point.sim = crate::demo::active() || route_sim || app.pos.sim_at(ago) || b["posSim"] == true;
    // Una posizione vecchia, incerta o simulata resta sulla carta, ma non diventa la destinazione.
    let dest_ok = point.pos.is_some()
        && !point.uncertain
        && !point.sim
        && point.fix_age_ms.is_some_and(|a| a <= MOB_DEST_MAX_AGE_MS);
    // Prima l'allarme (in memoria, pubblicato subito), poi il disco. I waypoint li fa un processo
    // a parte: qui niente che possa aspettare il file dei waypoint.
    let (state, kind, wait) = app.mob.press(point.clone(), &name, &id, dest_ok);
    // Una persona per volta (scelta di Gianni, 5 dic 2026): un'altra pressione con l'allarme
    // aperto è sempre la stessa persona, senza chiedere niente a chi è al timone.
    if kind == Press::Another
        && let Some(first) = state.as_ref().map(|m| m.first().id.clone())
        && first != id
        && let Err(e) = app.mob.link(&id, Some(&first), &app.mob.mob_rev(), None)
    {
        tracing::warn!("MOB: pressione {id} non unita alla persona {first}: {e:?}");
    }
    publish_mob(app);
    // Un MOB ferma sempre la simulazione di rotta (la pressione resta, segnata come simulata).
    if route_sim && crate::routesim::stop(&app.bus, None) {
        tracing::warn!("MOB premuto durante la simulazione di rotta: simulazione fermata");
    }
    if let Some(seq) = wait {
        wait_written(app, seq, 2000).await;
    }
    let saved = app.mob.saved(&id);
    if matches!(kind, Press::Repeated | Press::AlreadyClosed) {
        // Stesso `first` della prima risposta per questo id (la stessa pressione arriva per due
        // strade, WebSocket e HTTP, e lo schermo usa la risposta che arriva prima).
        let first = kind == Press::Repeated && state.as_ref().is_some_and(|m| m.first().id == id);
        return json!({ "ok": true, "id": id, "first": first, "repeated": true, "saved": saved,
                       "closed": kind == Press::AlreadyClosed,
                       "mob": state.map(|m| m.to_json()) });
    }
    let first = kind == Press::First;
    tracing::warn!(
        "UOMO A MARE ({}): posizione {}{}{}",
        if first {
            "prima pressione"
        } else {
            "pressione in più"
        },
        match (point.pos, point.fix_age_ms) {
            (Some(_), Some(a)) => format!("di {} s prima della pressione", a / 1000),
            (Some(_), None) => "di età non nota".into(),
            _ => "non disponibile".into(),
        },
        if point.uncertain {
            ", non verificata"
        } else {
            ""
        },
        match point.delay_ms {
            Some(d) if d > 2000 => format!(", richiesta partita {} s dopo", d / 1000),
            _ => String::new(),
        }
    );
    json!({ "ok": true, "id": id, "first": first, "saved": saved,
            "mob": state.map(|m| m.to_json()) })
}

fn refused(r: Refused) -> Response {
    let msg = match r {
        Refused::Nothing => "Nessun MOB in corso",
        Refused::Changed => {
            "Nel frattempo il MOB è cambiato (nuova pressione o scelta): ricontrolla e riprova"
        }
        Refused::Undecided => {
            "Ci sono pressioni da decidere o scelte in salvataggio: decidi prima di chiudere"
        }
        Refused::NotPersons => "Pressioni o persone non valide",
        Refused::Closing => "Una chiusura di questa persona è già in corso: aspetta il suo esito",
    };
    (
        StatusCode::CONFLICT,
        Json(json!({ "ok": false, "changed": r == Refused::Changed,
                     "reason": format!("{r:?}"), "error": msg })),
    )
        .into_response()
}

/// Id dell'operazione mandato dallo schermo: ripetere la stessa richiesta (risposta persa) dà lo
/// stesso esito invece di un "cambiato".
fn op_of(b: &Value) -> Option<String> {
    b["op"].as_str().filter(|o| valid_id(o)).map(String::from)
}

/// `{"id", "same": <id> | "other": true, "rev", "op"}`: stessa persona di quella pressione, o
/// un'altra persona, sulla versione del MOB vista (`rev`). Si può correggere; una correzione
/// annulla le chiusure chieste che toccano la pressione (o è rifiutata se la chiusura è già in
/// scrittura). Vale da scritta su disco. Non cancella niente.
async fn mob_link(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let Some(id) = b["id"].as_str() else {
        return err(StatusCode::BAD_REQUEST, "Manca l'id");
    };
    let Some(rev) = b["rev"].as_str() else {
        return err(StatusCode::BAD_REQUEST, "Manca la versione del MOB vista");
    };
    let same = if b["other"].as_bool() == Some(true) {
        None
    } else {
        match b["same"].as_str() {
            Some(s) => Some(s),
            None => return err(StatusCode::BAD_REQUEST, "Indicare same o other"),
        }
    };
    let linked = match app.mob.link(id, same, rev, op_of(&b).as_deref()) {
        Ok(l) => l,
        Err(r) => return refused(r),
    };
    publish_mob(&app);
    Json(json!({ "ok": true, "reopening": linked == Linked::Reopening })).into_response()
}

/// Risposta a una chiusura chiesta (`qid`), dopo averla aspettata al massimo 3 s.
async fn close_reply(app: &Onboard, qid: u64) -> Value {
    let until = Instant::now() + Duration::from_millis(3000);
    loop {
        match app.mob.close_status(qid) {
            CloseStatus::Done => {
                publish_mob(app);
                return json!({ "ok": true, "closed": true });
            }
            CloseStatus::Cancelled => {
                return json!({ "ok": false, "cancelled": true,
                               "error": "Chiusura annullata da una scelta fatta nel frattempo: l'allarme resta" });
            }
            CloseStatus::Waiting if Instant::now() >= until => {
                // Non è un errore: la chiusura vale quando la sua conferma sarà su disco.
                return json!({ "ok": false, "pending": true,
                               "error": "Chiusura non ancora salvata (disco lento o in errore): l'allarme resta finché non lo è" });
            }
            CloseStatus::Waiting => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

/// `{"ids": [...], "rev", "op"}` chiude quelle persone (gruppi interi) del MOB visto alla versione
/// `rev`: 409 se è cambiato, se ci sono pressioni da decidere o scelte in salvataggio, o se gli id
/// non sono persone intere. La chiusura vale da quando la sua conferma è su disco: se non lo è
/// entro 3 s, risposta "in corso"; ripetuta con lo stesso `op` dice com'è andata. Senza cartella
/// dati si chiude solo in memoria (`memoryOnly`).
/// `{"unknown": true, "lines": [...], "readError": bool}` conferma ciò che lo schermo ha mostrato.
async fn mob_clear(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    if b["unknown"].as_bool() == Some(true) {
        let lines: Vec<u64> = b["lines"]
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.as_u64()).collect())
            .unwrap_or_default();
        let qid = app.mob.ack(&lines, b["readError"].as_bool() == Some(true));
        publish_mob(&app);
        let done = match qid {
            Some(q) => wait_written(&app, q, 3000).await,
            None => true,
        };
        publish_mob(&app);
        tracing::info!("stato MOB sconosciuto: confermate le righe {lines:?}");
        return Json(json!({ "ok": true, "done": done, "unknown": app.mob.unknown() }))
            .into_response();
    }
    let ids: Vec<String> = b["ids"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let Some(rev) = b["rev"].as_str() else {
        return err(StatusCode::BAD_REQUEST, "Manca la versione del MOB vista");
    };
    let qid = match app.mob.close(&ids, rev, op_of(&b).as_deref()) {
        Ok(Closing::Queued(q)) => q,
        Ok(Closing::AlreadyClosed) => {
            return Json(json!({ "ok": true, "closed": true })).into_response();
        }
        Ok(Closing::MemoryOnly) => {
            publish_mob(&app);
            tracing::warn!(
                "MOB: chiuse le pressioni {ids:?} solo in memoria (niente cartella dati)"
            );
            return Json(json!({ "ok": true, "closed": true, "memoryOnly": true })).into_response();
        }
        Err(r) => return refused(r),
    };
    publish_mob(&app);
    let v = close_reply(&app, qid).await;
    if v["closed"] == true {
        tracing::info!("MOB: chiuse le pressioni {ids:?}");
    }
    Json(v).into_response()
}

/// Riallinea i waypoint MOB al registro.
fn sync_wps(app: &Onboard) -> std::io::Result<()> {
    app.userdata
        .update(|ud| {
            // Lo stato MOB si legge solo ora, con il file dei waypoint in mano: se il file era
            // bloccato, non si usa uno stato vecchio (un MOB chiuso nel frattempo).
            let (open, closed) = app.mob.wp_view();
            sync_mob_wps(ud, &open, &closed).then_some(())
        })
        .map(|_| ())
}

fn publish_mob(app: &Onboard) {
    app.bus
        .publish(&Source::new("mob", 20), [("alarm.mob", app.mob.alarm())]);
}

async fn anchor(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let radius = b["radius"]
        .as_f64()
        .map(|r| r.clamp(RADIUS_MIN, RADIUS_MAX));
    app.pos.poll(&app.bus);
    let cmd = match b["action"].as_str() {
        Some("drop") => {
            // Con il simulatore NMEA (modo dimostrazione) l'ancora resta provabile.
            if crate::routesim::active() || (!crate::demo::active() && app.pos.sim_at(0)) {
                return err(
                    StatusCode::CONFLICT,
                    "Posizione simulata (prova di rotta accesa o appena fermata): aspetta la posizione vera prima di calare l'ancora",
                );
            }
            let Some((pos, _)) = app.pos.real().filter(|(_, age)| *age <= FRESH_MS) else {
                return err(
                    StatusCode::CONFLICT,
                    "Nessuna posizione GPS (con la posizione stimata l'ancora non si può controllare)",
                );
            };
            AnchorCmd::Drop { pos, radius }
        }
        Some("raise") => AnchorCmd::Raise,
        Some("radius") => match radius {
            Some(r) => AnchorCmd::Radius(r),
            None => return err(StatusCode::BAD_REQUEST, "Manca il raggio"),
        },
        _ => return err(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    publish_anchor(&app);
    let r = app.anchor.command(cmd).await;
    // Subito sul bus, senza aspettare il giro successivo.
    publish_anchor(&app);
    match r {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) if e == "Ancora non calata" => err(StatusCode::BAD_REQUEST, &e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

/// Cosa pubblicare per l'ancora. `pos` = ultima posizione e sua età; `down_for` = da quanto è
/// giù (o da quando il core è ripartito), entrambi in ms monotoni.
pub fn anchor_values(
    a: Option<Anchor>,
    pos: Option<(LatLon, u64)>,
    down_for: u64,
) -> Vec<(&'static str, Value)> {
    let Some(a) = a else {
        return vec![
            ("anchor.state", json!("raised")),
            ("alarm.anchor", Value::Null),
        ];
    };
    let mut out = vec![
        ("anchor.state", json!("down")),
        (
            "anchor.position",
            json!({ "lat": a.pos.lat, "lon": a.pos.lon }),
        ),
        ("anchor.radius", json!(a.radius)),
    ];
    let alarm = match pos {
        Some((p, age)) if age <= FRESH_MS => {
            let (d, b) = dist_brg(a.pos, p);
            out.push(("anchor.gps", json!("ok")));
            out.push(("anchor.distance", json!(d)));
            out.push(("anchor.bearing", json!(b)));
            (d > a.radius).then(|| json!({ "reason": "drag", "distance": d, "radius": a.radius }))
        }
        _ => {
            // Senza posizione il controllo non c'è (si dice subito); l'allarme dopo GPS_LOST_MS.
            out.push(("anchor.gps", json!("lost")));
            out.push(("anchor.distance", Value::Null));
            let lost = pos.map(|(_, age)| age).unwrap_or(u64::MAX).min(down_for);
            (lost > GPS_LOST_MS)
                .then(|| json!({ "reason": "gps", "radius": a.radius, "lostMs": lost }))
        }
    };
    out.push(("alarm.anchor", alarm.unwrap_or(Value::Null)));
    out
}

fn publish_anchor(app: &Onboard) {
    if app.anchor.unknown() {
        // Non si sa se l'ancora è giù: lo si dice, non si mostra "ancora su".
        let v = [
            ("anchor.state", json!("unknown")),
            ("alarm.anchor", json!({ "reason": "unknown" })),
        ];
        app.bus.publish(&Source::new("ancora", 20), v);
        return;
    }
    let mut v = anchor_values(app.anchor.get(), app.pos.real(), app.anchor.down_for_ms());
    v.push(("anchor.saving", json!(app.anchor.saving())));
    app.bus.publish(&Source::new("ancora", 20), v);
}

/// Il giro dell'allarme: posizioni, allarme MOB (appena cambia e almeno ogni secondo) e ancora.
/// Non tocca mai file che possano farlo aspettare.
async fn alarm_loop(app: Onboard) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut n = 0u32;
    let mut last_mob = Value::Null;
    loop {
        tick.tick().await;
        if let Some(fix) = app.pos.poll(&app.bus) {
            app.bus.publish(&Source::new("mob", 20), [("nav.fix", fix)]);
        }
        n = n.wrapping_add(1);
        let mob = app.mob.alarm();
        if mob != last_mob || n.is_multiple_of(4) {
            app.bus
                .publish(&Source::new("mob", 20), [("alarm.mob", mob.clone())]);
            last_mob = mob;
        }
        if n.is_multiple_of(4) {
            publish_anchor(&app);
        }
    }
}

pub fn spawn(app: Onboard) {
    // Waypoint MOB: un processo a parte, ogni secondo (il file dei waypoint può essere lento).
    let w = app.clone();
    std::thread::Builder::new()
        .name("mob-wps".into())
        .spawn(move || {
            let mut last_err: Option<String> = None;
            loop {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sync_wps(&w)));
                let e = match r {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(_) => Some("errore interno".into()),
                };
                if e.is_some() && e != last_err {
                    tracing::warn!(
                        "waypoint MOB non riallineati: {}",
                        e.as_deref().unwrap_or("")
                    );
                }
                last_err = e;
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("processo dei waypoint MOB");
    // Il giro dell'allarme gira su un processo tutto suo (un server occupato o bloccato non lo
    // ferma) e si fa ripartire se si ferma per un errore.
    std::thread::Builder::new()
        .name("allarmi".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("runtime degli allarmi");
            rt.block_on(async move {
                loop {
                    let r = tokio::spawn(alarm_loop(app.clone())).await;
                    tracing::error!("giro degli allarmi fermo ({r:?}): riparte");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        })
        .expect("processo degli allarmi");
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: LatLon = LatLon {
        lat: 43.70,
        lon: 10.30,
    };

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nc-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn pt(pos: Option<LatLon>, t: u64) -> MobPoint {
        MobPoint {
            pos,
            fix_age_ms: pos.map(|_| 0),
            t,
            delay_ms: None,
            uncertain: false,
            src: None,
            alt: None,
            alt_age_ms: None,
            alt_src: None,
            sim: false,
        }
    }

    /// Aspetta che il processo di scrittura abbia scritto `seq` (al massimo 3 s).
    fn wait(s: &MobStore, seq: Option<u64>) -> bool {
        let Some(seq) = seq else { return true };
        for _ in 0..300 {
            if s.written(seq) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn press(s: &MobStore, p: &MobPoint, id: &str) -> (Mob, Press) {
        let (m, k, seq) = s.press(p.clone(), "MOB", id, false);
        assert!(wait(s, seq) && s.saved(id));
        (m.unwrap(), k)
    }

    fn close(s: &MobStore, ids: &[&str]) -> Result<(), Refused> {
        match s.close(&self::ids(ids), &s.rev(), None)? {
            Closing::Queued(q) => {
                assert!(until(|| s.close_status(q) != CloseStatus::Waiting));
                assert_eq!(s.close_status(q), CloseStatus::Done);
            }
            Closing::MemoryOnly | Closing::AlreadyClosed => {}
        }
        Ok(())
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn link(s: &MobStore, id: &str, same: Option<&str>) {
        s.link(id, same, &s.rev(), None).unwrap();
        // si aspetta che la coda sia vuota
        for _ in 0..300 {
            if !s.alarm()["unsaved"].as_bool().unwrap_or(false)
                && s.st.lock().unwrap().queue.is_empty()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("collegamento non scritto");
    }

    const FAR: LatLon = LatLon {
        lat: 43.8,
        lon: 10.3,
    };
    const A: &str = "aaaaaaaa";
    const B: &str = "bbbbbbbb";
    const C: &str = "cccccccc";

    #[test]
    fn crc_is_standard() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    fn wp(id: &str, name: &str, pos: LatLon, t: u64, dest: bool) -> MobWp {
        MobWp {
            id: id.into(),
            name: name.into(),
            pos,
            t,
            dest,
        }
    }

    #[test]
    fn mob_waypoints() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        // prima pressione che lo permette: waypoint e destinazione, una volta sola
        let open = vec![wp(A, "MOB", P, 1, true)];
        assert!(sync_mob_wps(&mut ud, &open, &[]));
        assert_eq!(ud["wps"].as_array().unwrap().len(), 2);
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        // a bordo si sceglie un'altra destinazione: il riallineamento non la cambia più
        ud["dest"] = json!(3);
        assert!(!sync_mob_wps(&mut ud, &open, &[]));
        assert_eq!(ud["dest"], json!(3));
        // già presente: add_mob non fa doppioni e non tocca la destinazione
        assert!(add_mob(&mut ud, P, 1000, "MOB", A, true).is_none());
        assert_eq!(ud["dest"], json!(3));
        // seconda pressione: si aggiunge, la destinazione non cambia
        let open = vec![wp(A, "MOB", P, 1, true), wp(B, "MOB (2)", FAR, 2, false)];
        assert!(sync_mob_wps(&mut ud, &open, &[]));
        assert_eq!(ud["wps"].as_array().unwrap().len(), 3);
        assert_eq!(ud["dest"], json!(3));
        // il waypoint di B tolto a mano non ricompare
        ud["wps"]
            .as_array_mut()
            .unwrap()
            .retain(|w| w["mobId"] != B);
        assert!(!sync_mob_wps(&mut ud, &open, &[]));
        assert_eq!(ud["wps"].as_array().unwrap().len(), 2);
        // chiusa A: via il suo punto (e la destinazione, se era quella)
        ud["dest"] = json!(4);
        assert!(sync_mob_wps(&mut ud, &open[1..], &ids(&[A])));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert_eq!(ud["mobWpDone"], json!([B]));
        // waypoint già fatto da una versione precedente (senza mobWpDone): non cambia la destinazione
        let mut old = json!({ "wps": [{ "id": 7, "name": "MOB", "lat": 43.7, "lon": 10.3,
                                         "mob": true, "mobId": C }], "dest": null });
        assert!(sync_mob_wps(&mut old, &[wp(C, "MOB", P, 1, true)], &[]));
        assert!(old["dest"].is_null());
        assert_eq!(old["wps"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn persons_are_separate_and_choices_can_change() {
        let d = tmpdir("persons");
        let s = MobStore::new(Some(&d));
        assert_eq!(press(&s, &pt(Some(P), 1), A).1, Press::First);
        assert_eq!(press(&s, &pt(Some(FAR), 2), B).1, Press::Another);
        let m = s.get().unwrap();
        assert_eq!(m.presses[1].1, Person::Pending);
        // con una pressione da decidere non si chiude niente (nemmeno con tutti gli id)
        assert_eq!(close(&s, &[A, B]), Err(Refused::Undecided));
        assert_eq!(press(&s, &pt(Some(FAR), 2), B).1, Press::Repeated);
        // stessa persona: una persona, due pressioni; si può correggere
        link(&s, B, Some(A));
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        link(&s, B, None);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        // la prima non si collega a niente
        assert_eq!(s.link(A, None, &s.rev(), None), Err(Refused::NotPersons));
        // chiusa solo la persona B: A resta, con il suo primo punto
        // chiusa solo la persona A: resta B, che diventa il MOB in corso
        close(&s, &[A]).unwrap();
        let m = s.get().unwrap();
        assert_eq!(m.ids(), ids(&[B]));
        assert_eq!(m.first().id, B);
        // riavvio: lo stesso stato
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.get().unwrap().ids(), ids(&[B]));
        assert!(!s2.unknown());
        // una ripetizione di A dopo la chiusura non la riapre
        let (_, k, _) = s2.press(pt(Some(P), 1), "MOB", A, false);
        assert_eq!(k, Press::AlreadyClosed);
        assert!(s2.saved(A));
        close(&s2, &[B]).unwrap();
        assert!(s2.get().is_none());
    }

    #[test]
    fn close_needs_whole_persons_and_current_version() {
        let s = MobStore::new(Some(&tmpdir("seen")));
        press(&s, &pt(Some(P), 1), A);
        press(&s, &pt(Some(P), 2), B);
        link(&s, B, Some(A));
        let rev = s.rev();
        // metà persona: no
        assert_eq!(s.close(&ids(&[A]), &rev, None), Err(Refused::NotPersons));
        // versione vecchia (una scelta o una pressione nel frattempo): no
        press(&s, &pt(Some(P), 3), C);
        link(&s, C, None);
        assert_eq!(s.close(&ids(&[A, B]), &rev, None), Err(Refused::Changed));
        close(&s, &[A, B]).unwrap();
        assert_eq!(s.get().unwrap().ids(), ids(&[C]));
        // ripetuta (anche dopo un riavvio): già chiusa, stesso esito
        assert_eq!(close(&s, &[A]), Ok(()));
        assert_eq!(
            MobStore::new(Some(
                &s.path.clone().unwrap().parent().unwrap().to_path_buf()
            ))
            .close(&ids(&[A, B]), "vecchia", None),
            Ok(Closing::AlreadyClosed)
        );
    }

    fn until(f: impl Fn() -> bool) -> bool {
        for _ in 0..300 {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Coda vuota (tutto scritto) con il registro in pausa.
    fn flush(s: &MobStore) {
        for _ in 0..10 {
            assert!(s.step());
        }
        assert!(lk(&s.st).queue.is_empty());
    }

    fn log_without(d: &Path, kind: &str) -> PathBuf {
        // Copia del registro senza le righe di un tipo: come se il blackout fosse arrivato prima.
        let d2 = PathBuf::from(format!("{}-senza-{kind}", d.display()));
        let _ = std::fs::remove_dir_all(&d2);
        std::fs::create_dir_all(&d2).unwrap();
        let text: String = log_lines(d)
            .into_iter()
            .filter(|l| !l.contains(&format!("\"ev\":\"{kind}\"")))
            .map(|l| format!("\n{l}\n"))
            .collect();
        std::fs::write(d2.join("mob-log.jsonl"), text).unwrap();
        d2
    }

    fn two_as_one(name: &str) -> (PathBuf, Arc<MobStore>) {
        let d = tmpdir(name);
        let s = MobStore::paused(&d);
        s.press(pt(Some(P), 1), "MOB", A, false);
        s.press(pt(Some(FAR), 2), "MOB", B, false);
        flush(&s);
        s.link(B, Some(A), &s.rev(), None).unwrap();
        flush(&s);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        (d, s)
    }

    #[test]
    fn a_correction_stops_a_requested_close() {
        // Correzione mentre la richiesta di chiusura è in scrittura: nessuna conferma, mai.
        let (d, s) = two_as_one("req");
        let Ok(Closing::Queued(q)) = s.close(&ids(&[A, B]), &s.rev(), None) else {
            panic!()
        };
        let batch = s.take_batch(false); // richiesta "in scrittura"
        s.link(B, None, &s.rev(), None).unwrap();
        assert_eq!(s.close_status(q), CloseStatus::Cancelled);
        let r = s.write_lines(&d.join("mob-log.jsonl"), &batch, &mut false);
        s.finish(&batch, r, false);
        flush(&s);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        assert!(!log_lines(&d).iter().any(|l| l.contains("\"ev\":\"close\"")));
        // blackout prima che la correzione fosse su disco: la richiesta da sola non chiude
        let s2 = MobStore::new(Some(&log_without(&d, "link")));
        assert_eq!(s2.get().unwrap().ids(), ids(&[A, B]));
        let s3 = MobStore::new(Some(&d));
        assert_eq!(s3.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        assert!(!s3.unknown());
    }

    #[test]
    fn a_correction_before_the_confirmation_is_written() {
        // Richiesta scritta, conferma in coda ma non ancora tentata: tolta, nessuna riga manca.
        let (d, s) = two_as_one("commit");
        let Ok(Closing::Queued(q)) = s.close(&ids(&[A, B]), &s.rev(), None) else {
            panic!()
        };
        assert!(s.step()); // richiesta su disco, conferma in coda
        assert_eq!(s.close_status(q), CloseStatus::Waiting);
        s.link(B, None, &s.rev(), None).unwrap();
        assert_eq!(s.close_status(q), CloseStatus::Cancelled);
        flush(&s);
        assert_eq!(s.get().unwrap().groups.len(), 2);
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.get().unwrap().groups.len(), 2);
        assert!(!s2.unknown(), "{}", s2.alarm());
        // conferma già tentata (forse su disco): la correzione arriva tardi, la si rifiuta
        let Ok(Closing::Queued(q)) = s.close(&ids(&[B]), &s.rev(), None) else {
            panic!()
        };
        assert!(s.step());
        // conferma già tentata (forse su disco): la correzione vale lo stesso, l'allarme resta e
        // appena la conferma è scritta si scrive la riapertura
        let batch = s.take_batch(false);
        assert_eq!(s.link(B, Some(A), &s.rev(), None), Ok(Linked::Reopening));
        assert_eq!(s.alarm()["reopening"], json!([B]));
        let r = s.write_lines(&d.join("mob-log.jsonl"), &batch, &mut false);
        s.finish(&batch, r, false);
        assert_eq!(s.close_status(q), CloseStatus::Cancelled);
        assert_eq!(s.get().unwrap().ids(), ids(&[A, B]));
        // un'altra chiusura delle stesse pressioni aspetta la riapertura
        assert_eq!(
            s.close(&ids(&[A, B]), &s.rev(), None),
            Err(Refused::Undecided)
        );
        flush(&s);
        assert_eq!(s.alarm()["reopening"], json!([]));
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.get().unwrap().groups, vec![ids(&[A, B])]);
        assert!(!s2.unknown(), "{}", s2.alarm());
        // riapertura persa (blackout) ma scelta scritta dopo la chiusura: la chiusura era stata
        // fermata, B torna aperta
        let s3 = MobStore::new(Some(&log_without(&d, "reopen")));
        assert_eq!(s3.get().unwrap().ids(), ids(&[A, B]));
    }

    /// Chiusura di A+B (una persona) con la conferma tentata e fallita, poi "B altra persona".
    fn objected(name: &str) -> (PathBuf, Arc<MobStore>) {
        let (d, s) = two_as_one(name);
        s.close(&ids(&[A, B]), &s.rev(), None).unwrap();
        assert!(s.step()); // richiesta su disco
        s.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!s.step()); // conferma tentata, non riuscita
        assert_eq!(s.link(B, None, &s.rev(), None), Ok(Linked::Reopening));
        let kinds: Vec<String> = lk(&s.st)
            .queue
            .iter()
            .map(|q| q.ev["ev"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["close", "reopen", "link"]);
        s.fail.store(false, std::sync::atomic::Ordering::Relaxed);
        (d, s)
    }

    #[test]
    fn the_reopen_is_written_with_the_close() {
        let (d, s) = objected("reopen1");
        flush(&s);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        // arresto dopo conferma e scelta ma senza riapertura: la scelta dopo la chiusura basta
        let s2 = MobStore::new(Some(&log_without(&d, "reopen")));
        assert_eq!(s2.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        // arresto dopo la sola conferma (né riapertura né scelta): chiuse (lo schermo l'aveva detto)
        let d3 = log_without(&log_without(&d, "reopen"), "link");
        assert!(MobStore::new(Some(&d3)).get().is_none());
    }

    #[test]
    fn a_damaged_reopen_keeps_the_presses_open() {
        let (d, s) = objected("reopen2");
        flush(&s);
        let log = d.join("mob-log.jsonl");
        let text = std::fs::read_to_string(&log).unwrap();
        let bad: String = text
            .lines()
            .map(|l| {
                if l.contains("\"ev\":\"reopen\"")
                    || l.contains("\"ev\":\"link\",\"id\":\"bbbbbbbb\",\"other\"")
                {
                    l.replacen(|c: char| c.is_ascii_hexdigit(), "z", 1)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&log, bad).unwrap();
        let s2 = MobStore::new(Some(&d));
        assert!(s2.unknown());
        assert_eq!(s2.get().unwrap().ids(), ids(&[A, B]));
        // lo schermo sa che sono riaperte per prudenza
        assert_eq!(s2.alarm()["prudentReopen"], json!([A, B]));
        // una scelta nuova su una di loro: la riapertura è sicura, non più "per prudenza"
        assert_eq!(s2.link(B, None, &s2.rev(), None), Ok(Linked::Done));
        flush(&s2);
        assert_eq!(s2.alarm()["prudentReopen"], json!([]));
        let s3 = MobStore::new(Some(&d));
        assert_eq!(s3.alarm()["prudentReopen"], json!([]));
        assert_eq!(s3.get().unwrap().ids(), ids(&[A, B]));
        // e una chiusura nuova le chiude davvero (niente "riaperta per prudenza")
        assert!(matches!(
            s3.close(&ids(&[A]), &s3.rev(), None),
            Ok(Closing::Queued(_))
        ));
        flush(&s3);
        let s4 = MobStore::new(Some(&d));
        assert_eq!(s4.get().unwrap().ids(), ids(&[B]));
        assert_eq!(s4.alarm()["prudentReopen"], json!([]));
    }

    #[test]
    fn rereading_never_applies_a_stopped_close() {
        let (_d, s) = objected("reopen3");
        assert!(s.step()); // conferma (e riapertura, scelta) scritte
        // stato forzato: registro da rileggere con la conferma già nel file
        let (_d2, s) = objected("reopen4");
        let batch = s.take_batch(false);
        let r = s.write_lines(&_d2.join("mob-log.jsonl"), &batch, &mut false);
        assert!(r.is_ok()); // tutto nel file, ma non ancora confermato
        lk(&s.st).read_error = true;
        s.retry_read();
        assert_eq!(s.get().unwrap().ids(), ids(&[A, B]));
        s.finish(&batch, Ok(()), false);
        assert_eq!(s.get().unwrap().ids(), ids(&[A, B]));
    }

    #[test]
    fn a_failed_write_never_reuses_a_line_number() {
        // La richiesta arriva nel file ma il sync fallisce: resta col suo numero; la correzione
        // ne prende uno nuovo. Dopo il riavvio: due persone, nessuna riga doppia.
        let (d, s) = two_as_one("partial");
        s.close(&ids(&[A, B]), &s.rev(), None).unwrap();
        s.fail_after
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!s.step());
        s.fail_after
            .store(false, std::sync::atomic::Ordering::Relaxed);
        s.link(B, None, &s.rev(), None).unwrap();
        flush(&s);
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        assert!(!s2.unknown(), "{}", s2.alarm());
        // stessa cosa con la conferma: scritta ma "non riuscita": la correzione è rifiutata
        // (la conferma potrebbe essere su disco) e la chiusura vale quando il disco lo conferma
        s.close(&ids(&[B]), &s.rev(), None).unwrap();
        assert!(s.step());
        s.fail_after
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!s.step());
        assert_eq!(s.link(B, Some(A), &s.rev(), None), Ok(Linked::Reopening));
        // il disco resta in errore: l'allarme non sparisce mai
        for _ in 0..3 {
            assert!(!s.step());
            assert_eq!(s.get().unwrap().ids(), ids(&[A, B]));
        }
        s.fail_after
            .store(false, std::sync::atomic::Ordering::Relaxed);
        flush(&s);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        let s3 = MobStore::new(Some(&d));
        assert_eq!(s3.get().unwrap().groups, vec![ids(&[A, B])]);
        assert!(!s3.unknown(), "{}", s3.alarm());
    }

    #[test]
    fn rereading_keeps_what_is_being_written() {
        let d = tmpdir("reread");
        std::fs::create_dir_all(d.join("mob-log.jsonl")).unwrap();
        let s = MobStore::paused(&d);
        assert!(s.unknown());
        s.press(pt(Some(P), 1), "MOB", A, false);
        s.press(pt(Some(FAR), 2), "MOB", B, false);
        std::fs::remove_dir(d.join("mob-log.jsonl")).unwrap();
        flush(&s);
        s.link(B, None, &s.rev(), None).unwrap();
        flush(&s);
        let Ok(Closing::Queued(q)) = s.close(&ids(&[B]), &s.rev(), None) else {
            panic!()
        };
        let batch = s.take_batch(false);
        // la rilettura (riuscita) non perde la richiesta in scrittura né il suo stato
        s.retry_read();
        s.link(B, Some(A), &s.rev(), None).unwrap();
        assert_eq!(s.close_status(q), CloseStatus::Cancelled);
        let r = s.write_lines(&d.join("mob-log.jsonl"), &batch, &mut false);
        s.finish(&batch, r, false);
        flush(&s);
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.get().unwrap().groups, vec![ids(&[A, B])]);
    }

    #[test]
    fn an_older_choice_never_overrides_a_newer_one() {
        let d = tmpdir("order");
        let s = MobStore::paused(&d);
        s.press(pt(Some(P), 1), "MOB", A, false);
        s.press(pt(Some(FAR), 2), "MOB", B, false);
        flush(&s);
        let r0 = s.rev();
        s.link(B, Some(A), &r0, None).unwrap();
        // stessa versione vista da un altro schermo: rifiutata (la scelta in attesa la cambia)
        assert_eq!(s.link(B, None, &r0, None), Err(Refused::Changed));
        // correzione sulla versione nuova: vale l'ultima, anche quando la prima arriva su disco
        s.link(B, None, &s.rev(), None).unwrap();
        assert!(s.step());
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A]), ids(&[B])]);
        assert_eq!(
            MobStore::new(Some(&d)).get().unwrap().groups,
            vec![ids(&[A]), ids(&[B])]
        );
        // la stessa scelta ripetuta dopo un riavvio (risposta persa): stesso esito, non "cambiato"
        let s2 = MobStore::new(Some(&d));
        assert_eq!(s2.link(B, None, &r0, None), Ok(Linked::Done));
    }

    #[test]
    fn same_op_same_result() {
        let s = MobStore::paused(&tmpdir("op"));
        s.press(pt(Some(P), 1), "MOB", A, false);
        s.press(pt(Some(FAR), 2), "MOB", B, false);
        flush(&s);
        let r = s.rev();
        s.link(B, None, &r, Some("op-00000001")).unwrap();
        assert_eq!(s.link(B, None, &r, Some("op-00000001")), Ok(Linked::Done));
        // stesso id per un'altra richiesta: non vale come ripetizione
        assert_eq!(
            s.link(B, Some(A), &r, Some("op-00000001")),
            Err(Refused::Changed)
        );
        flush(&s);
        let r = s.rev();
        let c1 = s.close(&ids(&[B]), &r, Some("op-00000002")).unwrap();
        let c2 = s.close(&ids(&[B]), &r, Some("op-00000002")).unwrap();
        assert_eq!(c1, c2);
    }

    #[test]
    fn without_data_dir_choices_and_closes_work_in_memory() {
        let s = MobStore::new(None);
        s.press(pt(Some(P), 1), "MOB", A, false);
        s.press(pt(Some(FAR), 2), "MOB", B, false);
        s.link(B, None, &s.rev(), None).unwrap();
        assert_eq!(s.get().unwrap().groups.len(), 2);
        s.link(B, Some(A), &s.rev(), None).unwrap();
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        assert_eq!(
            s.close(&ids(&[A, B]), &s.rev(), None),
            Ok(Closing::MemoryOnly)
        );
        assert!(s.get().is_none());
    }

    #[test]
    fn an_internal_error_does_not_stop_the_alarm() {
        let s = MobStore::new(None);
        s.press(pt(Some(P), 1), "MOB", A, false);
        let s2 = s.clone();
        let _ = std::thread::spawn(move || {
            let _g = s2.st.lock().unwrap();
            panic!("errore interno (prova)");
        })
        .join();
        assert!(s.st.is_poisoned());
        assert_eq!(s.alarm()["ids"], json!([A]));
        s.press(pt(Some(P), 2), "MOB", B, false);
        assert_eq!(s.get().unwrap().ids(), ids(&[A, B]));
    }

    #[test]
    fn anchor_reads_never_wait_for_the_disk() {
        let a = AnchorStore::new(Some(&tmpdir("anchorlock")));
        let _w = a.writing.lock().unwrap(); // una scrittura "ferma"
        let t0 = Instant::now();
        assert!(a.get().is_none() && !a.unknown());
        let _ = a.down_for_ms();
        assert!(t0.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn late_waypoints_and_restarts_never_set_the_destination() {
        let d = tmpdir("wpdest");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), A);
        // destinazione permessa solo alla pressione: qui non lo era
        assert!(!s.wp_view().0[0].dest);
        let (_, _, q) =
            MobStore::new(Some(&tmpdir("wpdest2"))).press(pt(Some(P), 1), "MOB", A, true);
        assert!(q.is_some());
        let s2 = MobStore::new(Some(&d));
        // dopo un riavvio non si sa quando è stata premuta: mai destinazione
        assert!(!s2.wp_view().0[0].dest);
        let s3 = MobStore::new(Some(&tmpdir("wpdest3")));
        s3.press(pt(Some(P), 1), "MOB", A, true);
        assert!(s3.wp_view().0[0].dest);
        lk(&s3.st).presses[0].pressed_at = Instant::now().checked_sub(Duration::from_secs(120));
        assert!(!s3.wp_view().0[0].dest);
    }

    #[test]
    fn saves_from_other_apps_keep_mob_fields() {
        use crate::navplotter_api::keep_core_fields;
        let cur = json!({ "wps": [{ "id": 1, "name": "MOB", "mob": true, "mobId": A, "lat": 1.0, "lon": 1.0 }],
                          "mobWpDone": [A, B] });
        // la plancia (con rev) toglie il waypoint MOB: resta tolto, la lista si unisce
        let mut n = json!({ "wps": [], "mobWpDone": null, "rev": 3 });
        keep_core_fields(&cur, &mut n, true);
        assert_eq!(n["mobWpDone"], json!([A, B]));
        assert_eq!(n["wps"], json!([]));
        let mut n = json!({ "wps": [], "mobWpDone": [B] });
        keep_core_fields(&cur, &mut n, true);
        assert_eq!(n["mobWpDone"], json!([B, A]));
        // un'app vecchia (senza rev) che non conosce i MOB: il waypoint MOB resta
        let mut n =
            json!({ "wps": [{ "id": 1, "name": "Porto", "lat": 2.0, "lon": 2.0 }], "nextId": 2 });
        keep_core_fields(&cur, &mut n, false);
        let wps = n["wps"].as_array().unwrap();
        assert_eq!(wps.len(), 2);
        assert_eq!(wps[1]["mobId"], json!(A));
        assert_ne!(wps[1]["id"], wps[0]["id"]);
    }

    #[test]
    fn old_apps_never_change_mob_waypoints_and_next_id_stays_ahead() {
        use crate::navplotter_api::keep_core_fields;
        // il waypoint MOB tolto dalla plancia non torna da una copia vecchia di un'app senza rev
        let cur = json!({ "wps": [{ "id": 1, "name": "Porto" }], "mobWpDone": [A], "nextId": 2 });
        let mut n = json!({ "wps": [{ "id": 1, "name": "Porto" },
                                    { "id": 5, "name": "MOB", "mob": true, "mobId": A }], "nextId": 2 });
        keep_core_fields(&cur, &mut n, false);
        assert_eq!(n["wps"].as_array().unwrap().len(), 1);
        // id più alto 5: nextId almeno 6
        let mut n = json!({ "wps": [{ "id": 5, "name": "X" }], "nextId": 2 });
        keep_core_fields(&cur, &mut n, true);
        assert_eq!(n["nextId"], json!(6));
    }

    #[test]
    fn stripped_copies_of_mob_waypoints_are_not_duplicated() {
        use crate::navplotter_api::keep_core_fields;
        let cur = json!({ "wps": [{ "id": 4, "name": "MOB", "lat": 43.7, "lon": 10.3, "mob": true, "mobId": A }] });
        let mut n = json!({ "wps": [{ "id": 4, "name": "MOB", "lat": 43.7, "lon": 10.3 }] });
        for _ in 0..3 {
            keep_core_fields(&cur, &mut n, false);
            let c = n.clone();
            n = c;
        }
        let wps = n["wps"].as_array().unwrap();
        assert_eq!(wps.len(), 1);
        assert_eq!(wps[0]["mobId"], json!(A));
    }

    #[tokio::test]
    async fn the_same_press_twice_gives_the_same_first() {
        let app = Onboard {
            bus: Arc::new(Bus::new(Default::default())),
            userdata: UserStore::new(None),
            anchor: AnchorStore::new(None),
            mob: MobStore::new(None),
            pos: Default::default(),
        };
        let body = json!({ "id": A, "pressedAgoMs": 0, "lat": 43.7, "lon": 10.3, "fixAgeMs": 0 });
        let r1 = press_mob(&app, body.clone()).await;
        let r2 = press_mob(&app, body).await;
        assert_eq!(
            (r1["first"].clone(), r2["first"].clone()),
            (json!(true), json!(true))
        );
        assert_eq!(r2["repeated"], json!(true));
        // una seconda pressione (altro id) non è la prima, nemmeno ripetuta
        let b2 = json!({ "id": B, "pressedAgoMs": 0 });
        let r3 = press_mob(&app, b2.clone()).await;
        let r4 = press_mob(&app, b2).await;
        assert_eq!(
            (r3["first"].clone(), r4["first"].clone()),
            (json!(false), json!(false))
        );
    }

    #[test]
    fn writing_a_press_does_not_change_the_version() {
        let s = MobStore::paused(&tmpdir("revpress"));
        s.press(pt(Some(P), 1), "MOB", A, false);
        let r = s.rev();
        flush(&s);
        assert_eq!(s.rev(), r);
        s.close(&ids(&[A]), &r, None).unwrap();
        let r = s.rev();
        assert!(s.step()); // richiesta scritta: la versione non cambia
        assert_eq!(s.rev(), r);
    }

    // Il blocco tenuto mentre si aspetta è voluto: simula un disco lento.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anchor_commands_run_in_order_on_fresh_state() {
        let a = AnchorStore::new(Some(&tmpdir("anchorq")));
        a.set(Some(Anchor {
            pos: FAR,
            radius: 30.0,
            t: 1,
        }))
        .unwrap();
        let g = a.writing.lock().unwrap(); // il disco è lento
        let a1 = a.clone();
        let dropped = tokio::spawn(async move {
            a1.command(AnchorCmd::Drop {
                pos: P,
                radius: None,
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let a2 = a.clone();
        let radius = tokio::spawn(async move { a2.command(AnchorCmd::Radius(50.0)).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(a.saving());
        drop(g);
        dropped.await.unwrap().unwrap();
        radius.await.unwrap().unwrap();
        // il raggio si applica all'ancora nuova, non a quella vecchia
        let now = a.get().unwrap();
        assert_eq!((now.pos, now.radius), (P, 50.0));
        assert!(!a.saving());
    }

    #[test]
    fn choices_need_the_current_version_and_same_waits_for_disk() {
        let d = tmpdir("linkrev");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), A);
        let old = s.rev();
        press(&s, &pt(Some(FAR), 2), B);
        // versione vista prima della seconda pressione: rifiutata
        assert_eq!(s.link(B, Some(A), &old, None), Err(Refused::Changed));
        // versione di un altro avvio del core: rifiutata
        let other = format!("altro:{}", s.get().unwrap().rev);
        assert_eq!(s.link(B, Some(A), &other, None), Err(Refused::Changed));
        // "stessa persona" vale solo da scritta: fino ad allora due persone possibili
        let g = s.stall.lock().unwrap();
        s.link(B, Some(A), &s.rev(), None).unwrap();
        assert_eq!(s.get().unwrap().presses[1].1, Person::Pending);
        assert_eq!(s.alarm()["linking"], json!([B]));
        assert_eq!(
            s.close(&ids(&[A, B]), &s.rev(), None),
            Err(Refused::Undecided)
        );
        drop(g);
        assert!(until(|| s.st.lock().unwrap().queue.is_empty()));
        assert_eq!(s.get().unwrap().groups, vec![ids(&[A, B])]);
        assert_eq!(s.alarm()["linking"], json!([]));
    }

    #[test]
    fn a_bad_line_undoes_earlier_same_person_choices() {
        let d = tmpdir("distrust");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), A);
        press(&s, &pt(Some(FAR), 2), B);
        link(&s, B, Some(A));
        let log = d.join("mob-log.jsonl");
        let mut b = std::fs::read(&log).unwrap();
        b.extend_from_slice(b"\n00000000 {\"rovinata\":1}\n");
        std::fs::write(&log, &b).unwrap();
        // la riga rovinata poteva essere una correzione: B torna da decidere (persona possibile)
        let s2 = MobStore::new(Some(&d));
        assert!(s2.unknown());
        assert_eq!(s2.get().unwrap().presses[1].1, Person::Pending);
        // anche dopo la conferma dell'avviso: la scelta va rifatta
        let lines: Vec<u64> = serde_json::from_value(s2.alarm()["damaged"].clone()).unwrap();
        assert!(wait(&s2, s2.ack(&lines, false)));
        assert!(!s2.unknown());
        assert_eq!(s2.get().unwrap().presses[1].1, Person::Pending);
        link(&s2, B, Some(A));
        assert_eq!(s2.get().unwrap().groups, vec![ids(&[A, B])]);
    }

    #[test]
    fn acking_an_unreadable_log_keeps_reading_it() {
        let d = tmpdir("ackread");
        std::fs::create_dir_all(d.join("mob-log.jsonl")).unwrap();
        let s = MobStore::paused(&d);
        assert!(s.unknown());
        assert_eq!(s.alarm()["readError"], json!(true));
        // l'avviso visto e confermato: silenziato, ma il core continua a riprovare
        assert_eq!(s.ack(&[], true), None);
        assert!(!s.unknown());
        assert!(s.alarm().is_null());
        std::fs::remove_dir(d.join("mob-log.jsonl")).unwrap();
        let ev = json!({ "v": 1, "ep": "x", "seq": 1, "ev": "press", "id": "oldmob-01", "name": "MOB", "t": 5 });
        std::fs::write(
            d.join("mob-log.jsonl"),
            format!("{}\n", signed(&ev.to_string())),
        )
        .unwrap();
        s.retry_read();
        assert_eq!(s.get().unwrap().ids(), ids(&["oldmob-01"]));
        assert!(s.unknown());
    }

    #[test]
    fn slow_disk_never_delays_the_alarm() {
        let d = tmpdir("stall");
        let s = MobStore::new(Some(&d));
        let g = s.stall.lock().unwrap(); // il disco "non risponde"
        let t0 = Instant::now();
        let (m, k, seq) = s.press(pt(Some(P), 1), "MOB", A, false);
        assert!(m.is_some() && k == Press::First);
        // tutto subito: stato, allarme, nessun "salvato"
        assert!(s.get().is_some());
        assert_eq!(s.alarm()["unsaved"], json!(true));
        assert!(!s.saved(A));
        assert!(t0.elapsed() < Duration::from_millis(200));
        // una chiusura con il disco fermo resta in corso: l'allarme resta
        let Ok(Closing::Queued(cseq)) = s.close(&ids(&[A]), &s.rev(), None) else {
            panic!("chiusura non in coda")
        };
        assert!(s.get().is_some());
        assert_eq!(s.alarm()["closing"], json!([A]));
        drop(g); // il disco riparte: scritti in ordine, la chiusura vale da scritta
        assert!(wait(&s, seq));
        assert!(until(|| s.close_status(cseq) == CloseStatus::Done));
        assert!(s.get().is_none());
    }

    #[test]
    fn disk_errors_never_lose_or_close() {
        let d = tmpdir("disk");
        let s = MobStore::new(Some(&d));
        s.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        let (m, _, seq) = s.press(pt(Some(P), 1), "MOB", A, false);
        assert!(m.is_some());
        assert!(!wait(&s, seq) && !s.saved(A));
        s.close(&ids(&[A]), &s.rev(), None).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(s.get().is_some(), "chiusura non su disco: il MOB resta");
        // il disco torna: prima la pressione, poi la chiusura
        s.fail.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(wait(&s, seq));
        for _ in 0..300 {
            if s.get().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(s.get().is_none());
        assert!(MobStore::new(Some(&d)).get().is_none());
    }

    #[test]
    fn no_data_dir_is_never_saved() {
        let s = MobStore::new(None);
        let (_, _, seq) = s.press(pt(None, 1), "MOB", A, false);
        assert!(seq.is_none());
        assert!(!s.saved(A));
        assert_eq!(s.alarm()["noDisk"], json!(true));
        assert_eq!(s.alarm()["unsaved"], json!(true));
        // si può comunque chiudere, solo in memoria, e lo si dice
        assert_eq!(s.close(&ids(&[A]), &s.rev(), None), Ok(Closing::MemoryOnly));
        assert!(s.get().is_none());
    }

    fn log_lines(d: &Path) -> Vec<String> {
        std::fs::read_to_string(d.join("mob-log.jsonl"))
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect()
    }

    fn signed(json: &str) -> String {
        format!("{:08x} {json}", crc32(json.as_bytes()))
    }

    #[test]
    fn bad_lines_are_unknown_and_never_used() {
        let d = tmpdir("crc");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), A);
        let good = log_lines(&d)[0].clone();
        let ep =
            serde_json::from_str::<Value>(good.split_once(' ').unwrap().1).unwrap()["ep"].clone();
        let log = d.join("mob-log.jsonl");
        let add = |l: &str| {
            let mut t = std::fs::read_to_string(&log).unwrap();
            t.push('\n');
            t.push_str(l);
            t.push('\n');
            std::fs::write(&log, t).unwrap();
        };
        // latitudine cambiata (checksum sbagliato): non vale, stato sconosciuto
        add(&good
            .replace("43.7", "40.7")
            .replace("\"seq\":1", "\"seq\":2")
            .replace(A, B));
        let s2 = MobStore::new(Some(&d));
        assert!(s2.unknown());
        assert_eq!(s2.get().unwrap().ids(), ids(&[A]));
        // evento sconosciuto, pressione senza id, coordinate impossibili: tutti non validi
        for j in [
            json!({ "v": 1, "ep": ep, "seq": 2, "ev": "boh" }),
            json!({ "v": 1, "ep": ep, "seq": 2, "ev": "press", "name": "MOB", "t": 1 }),
            json!({ "v": 1, "ep": ep, "seq": 2, "ev": "press", "id": C, "name": "MOB", "t": 1, "lat": 140.0, "lon": 10.0 }),
        ] {
            add(&signed(&j.to_string()));
        }
        // una riga mancante in mezzo (seq 2 non c'è, arriva la 3): valida ma segnalata
        add(&signed(&json!({ "v": 1, "ep": ep, "seq": 3, "ev": "press", "id": C, "name": "MOB", "t": 3, "lat": 43.0, "lon": 10.0 }).to_string()));
        // la stessa riga ripetuta (nuovo tentativo): non è un errore
        add(&good);
        let s3 = MobStore::new(Some(&d));
        let a = s3.alarm();
        assert_eq!(a["damaged"].as_array().unwrap().len(), 5, "{a}");
        assert_eq!(s3.get().unwrap().ids(), ids(&[A, C]));
        // confermate solo le righe mostrate; le altre restano
        let shown: Vec<u64> = a["damaged"].as_array().unwrap()[..4]
            .iter()
            .map(|n| n.as_u64().unwrap())
            .collect();
        assert!(wait(&s3, s3.ack(&shown, false)));
        assert!(s3.unknown());
        let all: Vec<u64> = a["damaged"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap())
            .collect();
        assert!(wait(&s3, s3.ack(&all, false)));
        assert!(!s3.unknown());
        assert!(!MobStore::new(Some(&d)).unknown());
    }

    #[test]
    fn torn_line_then_new_press() {
        let d = tmpdir("torn");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), A);
        let log = d.join("mob-log.jsonl");
        let mut b = std::fs::read(&log).unwrap();
        b.extend_from_slice(b"\n1234abcd {\"v\":1,\"ev\":\"press\",\"id\":\"bbbb");
        std::fs::write(&log, &b).unwrap();
        let s2 = MobStore::new(Some(&d));
        assert!(s2.unknown());
        press(&s2, &pt(Some(P), 2), C);
        let s3 = MobStore::new(Some(&d));
        assert_eq!(s3.get().unwrap().ids(), ids(&[A, C]));
        assert_eq!(s3.alarm()["damaged"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn unreadable_log_is_reread_by_itself() {
        let d = tmpdir("unread");
        std::fs::create_dir_all(d.join("mob-log.jsonl")).unwrap();
        let s = MobStore::paused(&d);
        assert!(s.unknown() && s.get().is_none());
        // torna leggibile con un MOB dentro: ricompare da solo, l'avviso resta da confermare
        std::fs::remove_dir(d.join("mob-log.jsonl")).unwrap();
        let ev = json!({ "v": 1, "ep": "x", "seq": 1, "ev": "press", "id": "oldmob-01", "name": "MOB", "t": 5 });
        std::fs::write(
            d.join("mob-log.jsonl"),
            format!("{}\n", signed(&ev.to_string())),
        )
        .unwrap();
        s.retry_read();
        assert_eq!(s.get().unwrap().ids(), ids(&["oldmob-01"]));
        assert!(s.unknown());
        assert_eq!(s.alarm()["damaged"], json!([0]));
        s.ack(&[0], false);
        flush(&s);
        assert!(!s.unknown());
    }

    #[test]
    fn ids_are_checked_and_stable() {
        assert!(valid_id("1d4aa8fd-ed6e-4e20-a996-ffe5f0a9ec61"));
        assert!(!valid_id("") && !valid_id("abc") && !valid_id(&"a".repeat(65)));
        assert!(!valid_id("aaaaaaaa\"x"));
        assert_eq!(press_id(Some("vecchio-1")), press_id(Some("vecchio-1")));
        assert_ne!(press_id(Some("vecchio-1")), press_id(Some("vecchio-2")));
        assert!(valid_id(&press_id(Some(&"x".repeat(200)))));
        assert_ne!(press_id(None), press_id(None));
    }

    #[test]
    fn position_checks() {
        let now = 1_000_000;
        let a = LatLon {
            lat: 10.0,
            lon: 10.0,
        };
        let b11 = LatLon {
            lat: 11.0,
            lon: 10.0,
        };
        let near = LatLon {
            lat: 10.0001,
            lon: 10.0,
        }; // ~11 m
        let far334 = LatLon {
            lat: 10.003,
            lon: 10.0,
        }; // ~334 m
        let req =
            json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300, "fixId": "x-1" });
        let found = |_: Option<&str>, _: LatLon, _: u64| Some((a, 300));
        // tutto concorda: certo
        let p = press_point(&req, |_| Some((a, 300)), found, now);
        assert_eq!(
            (p.pos, p.alt, p.uncertain, p.fix_age_ms),
            (Some(a), None, false, Some(300))
        );
        assert_eq!((p.t, p.src), (999_995, Some("schermo")));
        // il core ne ha una vicina e poco più recente: tenute entrambe, certo
        let p = press_point(&req, |_| Some((near, 100)), found, now);
        assert_eq!(
            (p.alt, p.alt_age_ms, p.alt_src, p.uncertain),
            (Some(near), Some(100), Some("core"), false)
        );
        // richiesta ferma (il core è già a 11): principale quella dello schermo, incerto
        let p = press_point(&req, |_| Some((b11, 100)), found, now);
        assert_eq!((p.pos, p.alt, p.uncertain), (Some(a), Some(b11), true));
        // schermo vecchio di 100 s, core 0,2 s a 334 m: principale resta quella dello schermo
        // (il core non la sostituisce mai), quella del core è la seconda; incerto
        let old = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 100_000 });
        let p = press_point(
            &old,
            |_| Some((far334, 200)),
            |_, _, _| Some((a, 100_000)),
            now,
        );
        assert_eq!(
            (p.pos, p.src, p.fix_age_ms),
            (Some(a), Some("schermo"), Some(100_000))
        );
        assert_eq!(
            (p.alt, p.alt_src, p.alt_age_ms, p.uncertain),
            (Some(far334), Some("core"), Some(200), true)
        );
        // richiesta partita 9 minuti dopo la pressione: lo schermo resta principale, anche se il
        // core aveva una posizione più recente
        let late = json!({ "pressedAgoMs": 540_000, "lat": 10.0, "lon": 10.0, "fixAgeMs": 60_000 });
        let p = press_point(
            &late,
            |_| Some((far334, 100)),
            |_, _, _| Some((a, 60_000)),
            now,
        );
        assert_eq!(
            (p.pos, p.src, p.alt, p.uncertain),
            (Some(a), Some("schermo"), Some(far334), true)
        );
        // lo schermo dice 0 ms, il core sa che quella posizione ha 10 minuti: vale 10 minuti, incerto
        let zero = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 0 });
        let p = press_point(
            &zero,
            |_| Some((a, 600_000)),
            |_, _, _| Some((a, 600_000)),
            now,
        );
        assert_eq!((p.fix_age_ms, p.uncertain), (Some(600_000), true));
        // posizione mai vista dal core: incerta
        assert!(press_point(&req, |_| None, |_, _, _| None, now).uncertain);
        // stessa posizione a meno di conversioni dei numeri: nessuna seconda posizione
        let tiny = LatLon {
            lat: 10.000_000_000_001,
            lon: 10.0,
        };
        let p = press_point(&req, |_| Some((tiny, 300)), found, now);
        assert_eq!((p.alt, p.uncertain), (None, false));
        // orologio non verificato: posizione dello schermo, incerta (mai quella del core al suo posto)
        let unv = json!({ "pressedAgoMs": -60000, "clockUnverified": true, "lat": 10.0, "lon": 10.0, "fixAgeMs": 100_000 });
        let p = press_point(
            &unv,
            |_| Some((far334, 100)),
            |_, _, _| Some((a, 100_000)),
            now,
        );
        assert!(p.pos == Some(a) && p.uncertain && p.alt == Some(far334));
        // senza posizione dello schermo: quella del core, incerta
        let p = press_point(
            &json!({ "pressedAgoMs": 6000 }),
            |_| Some((a, 900)),
            |_, _, _| None,
            now,
        );
        assert_eq!(
            (p.pos, p.src, p.uncertain, p.fix_age_ms),
            (Some(a), Some("core"), true, None)
        );
        assert!(
            press_point(
                &json!({ "pressedAgoMs": 6000 }),
                |_| None,
                |_, _, _| None,
                now
            )
            .pos
            .is_none()
        );
        // client vecchio: posizione del core adesso, certa
        let p = press_point(
            &json!({ "name": "MOB" }),
            |_| Some((b11, 100)),
            |_, _, _| None,
            now,
        );
        assert_eq!((p.pos, p.uncertain), (Some(b11), false));
    }

    #[test]
    fn simulated_positions_stay_marked() {
        let t = PosTracker::default();
        let now = Instant::now();
        let fix = |s: u64, sim| Fix {
            id: format!("b-{s}"),
            pos: LatLon { lat: 1.0, lon: 1.0 },
            seen: now - Duration::from_secs(s),
            sim,
            est: false,
        };
        t.hist
            .lock()
            .unwrap()
            .0
            .extend([fix(60, false), fix(30, true), fix(2, false)]);
        // prova finita da 30 s, posizione vera da 2 s: vera
        assert!(!t.sim_at(0));
        // pressione di 25 s fa: allora c'era la posizione simulata
        assert!(t.sim_at(25_000));
        // una posizione simulata pochi secondi fa (stop appena dato): ancora sospetta
        t.hist.lock().unwrap().0.push_back(fix(4, true));
        t.hist.lock().unwrap().0.push_back(fix(1, false));
        assert!(t.sim_at(0));
    }

    #[test]
    fn tracker_finds_by_id_and_not_after_press() {
        let t = PosTracker::default();
        let mut h = t.hist.lock().unwrap();
        let now = Instant::now();
        h.0.push_back(Fix {
            id: "b-1".into(),
            pos: LatLon { lat: 1.0, lon: 1.0 },
            seen: now - Duration::from_secs(20),
            sim: false,
            est: false,
        });
        h.0.push_back(Fix {
            id: "b-2".into(),
            pos: LatLon { lat: 2.0, lon: 2.0 },
            seen: now - Duration::from_secs(10),
            sim: false,
            est: false,
        });
        h.0.push_back(Fix {
            id: "b-3".into(),
            pos: LatLon { lat: 1.0, lon: 1.0 },
            seen: now - Duration::from_secs(1),
            sim: false,
            est: false,
        });
        drop(h);
        // per id
        let (_, age) = t
            .find(Some("b-1"), LatLon { lat: 9.0, lon: 9.0 }, 0)
            .unwrap();
        assert!((19_900..21_000).contains(&age));
        // per coordinate, solo prima della pressione (5 s fa): non la b-3 arrivata dopo
        let (_, age) = t.find(None, LatLon { lat: 1.0, lon: 1.0 }, 5000).unwrap();
        assert!((14_900..16_000).contains(&age), "{age}");
        assert!(
            t.find(Some("altro-avvio-1"), LatLon { lat: 1.0, lon: 1.0 }, 0)
                .is_none()
        );
    }

    #[test]
    fn unreadable_anchor_is_unknown() {
        let d = tmpdir("bad");
        std::fs::write(d.join("anchor.json"), "").unwrap();
        let a = AnchorStore::new(Some(&d));
        assert!(a.get().is_none() && a.unknown());
    }

    fn alarm(v: &[(&str, Value)]) -> Option<Value> {
        v.iter()
            .find(|(p, _)| *p == "alarm.anchor")
            .map(|(_, v)| v["reason"].clone())
            .filter(|r| !r.is_null())
    }
    fn get<'a>(v: &'a [(&str, Value)], k: &str) -> &'a Value {
        &v.iter().find(|(p, _)| *p == k).unwrap().1
    }

    #[test]
    fn anchor_alarm() {
        let a = Anchor {
            pos: P,
            radius: 40.0,
            t: 0,
        };
        let near = LatLon {
            lat: 43.7002,
            lon: 10.30,
        }; // ~22 m
        let far = LatLon {
            lat: 43.7005,
            lon: 10.30,
        }; // ~56 m
        let long = 3_600_000;
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 500)), long)),
            None
        );
        assert_eq!(
            get(
                &anchor_values(Some(a), Some((near, 500)), long),
                "anchor.gps"
            ),
            "ok"
        );
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((far, 500)), long)),
            Some(json!("drag"))
        );
        // posizione persa da 10 s: controllo non disponibile subito, allarme non ancora
        let v = anchor_values(Some(a), Some((near, 10_000)), long);
        assert_eq!(get(&v, "anchor.gps"), "lost");
        assert_eq!(alarm(&v), None);
        // da 40 s: allarme
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 40_000)), long)),
            Some(json!("gps"))
        );
        // dopo un riavvio senza GPS: 30 s di attesa, poi allarme
        assert_eq!(alarm(&anchor_values(Some(a), None, 5_000)), None);
        assert_eq!(
            alarm(&anchor_values(Some(a), None, 31_000)),
            Some(json!("gps"))
        );
        assert_eq!(alarm(&anchor_values(None, None, long)), None);
    }

    #[test]
    fn anchor_persists() {
        let d = tmpdir("anchor");
        let s = AnchorStore::new(Some(&d));
        let a = Anchor {
            pos: P,
            radius: 30.0,
            t: 9,
        };
        s.set(Some(a)).unwrap();
        assert_eq!(AnchorStore::new(Some(&d)).get(), Some(a));
        s.set(None).unwrap();
        assert_eq!(AnchorStore::new(Some(&d)).get(), None);
    }
}
