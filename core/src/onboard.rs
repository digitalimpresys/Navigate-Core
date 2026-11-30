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

/// Posizioni viste sul bus negli ultimi minuti, con l'istante in cui sono arrivate (orologio
/// monotono, non l'ora di sistema): servono a sapere dov'era la barca al momento di una pressione.
#[derive(Default)]
pub struct PosTracker {
    hist: Mutex<std::collections::VecDeque<(LatLon, u64, Instant)>>, // posizione, ts del bus, arrivo
}

const HISTORY: Duration = Duration::from_secs(15 * 60);

impl PosTracker {
    /// Da chiamare spesso: nota quando il valore sul bus cambia.
    pub fn poll(&self, bus: &Bus) {
        let Some(e) = bus.get("nav.position") else {
            return;
        };
        let (Some(lat), Some(lon)) = (e.value["lat"].as_f64(), e.value["lon"].as_f64()) else {
            return;
        };
        let mut h = self.hist.lock().unwrap();
        if h.back().is_none_or(|(_, ts, _)| *ts != e.ts) {
            // Al primo giro l'età vera non si sa: si stima dall'ora del bus, poi si va col monotono.
            let age = if h.is_empty() {
                Duration::from_millis(now_ms().saturating_sub(e.ts))
            } else {
                Duration::ZERO
            };
            let seen = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
            h.push_back((LatLon { lat, lon }, e.ts, seen));
            while h.front().is_some_and(|(_, _, t)| t.elapsed() > HISTORY) {
                h.pop_front();
            }
        }
    }

    /// Ultima posizione e la sua età in ms.
    pub fn get(&self) -> Option<(LatLon, u64)> {
        self.at(0)
    }

    /// Età adesso (ms) dell'ultima posizione **identica** a `p` vista dal core: serve a sapere
    /// l'età vera della posizione che lo schermo mostrava.
    pub fn age_of(&self, p: LatLon) -> Option<u64> {
        let h = self.hist.lock().unwrap();
        h.iter()
            .rev()
            .find(|(q, _, _)| *q == p)
            .map(|(_, _, seen)| seen.elapsed().as_millis() as u64)
    }

    /// Dov'era la barca `ago_ms` fa: l'ultima posizione arrivata **non dopo** quel momento, con la
    /// sua età in quel momento. Mai una posizione successiva.
    pub fn at(&self, ago_ms: u64) -> Option<(LatLon, u64)> {
        let h = self.hist.lock().unwrap();
        let ago = Duration::from_millis(ago_ms);
        h.iter()
            .rev()
            .find(|(_, _, seen)| seen.elapsed() >= ago)
            .map(|(p, _, seen)| (*p, (seen.elapsed() - ago).as_millis() as u64))
    }
}

// ---------- Uomo a mare: registro a sola aggiunta ----------
//
// Tutto lo stato MOB sta in `<data_dir>/mob-log.jsonl`, un evento per riga, solo aggiunte:
// - `press`: una pressione (id, nome, punto);
// - `link`: una pressione successiva è la stessa persona di un'altra (`same`) o un'altra persona
//   (`other`); nessuna pressione si cancella;
// - `close`: chiude **quegli** id; `reopen`: annulla una chiusura forse scritta a metà;
// - `ack`: chi è a bordo ha visto le righe illeggibili indicate.
// Gli eventi sono idempotenti (ripeterli non cambia niente), così un salvataggio si può ritentare.
// Una pressione si conferma "salvata" solo dopo che la sua riga è su disco (sync). Le righe
// illeggibili restano nel file e danno l'allarme "stato sconosciuto" finché non si confermano.

#[derive(Clone, Debug, PartialEq)]
pub struct MobPoint {
    pub pos: Option<LatLon>,
    /// età della posizione al momento della pressione (ms)
    pub fix_age_ms: Option<u64>,
    /// ora della pressione (ms, ora di sistema: solo da mostrare)
    pub t: u64,
    /// quanto dopo la pressione è partita la richiesta (ms), se lo schermo l'ha detto
    pub delay_ms: Option<u64>,
    /// ora, età o posizione non verificate: il punto non diventa destinazione da solo
    pub uncertain: bool,
    /// da dove viene la posizione: "schermo" (vista alla pressione) o "core" (sua cronologia)
    pub src: Option<&'static str>,
    /// l'altra posizione nota alla pressione (del core), se diversa: si tengono entrambe
    pub alt: Option<LatLon>,
    /// il core usava il simulatore: posizione inventata
    pub sim: bool,
}

