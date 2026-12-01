//! Sicurezza a bordo: uomo a mare (MOB) e allarme d'ancora, gestiti dal core così l'allarme
//! resta attivo anche se lo schermo si ricarica e tutti gli schermi vedono la stessa cosa.
//!
//! - MOB: `POST /api/v1/mob` accende l'allarme **sempre**, anche senza GPS: lo stato sta in
//!   `<data_dir>/mob-log.jsonl`, separato dai waypoint, e si spegne solo con `POST /api/v1/mob/clear`
//!   che elenca le pressioni viste (una persona segnalata nel frattempo non si chiude). Lo stato
//!   è un registro a sola aggiunta (`mob-log.jsonl`, vedi sotto).
//!   Il primo punto non cambia più: altre pressioni si aggiungono come punti in più. Se c'è una
//!   posizione, il punto diventa anche waypoint di destinazione (comodo per tornarci).
//!   `alarm.mob` = `{name, t, lat, lon, fixAgeMs, presses, others, ids, unsaved, unknown}` ogni secondo.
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
fn remove(p: &Path) -> std::io::Result<()> {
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
        let mut g = self.hist.lock().unwrap();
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
        let fix = Fix {
            id: format!("{}-{}", self.boot, n),
            pos: LatLon { lat, lon },
            seen: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
        };
        let v = json!({ "id": fix.id, "lat": lat, "lon": lon });
        h.push_back(fix);
        while h.front().is_some_and(|f| f.seen.elapsed() > HISTORY) {
            h.pop_front();
        }
        Some(v)
    }

    /// Ultima posizione e la sua età in ms.
    pub fn get(&self) -> Option<(LatLon, u64)> {
        self.at(0)
    }

    /// Dov'era la barca `ago_ms` fa: l'ultima posizione arrivata **non dopo** quel momento, con la
    /// sua età in quel momento. Mai una posizione successiva.
    pub fn at(&self, ago_ms: u64) -> Option<(LatLon, u64)> {
        let g = self.hist.lock().unwrap();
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
        let g = self.hist.lock().unwrap();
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
        }
        Some("link") => {
            id_ok(&ev["id"]) && (id_ok(&ev["same"]) || ev["other"].as_bool() == Some(true))
        }
        Some("close") => ids_ok(&ev["ids"]),
        Some("ack") => ev["lines"]
            .as_array()
            .is_some_and(|a| a.iter().all(|n| n.is_u64())),
        _ => false,
    }
}

/// Waypoint di una pressione aperta: id, nome, posizione, ora.
pub type MobWp = (String, String, LatLon, u64);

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
}

#[derive(Debug)]
struct Queued {
    seq: u64,
    ev: Value,
    /// vale solo quando è su disco (chiusure, conferme)
    deferred: bool,
}

#[derive(Default)]
struct LogState {
    presses: Vec<PressRec>,
    links: std::collections::HashMap<String, Person>,
    closed: std::collections::HashSet<String>,
    /// righe che non valgono (numero di riga da 1; 0 = il file era illeggibile), da confermare
    damaged: Vec<u64>,
    /// il file non si legge per niente: lo stato di prima è sconosciuto (si riprova da solo)
    read_error: bool,
    rev: u64,
    next_seq: u64,
    /// eventi non ancora su disco, nell'ordine
    queue: std::collections::VecDeque<Queued>,
    /// ultimo seq di questo avvio scritto su disco
    written: u64,
    /// ultimo errore di scrittura
    write_error: Option<String>,
}