fn ll(v: &Value, lat: &str, lon: &str) -> Option<LatLon> {
    Some(LatLon {
        lat: v[lat].as_f64()?,
        lon: v[lon].as_f64()?,
    })
}

fn point_json(p: &MobPoint) -> Value {
    json!({ "lat": p.pos.map(|p| p.lat), "lon": p.pos.map(|p| p.lon), "fixAgeMs": p.fix_age_ms,
            "t": p.t, "delayMs": p.delay_ms, "uncertain": p.uncertain, "src": p.src,
            "altLat": p.alt.map(|p| p.lat), "altLon": p.alt.map(|p| p.lon), "sim": p.sim })
}

fn point_from(v: &Value) -> MobPoint {
    MobPoint {
        pos: ll(v, "lat", "lon"),
        fix_age_ms: v["fixAgeMs"].as_u64(),
        t: v["t"].as_u64().unwrap_or(0),
        delay_ms: v["delayMs"].as_u64(),
        uncertain: v["uncertain"].as_bool().unwrap_or(false),
        src: match v["src"].as_str() {
            Some("core") => Some("core"),
            Some("schermo") => Some("schermo"),
            _ => None,
        },
        alt: ll(v, "altLat", "altLon"),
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

/// Una pressione successiva alla prima: altra persona, stessa persona o da decidere.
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

/// Il MOB in corso, ricavato dal registro: le pressioni non chiuse, nell'ordine.
#[derive(Clone, Debug, PartialEq)]
pub struct Mob {
    pub presses: Vec<(PressRec, Person)>,
}

impl Mob {
    pub fn first(&self) -> &PressRec {
        &self.presses[0].0
    }
    pub fn ids(&self) -> Vec<String> {
        self.presses.iter().map(|(p, _)| p.id.clone()).collect()
    }
    pub fn persons(&self) -> usize {
        1 + self
            .presses
            .iter()
            .skip(1)
            .filter(|(_, k)| *k == Person::Other)
            .count()
    }
    pub fn to_json(&self) -> Value {
        let f = self.first();
        let mut v = point_json(&f.point);
        v["name"] = json!(f.name);
        v["id"] = json!(f.id);
        v["presses"] = json!(self.presses.len());
        v["persons"] = json!(self.persons());
        v["pending"] = json!(
            self.presses
                .iter()
                .filter(|(_, k)| *k == Person::Pending)
                .count()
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

/// Esito di una chiusura.
#[derive(Debug, PartialEq)]
pub enum Cleared {
    /// chiuse queste pressioni
    Closed(Vec<String>),
    /// nessun MOB attivo
    Nothing,
    /// il MOB ha pressioni che chi chiude non ha visto: resta attivo
    Changed(Mob),
}

#[derive(Default)]
struct LogState {
    presses: Vec<PressRec>,
    links: std::collections::HashMap<String, Person>,
    closed: std::collections::HashSet<String>,
    /// righe del file che non si leggono (numero di riga, da 1), non ancora confermate
    damaged: Vec<usize>,
    /// il file non si legge per niente: lo stato di prima è sconosciuto
    read_error: bool,
    /// eventi non ancora su disco, nell'ordine (si ritentano)
    queue: Vec<Value>,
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
            Some("reopen") => {
                for i in ids(ev) {
                    self.closed.remove(&i);
                }
            }
            Some("ack") => {
                let lines: Vec<usize> = ev["lines"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|n| n.as_u64().map(|n| n as usize))
                            .collect()
                    })
                    .unwrap_or_default();
                self.damaged.retain(|n| !lines.contains(n));
            }
            _ => {}
        }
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
        let presses = open
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let k = if i == 0 {
                    Person::Other
                } else {
                    self.links.get(&p.id).cloned().unwrap_or(Person::Pending)
                };
                ((*p).clone(), k)
            })
            .collect();
        Some(Mob { presses })
    }

    fn queued(&self, id: &str) -> bool {
        self.queue
            .iter()
            .any(|e| e["ev"] == "press" && e["id"] == id)
    }
}

/// Legge il registro: eventi validi applicati in ordine, righe illeggibili annotate (restano
/// nel file). `Err` se il file c'è ma non si legge per niente.
fn read_log(p: &Path) -> std::io::Result<LogState> {
    let mut st = LogState::default();
    let bytes = match std::fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(st),
        r => r?,
    };
    for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        match std::str::from_utf8(line)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .filter(|v| v["ev"].is_string())
        {
            Some(ev) => st.apply(&ev),
            None => st.damaged.push(n + 1),
        }
    }
    Ok(st)
}

/// Aggiunge una riga in fondo e la porta su disco. Una riga vuota prima: una riga rimasta a
/// metà (blackout) non si attacca alla successiva.
fn append(p: &Path, ev: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let new = !p.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)?;
    f.write_all(format!("\n{ev}\n").as_bytes())?;
    f.sync_all()?;
    if new {
        sync_dir(p)?;
    }
    Ok(())
}

pub struct MobStore {
    path: Option<PathBuf>,
    st: Mutex<LogState>,
    /// prova: fa fallire le scritture (errori del disco)
    #[cfg(test)]
    pub fail: std::sync::atomic::AtomicBool,
}

impl MobStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("mob-log.jsonl"));
        let st = match &path {
            None => LogState::default(),
            Some(p) => match read_log(p) {
                Ok(st) => st,
                Err(e) => {
                    tracing::error!("{}: non si legge ({e}): stato MOB sconosciuto", p.display());
                    LogState {
                        read_error: true,
                        ..Default::default()
                    }
                }
            },
        };
        if !st.damaged.is_empty() {
            tracing::error!("registro MOB: righe illeggibili {:?}", st.damaged);
        }
        if st.mob().is_some() {
            tracing::warn!("MOB ancora attivo dall'avvio precedente");
        }
        Arc::new(Self {
            path,
            st: Mutex::new(st),
            #[cfg(test)]
            fail: Default::default(),
        })
    }

    fn write(&self, ev: &Value) -> std::io::Result<()> {
        #[cfg(test)]
        if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::other("disco in errore (prova)"));
        }
        match &self.path {
            Some(p) => append(p, ev),
            None => Ok(()),
        }
    }

    /// Scrive gli eventi in coda, nell'ordine; si ferma al primo errore.
    fn flush(&self, st: &mut LogState) -> std::io::Result<()> {
        while let Some(ev) = st.queue.first().cloned() {
            self.write(&ev)?;
            st.queue.remove(0);
        }
        Ok(())
    }

    pub fn get(&self) -> Option<Mob> {
        self.st.lock().unwrap().mob()
    }

    /// Righe illeggibili non confermate, o file illeggibile: non si sa se c'era un MOB.
    pub fn unknown(&self) -> bool {
        let st = self.st.lock().unwrap();
        st.read_error || !st.damaged.is_empty()
    }

    /// Qualcosa non è ancora su disco.
    pub fn unsaved(&self) -> bool {
        !self.st.lock().unwrap().queue.is_empty()
    }

    /// Ogni secondo: si riprova a scrivere ciò che non è su disco.
    pub fn retry_save(&self) {
        let mut st = self.st.lock().unwrap();
        if !st.queue.is_empty() && self.flush(&mut st).is_ok() {
            tracing::info!("registro MOB salvato su disco");
        }
    }

    /// Una pressione: subito in memoria (l'allarme c'è anche se il disco non risponde), poi su
    /// disco. L'ultimo valore dice se **questa** pressione è su disco.
    pub fn press(&self, p: MobPoint, name: &str, id: &str) -> (Option<Mob>, Press, bool) {
        let mut st = self.st.lock().unwrap();
        if st.presses.iter().any(|x| x.id == id) {
            let kind = if st.closed.contains(id) {
                Press::AlreadyClosed
            } else {
                Press::Repeated
            };
            let _ = self.flush(&mut st);
            let saved = !st.queued(id);
            return (st.mob(), kind, saved);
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
        st.apply(&ev);
        st.queue.push(ev);
        if let Err(e) = self.flush(&mut st) {
            tracing::error!("MOB: pressione non salvata su disco: {e}");
        }
        let saved = !st.queued(id);
        (st.mob(), kind, saved)
    }

    /// Stessa persona di `same` (o altra persona se `None`): collega, non cancella niente.
    pub fn link(&self, id: &str, same: Option<&str>) -> std::io::Result<bool> {
        let mut st = self.st.lock().unwrap();
        let Some(m) = st.mob() else { return Ok(false) };
        let ids = m.ids();
        if !ids.iter().skip(1).any(|i| i == id)
            || same.is_some_and(|s| s == id || !ids.iter().any(|i| i == s))
        {
            return Ok(false);
        }
        let ev = match same {
            Some(s) => json!({ "ev": "link", "id": id, "same": s }),
            None => json!({ "ev": "link", "id": id, "other": true }),
        };
        // Prima ciò che è in coda (le pressioni), poi il collegamento.
        self.flush(&mut st)?;
        self.write(&ev)?;
        st.apply(&ev);
        Ok(true)
    }

    /// Chiude il MOB solo se chi chiude ha visto **tutte** le sue pressioni (`seen`). La chiusura
    /// vale solo quando è su disco; se la scrittura non riesce, il MOB resta e si mette in coda
    /// una riapertura (nel caso la riga di chiusura fosse finita su disco a metà).
    pub fn clear(&self, seen: &[String]) -> std::io::Result<Cleared> {
        let mut st = self.st.lock().unwrap();
        let Some(m) = st.mob() else {
            return Ok(Cleared::Nothing);
        };
        let ids = m.ids();
        if ids.iter().any(|i| !seen.contains(i)) {
            return Ok(Cleared::Changed(m));
        }
        let ev = json!({ "ev": "close", "ids": ids });
        let r = self.flush(&mut st).and_then(|_| self.write(&ev));
        if let Err(e) = r {
            st.queue.push(json!({ "ev": "reopen", "ids": ids }));
            return Err(e);
        }
        st.apply(&ev);
        Ok(Cleared::Closed(ids))
    }

    /// Chiude lo stato "sconosciuto" (confermato da chi è a bordo). Prima si rilegge il file: se
    /// ora si legge, i MOB che contiene tornano attivi. Le righe illeggibili restano nel file.
    pub fn clear_unknown(&self) -> std::io::Result<bool> {
        let mut st = self.st.lock().unwrap();
        if !st.read_error && st.damaged.is_empty() {
            return Ok(false);
        }
        if st.read_error
            && let Some(p) = &self.path
            && let Ok(mut fresh) = read_log(p)
        {
            // Il file ora si legge: si ricostruisce, più ciò che era solo in memoria.
            for ev in st.queue.clone() {
                fresh.apply(&ev);
            }
            for p in &st.presses {
                if !fresh.presses.iter().any(|x| x.id == p.id) {
                    fresh.presses.push(p.clone());
                }
            }
            fresh.queue = std::mem::take(&mut st.queue);
            *st = fresh;
            if !st.damaged.is_empty() {
                // Righe illeggibili appena scoperte: devono essere viste prima di confermarle.
                return Ok(true);
            }
        }
        if !st.damaged.is_empty() {
            let ev = json!({ "ev": "ack", "lines": st.damaged });
            self.flush(&mut st)?;
            self.write(&ev)?;
            st.apply(&ev);
        }
        // File ancora illeggibile: confermato solo in memoria (torna dopo un riavvio).
        st.read_error = false;
        Ok(true)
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

/// Aggiunge il punto di una pressione MOB ai waypoint (con l'id della pressione); se `dest`,
/// diventa la destinazione (fuori da ogni rotta).
pub fn add_mob(ud: &mut Value, pos: LatLon, t: u64, name: &str, mob_id: &str, dest: bool) -> Value {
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
    wp
}

/// Toglie i waypoint delle pressioni MOB chiuse (`ids`), e quelli MOB di versioni vecchie senza
/// id; un MOB arrivato nel frattempo resta. Se uno era la destinazione, non c'è più destinazione.
pub fn clear_mob(ud: &mut Value, ids: &[String]) -> bool {
    let Some(wps) = ud["wps"].as_array_mut() else {
        return false;
    };
    let gone = |w: &Value| {
        w["mob"].as_bool() == Some(true)
            && match w["mobId"].as_str() {
                Some(i) => ids.iter().any(|x| x == i),
                None => true,
            }
    };
    let removed: Vec<Value> = wps
        .iter()
        .filter(|w| gone(w))
        .map(|w| w["id"].clone())
        .collect();
    if removed.is_empty() {
        return false;
    }
    wps.retain(|w| !gone(w));
    if removed.contains(&ud["dest"]) {
        ud["dest"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    true
}

/// Oltre quest'età la posizione è solo "ultima nota": non diventa la destinazione da sola.
pub const MOB_DEST_MAX_AGE_MS: u64 = 120_000;

/// Una richiesta partita più di così dopo la pressione ha ora incerta.
pub const MOB_LATE_MS: u64 = 600_000;

/// Il punto di una pressione. Lo schermo manda la posizione che vedeva alla pressione, la sua
/// età misurata con il proprio orologio monotono (`fixAgeMs`) e quanto prima dell'invio è stata
/// premuta (`pressedAgoMs`; `clockUnverified` se non si è potuto misurare bene).
///
/// - Vale la posizione dello schermo. Il core la ritrova nella sua cronologia (`age_of`: età
///   adesso della posizione identica) e ne ricava l'età vera: se le due età non concordano vale
///   la maggiore e il punto è incerto; se non la ritrova, incerto.
/// - La posizione del core al momento della pressione (`fix_at`) si tiene sempre se diversa
///   (`alt`). Se è più recente di oltre 5 s, o lontana più di quanto la barca può fare, incerto.
/// - Senza posizione dello schermo: quella del core, incerta.
/// - Client vecchio (niente `pressedAgoMs`): la pressione è adesso, posizione del core.
pub fn press_point(
    b: &Value,
    fix_at: impl Fn(u64) -> Option<(LatLon, u64)>,
    age_of: impl Fn(LatLon) -> Option<u64>,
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
    let (pos, age, src, alt) = match screen {
        Some(sp) => {
            let s_age = b["fixAgeMs"].as_u64();
            // età vera secondo il core: età adesso meno il tempo dalla pressione
            let c_age = age_of(sp).map(|a| a.saturating_sub(ago));
            let age = match (s_age, c_age) {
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
            let mut alt = None;
            if let Some((cp, c_fix_age)) = core {
                if cp != sp {
                    alt = Some(cp);
                }
                let (d, _) = dist_brg(sp, cp);
                let a = age.unwrap_or(u64::MAX);
                let newer = a > c_fix_age.saturating_add(5000);
                let far = d > 25.0 + 8.0 * (a.min(3_600_000).abs_diff(c_fix_age) as f64 / 1000.0);
                if newer || far {
                    uncertain = true;
                }
            }
            (Some(sp), age, Some("schermo"), alt)
        }
        None => {
            if !legacy && core.is_some() {
                uncertain = true;
            }
            (
                core.map(|c| c.0),
                core.map(|c| c.1),
                core.map(|_| "core"),
                None,
            )
        }
    };
    MobPoint {
        pos,
        fix_age_ms: age,
        t: now.saturating_sub(ago),
        delay_ms: (!legacy).then_some(ago),
        uncertain,
        src,
        alt,
        sim: false,
    }
}

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    app.pos.poll(&app.bus);
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let name = b["name"]
        .as_str()
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    let id = press_id(b["id"].as_str());
    let mut point = press_point(&b, |ago| app.pos.at(ago), |p| app.pos.age_of(p), now_ms());
    point.sim = app.simulated;
    // Prima l'allarme, poi tutto il resto: un errore dopo non lo deve fermare.
    let (state, kind, saved) = app.mob.press(point.clone(), &name, &id);
    publish_mob(&app);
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
        if point.uncertain { ", incerta" } else { "" },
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
            .update(|ud| Some(add_mob(ud, p, point.t, &wname, &id, dest)))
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
/// = un'altra persona. Non cancella niente.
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
    match app.mob.link(id, same) {
        Ok(true) => {
            publish_mob(&app);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => err(StatusCode::CONFLICT, "Pressione non più attiva"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `{"ids": [...]}` chiude il MOB se gli id sono tutti quelli visti sullo schermo (altrimenti 409
/// e il MOB resta); `{"unknown": true}` chiude lo stato sconosciuto. Sono due cose separate.
async fn mob_clear(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    if b["unknown"].as_bool() == Some(true) {
        let r = app.mob.clear_unknown();
        publish_mob(&app);
        return match r {
            Ok(_) => {
                tracing::info!("stato MOB sconosciuto: confermato");
                Json(json!({ "ok": true, "unknown": app.mob.unknown() })).into_response()
            }
            Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
    }
    let Some(ids) = b["ids"].as_array() else {
        return err(
            StatusCode::BAD_REQUEST,
            "Mancano gli id del MOB da chiudere",
        );
    };
    let seen: Vec<String> = ids
        .iter()
        .filter_map(|i| i.as_str().map(String::from))
        .collect();
    let r = app.mob.clear(&seen);
    publish_mob(&app);
    match r {
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        Ok(Cleared::Changed(m)) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "changed": true, "mob": m.to_json(),
                         "error": "Nel frattempo è stata segnalata un'altra pressione MOB: l'allarme resta attivo" })),
        )
            .into_response(),
        Ok(Cleared::Nothing) => Json(json!({ "ok": true, "closed": false })).into_response(),
        Ok(Cleared::Closed(closing)) => {
            tracing::info!("MOB chiuso ({} pressioni)", closing.len());
            match app.userdata.update(|ud| clear_mob(ud, &closing).then_some(())) {
                Ok(_) => Json(json!({ "ok": true, "closed": true })).into_response(),
                // L'allarme è chiuso; resta solo il waypoint da togliere a mano.
                Err(e) => Json(json!({ "ok": true, "closed": true, "waypointError": e.to_string() }))
                    .into_response(),
            }
        }
    }
}

/// `alarm.mob`: il MOB in corso (con `unsaved`, `unknown`). Senza MOB e con lo stato
/// sconosciuto: solo `{unknown: true}`.
fn publish_mob(app: &Onboard) {
    let unknown = app.mob.unknown();
    let v = match app.mob.get() {
        Some(m) => {
            let mut v = m.to_json();
            v["unsaved"] = json!(app.mob.unsaved());
            v["unknown"] = json!(unknown);
            v
        }
        None if unknown => json!({ "unknown": true, "name": "STATO MOB SCONOSCIUTO" }),
        None => Value::Null,
    };
    app.bus.publish(&Source::new("mob", 20), [("alarm.mob", v)]);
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
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut n = 0u32;
        loop {
            tick.tick().await;
            app.pos.poll(&app.bus);
            n += 1;
            if n.is_multiple_of(4) {
                publish_anchor(&app);
                app.mob.retry_save();
                publish_mob(&app);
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
            sim: false,
        }
    }

    fn press(s: &MobStore, p: &MobPoint, id: &str) -> (Mob, Press) {
        let (m, k, saved) = s.press(p.clone(), "MOB", id);
        assert!(saved);
        (m.unwrap(), k)
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const FAR: LatLon = LatLon {
        lat: 43.8,
        lon: 10.3,
    };

    #[test]
    fn mob_waypoints() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        let wp = add_mob(&mut ud, P, 1000, "MOB 12:00", "aaaaaaaa", true);
        assert_eq!(wp["id"], json!(4));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        add_mob(&mut ud, FAR, 2000, "MOB 12:00 (2)", "bbbbbbbb", false);
        // chiusa solo la prima pressione: il punto della seconda resta
        assert!(clear_mob(&mut ud, &ids(&["aaaaaaaa"])));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 2);
        assert!(clear_mob(&mut ud, &ids(&["bbbbbbbb"])));
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert!(!clear_mob(&mut ud, &ids(&["bbbbbbbb"])));
    }

    #[test]
    fn presses_are_kept_linked_and_survive_restart() {
        let d = tmpdir("mob");
        let s = MobStore::new(Some(&d));
        let (m, k) = press(&s, &pt(Some(P), 1), "aaaaaaaa");
        assert_eq!(k, Press::First);
        let (m2, k2) = press(&s, &pt(Some(FAR), 2), "bbbbbbbb");
        assert_eq!(k2, Press::Another);
        assert_eq!(m2.first(), m.first());
        assert_eq!(m2.presses[1].1, Person::Pending);
        // ripetuta (rete): niente di nuovo
        assert_eq!(press(&s, &pt(Some(FAR), 2), "bbbbbbbb").1, Press::Repeated);
        // stessa persona: collegata, non cancellata
        assert!(s.link("bbbbbbbb", Some("aaaaaaaa")).unwrap());
        let m3 = s.get().unwrap();
        assert_eq!(m3.presses.len(), 2);
        assert_eq!(m3.persons(), 1);
        assert_eq!(m3.presses[1].1, Person::Same("aaaaaaaa".into()));
        // la prima non si collega a niente
        assert!(!s.link("aaaaaaaa", None).unwrap());
        // riavvio: tutto uguale
        assert_eq!(MobStore::new(Some(&d)).get().unwrap(), m3);
        assert_eq!(
            s.clear(&ids(&["aaaaaaaa", "bbbbbbbb"])).unwrap(),
            Cleared::Closed(ids(&["aaaaaaaa", "bbbbbbbb"]))
        );
        let s2 = MobStore::new(Some(&d));
        assert!(s2.get().is_none());
        // una richiesta già vista arrivata dopo la chiusura non riapre il MOB
        let (m, k, saved) = s2.press(pt(Some(FAR), 2), "x", "aaaaaaaa");
        assert_eq!(k, Press::AlreadyClosed);
        assert!(saved && m.is_none());
        // un MOB nuovo dopo la chiusura ha il suo primo punto
        let (m, k) = press(&s2, &pt(Some(FAR), 9), "cccccccc");
        assert_eq!(k, Press::First);
        assert_eq!(m.first().id, "cccccccc");
    }

    #[test]
    fn clear_only_what_was_seen() {
        let s = MobStore::new(Some(&tmpdir("seen")));
        press(&s, &pt(Some(P), 1), "aaaaaaaa");
        press(&s, &pt(Some(P), 2), "bbbbbbbb");
        assert!(matches!(
            s.clear(&ids(&["aaaaaaaa"])).unwrap(),
            Cleared::Changed(_)
        ));
        assert_eq!(press(&s, &pt(Some(P), 2), "bbbbbbbb").1, Press::Repeated);
        assert!(matches!(s.clear(&[]).unwrap(), Cleared::Changed(_)));
        assert!(matches!(
            s.clear(&ids(&["aaaaaaaa", "bbbbbbbb"])).unwrap(),
            Cleared::Closed(_)
        ));
        assert_eq!(s.clear(&ids(&["aaaaaaaa"])).unwrap(), Cleared::Nothing);
    }

    #[test]
    fn disk_errors_never_lose_or_close() {
        let d = tmpdir("disk");
        let s = MobStore::new(Some(&d));
        s.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        // pressione con il disco in errore: allarme sì, "salvata" no (lo schermo tiene la copia)
        let (m, k, saved) = s.press(pt(Some(P), 1), "MOB", "aaaaaaaa");
        assert!(m.is_some() && k == Press::First && !saved && s.unsaved());
        let (_, k, saved) = s.press(pt(Some(P), 1), "MOB", "aaaaaaaa");
        assert!(k == Press::Repeated && !saved);
        // chiusura con il disco in errore: non riesce, il MOB resta
        assert!(s.clear(&ids(&["aaaaaaaa"])).is_err());
        assert!(s.get().is_some());
        // il disco torna: si salva la pressione (e la riapertura di sicurezza)
        s.fail.store(false, std::sync::atomic::Ordering::Relaxed);
        s.retry_save();
        assert!(!s.unsaved());
        let (_, _, saved) = s.press(pt(Some(P), 1), "MOB", "aaaaaaaa");
        assert!(saved);
        let again = MobStore::new(Some(&d));
        assert_eq!(again.get().unwrap().ids(), ids(&["aaaaaaaa"]));
        // una chiusura finita su disco ma con errore dopo (sync): la riapertura la annulla
        let log = d.join("mob-log.jsonl");
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str("\n{\"ev\":\"close\",\"ids\":[\"aaaaaaaa\"]}\n{\"ev\":\"reopen\",\"ids\":[\"aaaaaaaa\"]}\n");
        std::fs::write(&log, text).unwrap();
        assert!(MobStore::new(Some(&d)).get().is_some());
    }

    #[test]
    fn torn_or_damaged_lines_are_unknown_and_kept() {
        let d = tmpdir("torn");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), "aaaaaaaa");
        let log = d.join("mob-log.jsonl");
        // blackout a metà di una riga, poi una riga non UTF-8
        let mut b = std::fs::read(&log).unwrap();
        b.extend_from_slice(b"\n{\"ev\":\"press\",\"id\":\"bbbb");
        std::fs::write(&log, &b).unwrap();
        let s2 = MobStore::new(Some(&d));
        assert!(s2.unknown());
        assert_eq!(s2.get().unwrap().ids(), ids(&["aaaaaaaa"]));
        // una nuova pressione si aggiunge su una riga nuova, il pezzo rotto resta
        press(&s2, &pt(Some(P), 2), "cccccccc");
        let s3 = MobStore::new(Some(&d));
        assert!(s3.unknown());
        assert_eq!(s3.get().unwrap().ids(), ids(&["aaaaaaaa", "cccccccc"]));
        // chiudere il MOB non chiude lo stato sconosciuto, e viceversa
        assert!(matches!(
            s3.clear(&ids(&["aaaaaaaa", "cccccccc"])).unwrap(),
            Cleared::Closed(_)
        ));
        assert!(s3.unknown());
        assert!(s3.clear_unknown().unwrap());
        assert!(!s3.unknown());
        let s4 = MobStore::new(Some(&d));
        assert!(!s4.unknown() && s4.get().is_none());
        assert!(
            std::fs::read(&log)
                .unwrap()
                .windows(4)
                .any(|w| w == b"bbbb")
        );
    }

    #[test]
    fn unreadable_log_rereads_before_ack() {
        let d = tmpdir("unread");
        // al posto del file una cartella: non si legge
        std::fs::create_dir_all(d.join("mob-log.jsonl")).unwrap();
        let s = MobStore::new(Some(&d));
        assert!(s.unknown() && s.get().is_none());
        // torna leggibile, con un MOB dentro: la conferma lo ritrova invece di perderlo
        std::fs::remove_dir(d.join("mob-log.jsonl")).unwrap();
        std::fs::write(
            d.join("mob-log.jsonl"),
            "{\"ev\":\"press\",\"id\":\"oldmob-01\",\"name\":\"MOB\",\"t\":5}\n",
        )
        .unwrap();
        assert!(s.clear_unknown().unwrap());
        assert!(!s.unknown());
        assert_eq!(s.get().unwrap().ids(), ids(&["oldmob-01"]));
    }

    #[test]
    fn ids_are_checked_and_stable() {
        assert!(valid_id("1d4aa8fd-ed6e-4e20-a996-ffe5f0a9ec61"));
        assert!(!valid_id("") && !valid_id("abc") && !valid_id(&"a".repeat(65)));
        assert!(!valid_id("aaaaaaaa\"x"));
        // id non valido: sempre lo stesso sostituto (niente doppioni ai nuovi tentativi)
        assert_eq!(press_id(Some("vecchio-1")), press_id(Some("vecchio-1")));
        assert_ne!(press_id(Some("vecchio-1")), press_id(Some("vecchio-2")));
        assert!(valid_id(&press_id(Some(&"x".repeat(200)))));
        assert_ne!(press_id(None), press_id(None));
        let s = MobStore::new(Some(&tmpdir("ids")));
        let long = "a".repeat(64);
        press(&s, &pt(None, 1), &long);
        assert_eq!(s.get().unwrap().ids(), vec![long.clone()]);
        s.clear(std::slice::from_ref(&long)).unwrap();
        assert_eq!(s.press(pt(None, 1), "MOB", &long).1, Press::AlreadyClosed);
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
        let req = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300 });
        // tutto concorda: certo, nessuna seconda posizione
        let p = press_point(&req, |_| Some((a, 300)), |_| Some(305), now);
        assert_eq!(
            (p.pos, p.alt, p.uncertain, p.fix_age_ms),
            (Some(a), None, false, Some(300))
        );
        assert_eq!((p.t, p.src), (999_995, Some("schermo")));
        // posizione del core vicina e più recente di poco: tenute entrambe, certo
        let p = press_point(&req, |_| Some((near, 100)), |_| Some(305), now);
        assert_eq!((p.alt, p.uncertain), (Some(near), false));
        // richiesta ferma (il core è già a 11): posizione dello schermo, l'altra tenuta, incerto
        let p = press_point(&req, |_| Some((b11, 100)), |_| Some(305), now);
        assert_eq!((p.pos, p.alt, p.uncertain), (Some(a), Some(b11), true));
        // posizione dello schermo vecchia di 100 s, il core ne ha una di 0,2 s: incerto
        let old = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 100_000 });
        let p = press_point(&old, |_| Some((near, 200)), |_| Some(100_005), now);
        assert!(p.uncertain && p.alt == Some(near));
        // lo schermo dice 0 ms, il core sa che quella posizione ha 10 minuti: vale 10 minuti, incerto
        let zero = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 0 });
        let p = press_point(&zero, |_| Some((a, 600_000)), |_| Some(600_005), now);
        assert_eq!((p.fix_age_ms, p.uncertain), (Some(600_000), true));
        // posizione mai vista dal core: incerta
        assert!(press_point(&req, |_| None, |_| None, now).uncertain);
        // orologio non verificato: posizione dello schermo, incerta
        let unv = json!({ "pressedAgoMs": -60000, "clockUnverified": true, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300 });
        let p = press_point(&unv, |_| Some((b11, 100)), |_| Some(305), now);
        assert!(p.pos == Some(a) && p.uncertain);
        // senza posizione dello schermo: quella del core, incerta
        let p = press_point(
            &json!({ "pressedAgoMs": 6000 }),
            |_| Some((a, 900)),
            |_| None,
            now,
        );
        assert_eq!((p.pos, p.src, p.uncertain), (Some(a), Some("core"), true));
        assert!(
            press_point(&json!({ "pressedAgoMs": 6000 }), |_| None, |_| None, now)
                .pos
                .is_none()
        );
        // client vecchio: posizione del core adesso, certa
        let p = press_point(
            &json!({ "name": "MOB" }),
            |_| Some((b11, 100)),
            |_| None,
            now,
        );
        assert_eq!((p.pos, p.uncertain), (Some(b11), false));
    }

    #[test]
    fn mob_without_fix_still_alarms() {
        let s = MobStore::new(None);
        let (m, _) = press(&s, &pt(None, 5), "nofix-001");
        let v = m.to_json();
        assert!(v["lat"].is_null() && v["fixAgeMs"].is_null());
        assert_eq!(v["t"], json!(5));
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