impl LogState {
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
                if !self.presses.iter().any(|p| p.id == id) {
                    self.presses.push(PressRec {
                        id: id.into(),
                        name: ev["name"].as_str().unwrap_or("MOB").into(),
                        point: point_from(ev),
                    });
                }
            }
            Some("link") => {
                let Some(id) = ev["id"].as_str() else { return };
                let k = match ev["same"].as_str() {
                    Some(of) => Person::Same(of.into()),
                    None => Person::Other,
                };
                self.links.insert(id.into(), k);
            }
            Some("close") => self.closed.extend(ids(ev)),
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
        // la prima, o "altra persona", o da decidere (allora conta come persona possibile).
        let kind = |id: &str| -> Person {
            if id == open[0].id {
                return Person::Other;
            }
            match self.links.get(id) {
                Some(Person::Same(of)) if is_open(of) && of != id => Person::Same(of.clone()),
                Some(Person::Other) => Person::Other,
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
        // Le pressioni di un gruppo creato "in anticipo" non vanno ripetute.
        for g in &mut groups {
            let mut seen = std::collections::HashSet::new();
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
            .map(|q| q.seq)
    }

    fn closing(&self) -> Vec<String> {
        self.queue
            .iter()
            .filter(|q| q.ev["ev"] == "close")
            .flat_map(|q| q.ev["ids"].as_array().cloned().unwrap_or_default())
            .filter_map(|i| i.as_str().map(String::from))
            .collect()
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
    let mut seen: std::collections::HashMap<(String, u64), u32> = Default::default();
    let mut high: std::collections::HashMap<String, u64> = Default::default();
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
            continue;
        };
        match seen.get(&(ep.clone(), seq)) {
            Some(&c) if c == crc => continue,
            Some(_) => {
                st.damaged.push(n);
                continue;
            }
            None => {}
        }
        let hi = high.get(&ep).copied().unwrap_or(0);
        if seq != hi + 1 {
            st.damaged.push(n);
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

fn line(ev: &Value) -> String {
    let j = ev.to_string();
    format!("\n{:08x} {j}\n", crc32(j.as_bytes()))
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
}

impl MobStore {
    /// Legge il registro e fa partire il processo che scrive su disco.
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("mob-log.jsonl"));
        let st = match &path {
            None => LogState::default(),
            Some(p) => read_log(p).unwrap_or_else(|e| {
                tracing::error!("{}: non si legge ({e}): stato MOB sconosciuto", p.display());
                LogState {
                    read_error: true,
                    ..Default::default()
                }
            }),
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
            st: Mutex::new(LogState { next_seq: 1, ..st }),
            wake: Default::default(),
            #[cfg(test)]
            fail: Default::default(),
            #[cfg(test)]
            stall: Default::default(),
        });
        let w = s.clone();
        std::thread::Builder::new()
            .name("mob-log".into())
            .spawn(move || w.writer())
            .expect("processo di scrittura MOB");
        s
    }

    /// Il processo che scrive: prende gli eventi in coda (senza tenere il blocco durante la
    /// scrittura), li scrive in ordine, poi li toglie dalla coda e applica quelli che valgono solo
    /// da scritti. Se non riesce riprova ogni secondo. Riprova anche a leggere un registro
    /// illeggibile.
    fn writer(&self) {
        let mut dir_synced = false;
        let mut last_read_try = Instant::now();
        loop {
            let batch: Vec<(u64, Value)> = {
                let mut st = self.st.lock().unwrap();
                if st.queue.is_empty() {
                    st = self
                        .wake
                        .wait_timeout(st, Duration::from_secs(1))
                        .unwrap()
                        .0;
                }
                st.queue.iter().map(|q| (q.seq, q.ev.clone())).collect()
            };
            if last_read_try.elapsed() > Duration::from_secs(10) {
                last_read_try = Instant::now();
                self.retry_read();
            }
            if batch.is_empty() {
                continue;
            }
            let r = match &self.path {
                None => Err(std::io::Error::other("nessuna cartella dati")),
                Some(p) => self.write_lines(p, &batch, &mut dir_synced),
            };
            let mut st = self.st.lock().unwrap();
            match r {
                Ok(()) => {
                    let upto = batch.last().map(|b| b.0).unwrap_or(0);
                    while st.queue.front().is_some_and(|q| q.seq <= upto) {
                        let q = st.queue.pop_front().unwrap();
                        if q.deferred {
                            st.apply(&q.ev);
                        }
                    }
                    st.written = upto;
                    st.write_error = None;
                }
                Err(e) => {
                    if st.write_error.is_none() {
                        tracing::error!("registro MOB: scrittura non riuscita: {e}");
                    }
                    st.write_error = Some(e.to_string());
                    // Senza cartella dati le chiusure valgono lo stesso (solo in memoria).
                    if self.path.is_none() {
                        let deferred: Vec<Value> = st
                            .queue
                            .iter()
                            .filter(|q| q.deferred)
                            .map(|q| q.ev.clone())
                            .collect();
                        st.queue.retain(|q| !q.deferred);
                        for ev in deferred {
                            st.apply(&ev);
                        }
                    }
                    drop(st);
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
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
            let _g = self.stall.lock().unwrap();
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::other("disco in errore (prova)"));
            }
        }
        let text: String = batch.iter().map(|(_, ev)| line(ev)).collect();
        append(p, &text, dir_synced)
    }

    /// Registro illeggibile all'avvio: si riprova a leggerlo. Se ora si legge, i MOB che contiene
    /// tornano (insieme a ciò che è arrivato nel frattempo); l'avviso resta finché non si conferma.
    fn retry_read(&self) {
        let Some(p) = &self.path else { return };
        if !self.st.lock().unwrap().read_error {
            return;
        }
        let Ok(mut fresh) = read_log(p) else { return };
        let mut st = self.st.lock().unwrap();
        // Gli eventi di questo avvio (già scritti o in coda) sono nel file o nella coda.
        for q in &st.queue {
            if !q.deferred {
                fresh.apply(&q.ev);
            }
        }
        for p in &st.presses {
            if !fresh.presses.iter().any(|x| x.id == p.id) {
                fresh.presses.push(p.clone());
            }
        }
        for (k, v) in &st.links {
            fresh.links.entry(k.clone()).or_insert_with(|| v.clone());
        }
        fresh.damaged.insert(0, 0);
        fresh.rev = st.rev + 1;
        fresh.next_seq = st.next_seq;
        fresh.queue = std::mem::take(&mut st.queue);
        fresh.written = st.written;
        fresh.write_error = st.write_error.take();
        *st = fresh;
        tracing::warn!("registro MOB di nuovo leggibile: da confermare");
    }

    fn enqueue(&self, st: &mut LogState, mut ev: Value, deferred: bool) -> u64 {
        let seq = st.next_seq;
        st.next_seq += 1;
        ev["v"] = json!(1);
        ev["ep"] = json!(self.epoch);
        ev["seq"] = json!(seq);
        if !deferred {
            st.apply(&ev);
        }
        st.queue.push_back(Queued { seq, ev, deferred });
        self.wake.notify_one();
        seq
    }

    /// `seq` è su disco (in questo avvio).
    pub fn written(&self, seq: u64) -> bool {
        self.path.is_some() && self.st.lock().unwrap().written >= seq
    }

    /// La pressione `id` è su disco. Mai vero senza cartella dati.
    pub fn saved(&self, id: &str) -> bool {
        let st = self.st.lock().unwrap();
        self.path.is_some()
            && st.presses.iter().any(|p| p.id == id)
            && st.queued_press(id).is_none()
    }

    #[cfg(test)]
    pub fn get(&self) -> Option<Mob> {
        self.st.lock().unwrap().mob()
    }

    /// Righe non valide non confermate, o file illeggibile: non si sa se c'era un MOB.
    pub fn unknown(&self) -> bool {
        let st = self.st.lock().unwrap();
        st.read_error || !st.damaged.is_empty()
    }

    /// Stato da pubblicare: MOB (con `unsaved`, `closing`, `unknown`, `damaged`), o solo lo stato
    /// sconosciuto, o niente.
    pub fn alarm(&self) -> Value {
        let st = self.st.lock().unwrap();
        let unknown = st.read_error || !st.damaged.is_empty();
        let mut v = match st.mob() {
            Some(m) => m.to_json(),
            None if unknown => json!({ "name": "STATO MOB SCONOSCIUTO" }),
            None => return Value::Null,
        };
        v["unknown"] = json!(unknown);
        v["damaged"] = json!(st.damaged);
        v["readError"] = json!(st.read_error);
        v["unsaved"] = json!(self.path.is_none() || st.queue.iter().any(|q| q.ev["ev"] == "press"));
        v["noDisk"] = json!(self.path.is_none());
        v["writeError"] = json!(st.write_error);
        v["closing"] = json!(st.closing());
        v
    }

    /// Una pressione: subito in memoria (l'allarme si pubblica subito), poi su disco dal processo
    /// di scrittura. Restituisce anche il seq da aspettare per sapere se è su disco.
    pub fn press(&self, p: MobPoint, name: &str, id: &str) -> (Option<Mob>, Press, Option<u64>) {
        let mut st = self.st.lock().unwrap();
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
        let seq = self.enqueue(&mut st, ev, false);
        (st.mob(), kind, Some(seq))
    }

    /// Stessa persona di `same`, o altra persona (`None`). Si può correggere. Non cancella niente.
    pub fn link(&self, id: &str, same: Option<&str>) -> bool {
        let mut st = self.st.lock().unwrap();
        let Some(m) = st.mob() else { return false };
        let ids = m.ids();
        let ok = ids.iter().skip(1).any(|i| i == id)
            && same.is_none_or(|s| s != id && ids.iter().any(|i| i == s));
        if !ok {
            return false;
        }
        let ev = match same {
            Some(s) => json!({ "ev": "link", "id": id, "same": s }),
            None => json!({ "ev": "link", "id": id, "other": true }),
        };
        self.enqueue(&mut st, ev, false);
        true
    }

    /// Chiede di chiudere le persone `ids` (gruppi interi) del MOB visto alla versione `rev`.
    /// Rifiutata se il MOB è cambiato, se ci sono pressioni da decidere o se gli id non sono
    /// persone intere. Vale solo quando è su disco: restituisce il seq da aspettare.
    pub fn close(&self, ids: &[String], rev: u64) -> Result<u64, Refused> {
        let mut st = self.st.lock().unwrap();
        let Some(m) = st.mob() else {
            return Err(Refused::Nothing);
        };
        if m.rev != rev {
            return Err(Refused::Changed);
        }
        if m.pending() > 0 {
            return Err(Refused::Undecided);
        }
        let mut want: Vec<&String> = ids.iter().collect();
        want.sort();
        want.dedup();
        let mut groups: Vec<&String> = m
            .groups
            .iter()
            .filter(|g| g.iter().any(|i| ids.contains(i)))
            .flatten()
            .collect();
        groups.sort();
        if want.is_empty() || want != groups {
            return Err(Refused::NotPersons);
        }
        let ids: Vec<String> = want.into_iter().cloned().collect();
        Ok(self.enqueue(&mut st, json!({ "ev": "close", "ids": ids }), true))
    }

    /// Conferma le righe non valide che lo schermo ha mostrato (`lines`). Vale da su disco.
    /// Con il file ancora illeggibile la conferma vale solo in memoria (torna dopo un riavvio).
    pub fn ack(&self, lines: &[u64]) -> Option<u64> {
        let mut st = self.st.lock().unwrap();
        if st.read_error {
            st.read_error = false;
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
        if self.path.is_none() {
            st.apply(&json!({ "ev": "ack", "lines": seen }));
            return None;
        }
        Some(self.enqueue(&mut st, json!({ "ev": "ack", "lines": seen }), true))
    }

    /// Per i waypoint: pressioni aperte con posizione (id, nome, posizione, ora) e id chiusi.
    pub fn wp_view(&self) -> (Vec<MobWp>, Vec<String>) {
        let st = self.st.lock().unwrap();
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
                        p.point.pos.map(|pos| (p.id.clone(), name, pos, p.point.t))
                    })
                    .collect()
            })
            .unwrap_or_default();
        (open, st.closed.iter().cloned().collect())
    }
}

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
}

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
        })
    }

    pub fn unknown(&self) -> bool {
        *self.unknown.lock().unwrap()
    }

    pub fn get(&self) -> Option<Anchor> {
        self.cur.lock().unwrap().map(|(a, _)| a)
    }

    /// Da quanto è giù (o da quando il core è ripartito), in ms monotoni.
    fn down_for_ms(&self) -> u64 {
        self.cur
            .lock()
            .unwrap()
            .map(|(_, since)| since.elapsed().as_millis() as u64)
            .unwrap_or(0)
    }

    fn set(&self, a: Option<Anchor>) -> std::io::Result<()> {
        let mut cur = self.cur.lock().unwrap();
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
        // Cambiando solo il raggio il tempo concesso senza GPS non riparte.
        let since = match (*cur, a) {
            (Some((old, s)), Some(new)) if old.pos == new.pos => s,
            _ => Instant::now(),
        };
        *cur = a.map(|a| (a, since));
        *self.unknown.lock().unwrap() = false;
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
    /// il core usa il simulatore: le posizioni sono inventate
    pub simulated: bool,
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
/// la destinazione (fuori da ogni rotta). `None` se non cambia niente.
pub fn add_mob(
    ud: &mut Value,
    pos: LatLon,
    t: u64,
    name: &str,
    mob_id: &str,
    dest: bool,
) -> Option<Value> {
    if let Some(w) = ud["wps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|w| w["mobId"] == mob_id)
        .cloned()
    {
        if dest && ud["dest"] != w["id"] {
            ud["dest"] = w["id"].clone();
            ud["route"] = Value::Null;
            ud["leg"] = Value::Null;
            return Some(w);
        }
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

/// Waypoint MOB come dice il registro: c'è quello di ogni pressione aperta con posizione (senza
/// toccare la destinazione scelta), non c'è quello delle pressioni chiuse (`closed`) né quelli
/// MOB di versioni vecchie senza id. Se uno tolto era la destinazione, niente destinazione.
pub fn sync_mob_wps(
    ud: &mut Value,
    open: &[(String, String, LatLon, u64)],
    closed: &[String],
) -> bool {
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
    for (id, name, pos, t) in open {
        changed |= add_mob(ud, *pos, *t, name, id, false).is_some();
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
/// - `fix_at(ago)`: l'ultima posizione del core alla pressione. Se è più recente di oltre 5 s e
///   l'orologio è verificato, diventa la principale (l'altra resta); se è lontana più di quanto
///   la barca può fare, incerto. Le due si tengono sempre entrambe, con età e provenienza.
/// - Senza posizione dello schermo: quella del core, incerta.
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
            uncertain |= !legacy;
            (p.pos, p.fix_age_ms, p.src) = (Some(cp), Some(ca), Some("core"));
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
            // Quella dello schermo era vecchia: il core ne aveva una più recente alla pressione.
            uncertain = true;
            if verified && !legacy {
                p.alt = p.pos;
                p.alt_age_ms = p.fix_age_ms;
                p.alt_src = p.src;
                (p.pos, p.fix_age_ms, p.src) = (Some(cp), Some(ca), Some("core"));
                p.uncertain = uncertain;
                return p;
            }
        }
        (p.alt, p.alt_age_ms, p.alt_src) = (Some(cp), Some(ca), Some("core"));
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
    if let Some(fix) = app.pos.poll(&app.bus) {
        app.bus.publish(&Source::new("mob", 20), [("nav.fix", fix)]);
    }
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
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
    point.sim = app.simulated;
    // Prima l'allarme (in memoria, pubblicato subito), poi il disco e tutto il resto.
    let (state, kind, wait) = app.mob.press(point.clone(), &name, &id);
    publish_mob(&app);
    if let Some(seq) = wait {
        wait_written(&app, seq, 2000).await;
    }
    let saved = app.mob.saved(&id);
    if matches!(kind, Press::Repeated | Press::AlreadyClosed) {
        return Json(
            json!({ "ok": true, "id": id, "first": false, "repeated": true, "saved": saved,
                            "closed": kind == Press::AlreadyClosed,
                            "mob": state.map(|m| m.to_json()) }),
        )
        .into_response();
    }
    let first = kind == Press::First;
    tracing::warn!(
        "UOMO A MARE ({}): posizione {}{}{}",
        if first {
            "prima pressione"
        } else {
            "pressione in più"
        },
        match point.fix_age_ms {
            Some(a) => format!("di {} s prima della pressione", a / 1000),
            None => "non disponibile".into(),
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
    let mut wp_err = None;
    if let Some(p) = point.pos {
        let n = state.as_ref().map(|m| m.presses.len()).unwrap_or(1);
        let wname = if first {
            name.clone()
        } else {
            format!("{name} ({n})")
        };
        // Una posizione vecchia, incerta o simulata resta sulla carta, ma non cambia la destinazione.
        let dest = first
            && !point.uncertain
            && !point.sim
            && point.fix_age_ms.is_some_and(|a| a <= MOB_DEST_MAX_AGE_MS);
        if let Err(e) = app
            .userdata
            .update(|ud| add_mob(ud, p, point.t, &wname, &id, dest))
        {
            tracing::warn!("MOB: waypoint non salvato: {e}");
            wp_err = Some(e.to_string());
        }
    }
    Json(
        json!({ "ok": true, "id": id, "first": first, "saved": saved,
                 "mob": state.map(|m| m.to_json()), "waypointError": wp_err }),
    )
    .into_response()
}

/// `{"id": ..., "same": <id>}` = stessa persona di quella pressione; `{"id": ..., "other": true}`
/// = un'altra persona. Si può correggere. Non cancella niente.
async fn mob_link(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let Some(id) = b["id"].as_str() else {
        return err(StatusCode::BAD_REQUEST, "Manca l'id");
    };
    let same = if b["other"].as_bool() == Some(true) {
        None
    } else {
        match b["same"].as_str() {
            Some(s) => Some(s),
            None => return err(StatusCode::BAD_REQUEST, "Indicare same o other"),
        }
    };
    if !app.mob.link(id, same) {
        return err(StatusCode::CONFLICT, "Pressione non più attiva");
    }
    publish_mob(&app);
    Json(json!({ "ok": true })).into_response()
}

/// `{"ids": [...], "rev": n}` chiude quelle persone (gruppi interi) del MOB visto alla versione
/// `rev`: 409 se è cambiato, se ci sono pressioni da decidere o se gli id non sono persone intere.
/// La chiusura vale da quando è su disco: se non lo è entro 3 s, risposta "in corso".
/// `{"unknown": true, "lines": [...]}` conferma le righe non valide mostrate sullo schermo.
async fn mob_clear(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    if b["unknown"].as_bool() == Some(true) {
        let lines: Vec<u64> = b["lines"]
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.as_u64()).collect())
            .unwrap_or_default();
        let seq = app.mob.ack(&lines);
        publish_mob(&app);
        let done = match seq {
            Some(s) => wait_written(&app, s, 3000).await,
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
    let Some(rev) = b["rev"].as_u64() else {
        return err(StatusCode::BAD_REQUEST, "Manca la versione del MOB vista");
    };
    let seq = match app.mob.close(&ids, rev) {
        Ok(s) => s,
        Err(r) => {
            let msg = match r {
                Refused::Nothing => "Nessun MOB in corso",
                Refused::Changed => {
                    "Nel frattempo il MOB è cambiato (nuova pressione o scelta): l'allarme resta attivo"
                }
                Refused::Undecided => {
                    "Ci sono pressioni da decidere (stessa o altra persona?): decidi prima di chiudere"
                }
                Refused::NotPersons => "Si chiudono solo persone intere",
            };
            return (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "changed": r == Refused::Changed, "reason": format!("{r:?}"),
                             "error": msg })),
            )
                .into_response();
        }
    };
    publish_mob(&app);
    if !wait_written(&app, seq, 3000).await {
        // Non è un errore: la chiusura è in coda e varrà quando sarà su disco (allarme fino ad allora).
        return Json(json!({ "ok": false, "pending": true,
                            "error": "Chiusura non ancora salvata (disco lento o in errore): l'allarme resta finché non lo è" }))
            .into_response();
    }
    publish_mob(&app);
    tracing::info!("MOB: chiuse le pressioni {ids:?}");
    let r = sync_wps(&app);
    match r {
        Ok(()) => Json(json!({ "ok": true, "closed": true })).into_response(),
        // L'allarme è chiuso; resta solo il waypoint da togliere a mano.
        Err(e) => Json(json!({ "ok": true, "closed": true, "waypointError": e.to_string() }))
            .into_response(),
    }
}

/// Riallinea i waypoint MOB al registro (all'avvio, dopo una chiusura e ogni tanto).
fn sync_wps(app: &Onboard) -> std::io::Result<()> {
    let (open, closed) = app.mob.wp_view();
    app.userdata
        .update(|ud| sync_mob_wps(ud, &open, &closed).then_some(()))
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
    let cur = app.anchor.get();
    app.pos.poll(&app.bus);
    let next = match b["action"].as_str() {
        Some("drop") => {
            let Some((pos, _)) = app.pos.get().filter(|(_, age)| *age <= FRESH_MS) else {
                return err(StatusCode::CONFLICT, "Nessuna posizione GPS");
            };
            Some(Anchor {
                pos,
                radius: radius.or(cur.map(|a| a.radius)).unwrap_or(RADIUS_DEFAULT),
                t: now_ms(),
            })
        }
        Some("raise") => None,
        Some("radius") => match (cur, radius) {
            (Some(a), Some(r)) => Some(Anchor { radius: r, ..a }),
            _ => return err(StatusCode::BAD_REQUEST, "Ancora non calata"),
        },
        _ => return err(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    if let Err(e) = app.anchor.set(next) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    // Subito sul bus, senza aspettare il giro successivo.
    publish_anchor(&app);
    Json(json!({ "ok": true })).into_response()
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
    let v = anchor_values(app.anchor.get(), app.pos.get(), app.anchor.down_for_ms());
    app.bus.publish(&Source::new("ancora", 20), v);
}

pub fn spawn(app: Onboard) {
    if let Err(e) = sync_wps(&app) {
        tracing::warn!("waypoint MOB non riallineati: {e}");
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut n = 0u32;
        let mut last_mob = Value::Null;
        loop {
            tick.tick().await;
            if let Some(fix) = app.pos.poll(&app.bus) {
                app.bus.publish(&Source::new("mob", 20), [("nav.fix", fix)]);
            }
            n += 1;
            // L'allarme MOB appena cambia (anche quando il disco conferma una chiusura), e comunque
            // ogni secondo; l'ancora ogni secondo; i waypoint MOB ogni 5 s.
            let mob = app.mob.alarm();
            if mob != last_mob || n.is_multiple_of(4) {
                app.bus
                    .publish(&Source::new("mob", 20), [("alarm.mob", mob.clone())]);
                last_mob = mob;
            }
            if n.is_multiple_of(4) {
                publish_anchor(&app);
            }
            if n.is_multiple_of(20) {
                let a = app.clone();
                let _ = tokio::task::spawn_blocking(move || sync_wps(&a)).await;
            }
        }
    });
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
        let (m, k, seq) = s.press(p.clone(), "MOB", id);
        assert!(wait(s, seq) && s.saved(id));
        (m.unwrap(), k)
    }

    fn close(s: &MobStore, ids: &[&str]) -> Result<(), Refused> {
        let rev = s.get().map(|m| m.rev).unwrap_or(0);
        let seq = s.close(&self::ids(ids), rev)?;
        assert!(wait(s, Some(seq)));
        Ok(())
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn link(s: &MobStore, id: &str, same: Option<&str>) {
        assert!(s.link(id, same));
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

    #[test]
    fn mob_waypoints() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        let wp = add_mob(&mut ud, P, 1000, "MOB 12:00", A, true).unwrap();
        assert_eq!(wp["id"], json!(4));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        // già presente: niente doppione
        assert!(add_mob(&mut ud, P, 1000, "MOB 12:00", A, false).is_none());
        // ricostruito dal registro: B manca e si aggiunge, la destinazione non cambia
        let open = vec![
            (A.to_string(), "MOB".to_string(), P, 1),
            (B.to_string(), "MOB (2)".to_string(), FAR, 2),
        ];
        assert!(sync_mob_wps(&mut ud, &open, &[]));
        assert_eq!(ud["wps"].as_array().unwrap().len(), 3);
        assert_eq!(ud["dest"], json!(4));
        assert!(!sync_mob_wps(&mut ud, &open, &[]));
        // chiusa A: via solo il suo punto (e la destinazione)
        assert!(sync_mob_wps(&mut ud, &open[1..], &ids(&[A])));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 2);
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
        assert!(!s.link(A, None));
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
        let (_, k, _) = s2.press(pt(Some(P), 1), "MOB", A);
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
        let rev = s.get().unwrap().rev;
        // metà persona: no
        assert_eq!(s.close(&ids(&[A]), rev), Err(Refused::NotPersons));
        // versione vecchia (una scelta o una pressione nel frattempo): no
        press(&s, &pt(Some(P), 3), C);
        link(&s, C, None);
        assert_eq!(s.close(&ids(&[A, B]), rev), Err(Refused::Changed));
        close(&s, &[A, B]).unwrap();
        assert_eq!(s.get().unwrap().ids(), ids(&[C]));
        assert_eq!(close(&s, &[A]), Err(Refused::NotPersons));
    }

    #[test]
    fn slow_disk_never_delays_the_alarm() {
        let d = tmpdir("stall");
        let s = MobStore::new(Some(&d));
        let g = s.stall.lock().unwrap(); // il disco "non risponde"
        let t0 = Instant::now();
        let (m, k, seq) = s.press(pt(Some(P), 1), "MOB", A);
        assert!(m.is_some() && k == Press::First);
        // tutto subito: stato, allarme, nessun "salvato"
        assert!(s.get().is_some());
        assert_eq!(s.alarm()["unsaved"], json!(true));
        assert!(!s.saved(A));
        assert!(t0.elapsed() < Duration::from_millis(200));
        // una chiusura con il disco fermo resta in corso: l'allarme resta
        let rev = s.get().unwrap().rev;
        let cseq = s.close(&ids(&[A]), rev).unwrap();
        assert!(s.get().is_some());
        assert_eq!(s.alarm()["closing"], json!([A]));
        drop(g); // il disco riparte: scritti in ordine, la chiusura vale da scritta
        assert!(wait(&s, seq) && wait(&s, Some(cseq)));
        assert!(s.get().is_none());
    }

    #[test]
    fn disk_errors_never_lose_or_close() {
        let d = tmpdir("disk");
        let s = MobStore::new(Some(&d));
        s.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        let (m, _, seq) = s.press(pt(Some(P), 1), "MOB", A);
        assert!(m.is_some());
        assert!(!wait(&s, seq) && !s.saved(A));
        let rev = s.get().unwrap().rev;
        s.close(&ids(&[A]), rev).unwrap();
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
        let (_, _, seq) = s.press(pt(None, 1), "MOB", A);
        assert!(!wait(&s, seq));
        assert!(!s.saved(A));
        assert_eq!(s.alarm()["noDisk"], json!(true));
        assert_eq!(s.alarm()["unsaved"], json!(true));
        // si può comunque chiudere (solo in memoria)
        let rev = s.get().unwrap().rev;
        s.close(&ids(&[A]), rev).unwrap();
        for _ in 0..300 {
            if s.get().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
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
        assert!(wait(&s3, s3.ack(&shown)));
        assert!(s3.unknown());
        let all: Vec<u64> = a["damaged"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap())
            .collect();
        assert!(wait(&s3, s3.ack(&all)));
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
        let s = MobStore::new(Some(&d));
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
        assert!(wait(&s, s.ack(&[0])));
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
        // schermo vecchio di 100 s, core 0,2 s a 334 m: principale quella del core, l'altra resta
        let old = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 100_000 });
        let p = press_point(
            &old,
            |_| Some((far334, 200)),
            |_, _, _| Some((a, 100_000)),
            now,
        );
        assert_eq!(
            (p.pos, p.src, p.fix_age_ms),
            (Some(far334), Some("core"), Some(200))
        );
        assert_eq!(
            (p.alt, p.alt_src, p.alt_age_ms, p.uncertain),
            (Some(a), Some("schermo"), Some(100_000), true)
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
        assert_eq!((p.pos, p.src, p.uncertain), (Some(a), Some("core"), true));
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
    fn tracker_finds_by_id_and_not_after_press() {
        let t = PosTracker::default();
        let mut h = t.hist.lock().unwrap();
        let now = Instant::now();
        h.0.push_back(Fix {
            id: "b-1".into(),
            pos: LatLon { lat: 1.0, lon: 1.0 },
            seen: now - Duration::from_secs(20),
        });
        h.0.push_back(Fix {
            id: "b-2".into(),
            pos: LatLon { lat: 2.0, lon: 2.0 },
            seen: now - Duration::from_secs(10),
        });
        h.0.push_back(Fix {
            id: "b-3".into(),
            pos: LatLon { lat: 1.0, lon: 1.0 },
            seen: now - Duration::from_secs(1),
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
