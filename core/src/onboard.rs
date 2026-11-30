//! Sicurezza a bordo: uomo a mare (MOB) e allarme d'ancora, gestiti dal core così l'allarme
//! resta attivo anche se lo schermo si ricarica e tutti gli schermi vedono la stessa cosa.
//!
//! - MOB: `POST /api/v1/mob` accende l'allarme **sempre**, anche senza GPS: lo stato sta in
//!   `<data_dir>/mob.json`, separato dai waypoint, e si spegne solo con `POST /api/v1/mob/clear`
//!   che elenca le pressioni viste (una persona segnalata nel frattempo non si chiude).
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

// ---------- Uomo a mare ----------

#[derive(Clone, Debug, PartialEq)]
pub struct MobPoint {
    pub pos: Option<LatLon>,
    /// età della posizione al momento della pressione (ms)
    pub fix_age_ms: Option<u64>,
    /// ora della pressione (ms, ora di sistema: solo da mostrare)
    pub t: u64,
    /// quanto dopo la pressione è partita la richiesta (ms), se lo schermo l'ha detto
    pub delay_ms: Option<u64>,
    /// ora o posizione non affidabili: non diventa destinazione da sola
    pub uncertain: bool,
    /// da dove viene la posizione: "schermo" (vista alla pressione) o "core" (sua cronologia)
    pub src: Option<&'static str>,
    /// posizione del core diversa da quella dello schermo: si tengono entrambe
    pub alt: Option<LatLon>,
    /// il core usava il simulatore: posizione inventata
    pub sim: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mob {
    pub name: String,
    pub first: MobPoint,
    /// pressioni successive (altre persone): altri punti, il primo non cambia
    pub others: Vec<MobPoint>,
    /// id delle pressioni registrate: ripetere la stessa non crea un altro punto
    pub ids: Vec<String>,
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

impl Mob {
    pub fn to_json(&self) -> Value {
        let mut v = point_json(&self.first);
        v["name"] = json!(self.name);
        v["presses"] = json!(1 + self.others.len());
        v["others"] = json!(self.others.iter().map(point_json).collect::<Vec<_>>());
        v["ids"] = json!(self.ids);
        v
    }

    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            name: v["name"].as_str()?.to_string(),
            first: point_from(v),
            others: v["others"]
                .as_array()
                .map(|a| a.iter().map(point_from).collect())
                .unwrap_or_default(),
            ids: v["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// Un id di pressione accettato così com'è; gli altri (vuoti, lunghi, strani) si sostituiscono
/// con uno nuovo del core, restituito allo schermo per i tentativi successivi.
pub fn valid_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Esito di una pressione.
#[derive(Debug, PartialEq)]
pub enum Press {
    First,
    Another,
    /// stessa pressione già registrata nel MOB attivo (ripetuta dopo un errore di rete)
    Repeated,
    /// pressione di un MOB già chiuso: non lo si riapre
    AlreadyClosed,
}

/// Esito di una chiusura.
#[derive(Debug, PartialEq)]
pub enum Cleared {
    Closed,
    /// nessun MOB attivo
    Nothing,
    /// il MOB ha pressioni che chi chiude non ha visto: resta attivo
    Changed(Mob),
}

#[derive(Default)]
struct MobState {
    cur: Option<Mob>,
    /// mob.json c'è ma non si legge: non lo si tocca, lo stato di prima è sconosciuto
    main_bad: bool,
    /// lo stesso per mob-2.json (dove si salva finché mob.json è illeggibile)
    alt_bad: bool,
    /// il MOB in memoria non è ancora su disco (si riprova ogni secondo)
    unsaved: bool,
    /// id dei MOB **chiusi con successo**: una richiesta arrivata in ritardo non li riapre
    closed: Vec<String>,
}

/// Stato MOB su disco:
/// - `mob.json`: il MOB attivo, con gli id delle sue pressioni (un solo file, un solo salvataggio);
/// - `mob-2.json`: dove si salva un nuovo MOB finché `mob.json` è illeggibile (non lo si
///   sovrascrive mai); si rilegge all'avvio;
/// - `mob-closed.json`: id dei MOB chiusi.
///
/// Lo stato "sconosciuto" (file illeggibile) è separato dal MOB attivo: si chiude a parte.
pub struct MobStore {
    main: Option<PathBuf>,
    alt: Option<PathBuf>,
    closed_path: Option<PathBuf>,
    st: Mutex<MobState>,
}

impl MobStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let main = data_dir.map(|d| d.join("mob.json"));
        let alt = data_dir.map(|d| d.join("mob-2.json"));
        let closed_path = data_dir.map(|d| d.join("mob-closed.json"));
        let mut st = MobState::default();
        if let Some(p) = &main {
            match read_state(p, Mob::from_json) {
                Ok(m) => st.cur = m,
                Err(_) => st.main_bad = true,
            }
        }
        if let Some(p) = &alt {
            match read_state(p, Mob::from_json) {
                Ok(Some(m)) if st.cur.is_none() => st.cur = Some(m),
                Ok(Some(_)) => {
                    tracing::error!("mob-2.json e mob.json entrambi con un MOB: vale mob.json")
                }
                Ok(None) => {}
                Err(_) => st.alt_bad = true,
            }
        }
        if st.main_bad || st.alt_bad {
            tracing::error!("stato MOB sconosciuto: file illeggibile");
        }
        if let Some(p) = &closed_path {
            match read_state(p, |v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|i| i.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
            }) {
                Ok(Some(v)) => st.closed = v,
                Ok(None) => {}
                // Meglio rischiare di riaprire un MOB chiuso che perderne uno.
                Err(_) => tracing::error!("elenco dei MOB chiusi illeggibile: si riparte vuoto"),
            }
        }
        if let Some(m) = &st.cur {
            tracing::warn!("MOB ancora attivo dall'avvio precedente");
            // Chiusura interrotta (id già "chiusi" ma MOB ancora su disco): resta attivo.
            st.closed.retain(|i| !m.ids.contains(i));
        }
        let s = Self {
            main,
            alt,
            closed_path,
            st: Mutex::new(st),
        };
        // Un MOB rimasto in mob-2.json con mob.json di nuovo libero torna in mob.json.
        {
            let mut st = s.st.lock().unwrap();
            if !st.main_bad
                && st.cur.is_some()
                && s.main.as_ref().is_some_and(|p| !p.exists())
                && s.alt.as_ref().is_some_and(|p| p.exists())
            {
                let m = st.cur.clone().unwrap();
                let _ = s.save(&mut st, &m);
            }
        }
        Arc::new(s)
    }

    pub fn get(&self) -> Option<Mob> {
        self.st.lock().unwrap().cur.clone()
    }

    /// Un file di stato MOB non si legge: non si sa se c'era un MOB attivo.
    pub fn unknown(&self) -> bool {
        let st = self.st.lock().unwrap();
        st.main_bad || st.alt_bad
    }

    pub fn unsaved(&self) -> bool {
        self.st.lock().unwrap().unsaved
    }

    /// Salva il MOB in mob.json, o in mob-2.json se mob.json è illeggibile. Mai sopra un file
    /// illeggibile. Salvato in mob.json, una copia vecchia in mob-2.json si toglie.
    fn save(&self, st: &mut MobState, m: &Mob) -> std::io::Result<()> {
        let text = m.to_json().to_string();
        let r = match (&self.main, &self.alt) {
            (None, _) => Ok(()),
            (Some(p), alt) if !st.main_bad => write_atomic(p, &text).and_then(|_| match alt {
                Some(a) if !st.alt_bad => remove(a),
                _ => Ok(()),
            }),
            (_, Some(a)) if !st.alt_bad => write_atomic(a, &text),
            _ => Err(std::io::Error::other(
                "file di stato MOB illeggibili: non li sovrascrivo",
            )),
        };
        st.unsaved = r.is_err();
        r
    }

    /// Ogni secondo: se il MOB non è ancora su disco, si riprova.
    pub fn retry_save(&self) {
        let mut st = self.st.lock().unwrap();
        if !st.unsaved {
            return;
        }
        if let Some(m) = st.cur.clone()
            && self.save(&mut st, &m).is_ok()
        {
            tracing::info!("MOB salvato su disco");
        }
    }

    /// Una pressione del pulsante con il suo id (valido): il primo MOB, oppure un punto in più (il
    /// primo non cambia). Il MOB si salva **insieme al suo id**. Se il disco non risponde
    /// l'allarme parte lo stesso (in memoria). L'ultimo valore dice se **questa** pressione è su
    /// disco: solo allora lo schermo può buttare la sua copia.
    pub fn press(
        &self,
        p: MobPoint,
        name: &str,
        id: &str,
    ) -> (Option<Mob>, Press, std::io::Result<()>, bool) {
        let mut st = self.st.lock().unwrap();
        if st
            .cur
            .as_ref()
            .is_some_and(|m| m.ids.iter().any(|i| i == id))
        {
            let saved = !st.unsaved;
            return (st.cur.clone(), Press::Repeated, Ok(()), saved);
        }
        if st.closed.iter().any(|i| i == id) {
            return (st.cur.clone(), Press::AlreadyClosed, Ok(()), true);
        }
        let (mut next, kind) = match st.cur.clone() {
            Some(mut m) => {
                m.others.push(p);
                (m, Press::Another)
            }
            None => (
                Mob {
                    name: name.to_string(),
                    first: p,
                    others: vec![],
                    ids: vec![],
                },
                Press::First,
            ),
        };
        next.ids.push(id.to_string());
        st.cur = Some(next.clone());
        let r = self.save(&mut st, &next);
        let saved = r.is_ok();
        (Some(next), kind, r, saved)
    }

    /// Chiude il MOB, solo se chi chiude ha visto **tutte** le sue pressioni (`seen`): una
    /// persona segnalata nel frattempo non si chiude insieme alla prima. Ordine: id "chiusi" su
    /// disco, poi via i file del MOB, solo dopo via l'allarme. Se un passo non riesce il MOB resta
    /// attivo. Lo stato sconosciuto non c'entra (si chiude con `clear_unknown`).
    pub fn clear(&self, seen: &[String]) -> std::io::Result<Cleared> {
        let mut st = self.st.lock().unwrap();
        let Some(m) = st.cur.clone() else {
            return Ok(Cleared::Nothing);
        };
        if m.ids.iter().any(|i| !seen.contains(i)) {
            return Ok(Cleared::Changed(m));
        }
        let mut closed = st.closed.clone();
        closed.extend(m.ids.iter().cloned());
        let n = closed.len();
        if n > 500 {
            closed.drain(..n - 500);
        }
        if let Some(cp) = &self.closed_path {
            write_atomic(cp, &json!(closed).to_string())?;
        }
        st.closed = closed;
        if let Some(p) = &self.main
            && !st.main_bad
        {
            remove(p)?;
        }
        if let Some(p) = &self.alt
            && !st.alt_bad
        {
            remove(p)?;
        }
        st.cur = None;
        st.unsaved = false;
        Ok(Cleared::Closed)
    }

    /// Chiude lo stato "sconosciuto" (confermato da chi è a bordo): i file illeggibili si
    /// spostano da parte (rinomina: niente spazio richiesto, il contenuto resta). Un MOB attivo
    /// resta attivo e torna in mob.json.
    pub fn clear_unknown(&self) -> std::io::Result<bool> {
        let mut st = self.st.lock().unwrap();
        if !(st.main_bad || st.alt_bad) {
            return Ok(false);
        }
        let aside = |p: &Path| -> std::io::Result<()> {
            let to = p.with_extension(format!("json.illeggibile-chiuso-{}", now_ms()));
            match std::fs::rename(p, &to) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => sync_dir(p),
            }
        };
        if st.main_bad {
            if let Some(p) = &self.main {
                aside(p)?;
            }
            st.main_bad = false;
        }
        if st.alt_bad {
            if let Some(p) = &self.alt {
                aside(p)?;
            }
            st.alt_bad = false;
        }
        if let Some(m) = st.cur.clone() {
            let _ = self.save(&mut st, &m);
        }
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
        .route("/api/v1/mob/clear", post(mob_clear))
        .route("/api/v1/anchor", post(anchor))
        .with_state(app)
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// Aggiunge un punto MOB ai waypoint; il primo diventa destinazione (fuori da ogni rotta).
pub fn add_mob(ud: &mut Value, pos: LatLon, t: u64, name: &str, dest: bool) -> Value {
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
    let wp = json!({ "id": id, "name": name, "lat": pos.lat, "lon": pos.lon, "mob": true, "t": t });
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

/// Toglie i punti MOB dai waypoint; se uno era la destinazione, non c'è più destinazione.
pub fn clear_mob(ud: &mut Value) -> bool {
    let Some(wps) = ud["wps"].as_array_mut() else {
        return false;
    };
    let mob_ids: Vec<Value> = wps
        .iter()
        .filter(|w| w["mob"].as_bool() == Some(true))
        .map(|w| w["id"].clone())
        .collect();
    if mob_ids.is_empty() {
        return false;
    }
    wps.retain(|w| w["mob"].as_bool() != Some(true));
    if mob_ids.contains(&ud["dest"]) {
        ud["dest"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    true
}

/// Oltre quest'età la posizione è solo "ultima nota": non diventa la destinazione da sola.
pub const MOB_DEST_MAX_AGE_MS: u64 = 120_000;

/// Una richiesta partita più di così dopo la pressione (o con l'orologio dello schermo strano)
/// ha ora incerta: si registra, ma il punto non diventa destinazione da solo.
pub const MOB_LATE_MS: u64 = 600_000;

/// Distanza oltre la quale la posizione dello schermo e quella del core "non concordano":
/// 50 m più 10 m/s per ogni secondo di differenza fra le loro età.
fn disagree(a: (LatLon, u64), b: (LatLon, u64)) -> bool {
    let (d, _) = dist_brg(a.0, b.0);
    d > 50.0 + 10.0 * (a.1.abs_diff(b.1) as f64 / 1000.0)
}

/// Il punto di una pressione. Lo schermo manda ciò che vedeva **al momento della pressione**
/// (posizione con la sua età) e quanto prima dell'invio è stata premuta (`pressedAgoMs`, sul suo
/// orologio monotono; `clockUnverified` se non si può misurare bene).
///
/// - Vale **sempre** la posizione dello schermo: non dipende da orologi o da quanto la richiesta
///   resta in viaggio.
/// - La cronologia del core (`fix_at(ago)`) serve solo da controllo: se non concorda, si tengono
///   entrambe e il punto è incerto. Se lo schermo non aveva posizione, si usa quella del core, ma
///   il punto è incerto (la richiesta può essere arrivata in ritardo).
/// - Client vecchio (niente `pressedAgoMs`): la pressione è adesso, posizione del core.
pub fn press_point(b: &Value, fix_at: impl Fn(u64) -> Option<(LatLon, u64)>, now: u64) -> MobPoint {
    let legacy = b.get("pressedAgoMs").is_none();
    let raw = if legacy {
        0
    } else {
        b["pressedAgoMs"].as_i64().unwrap_or(-1)
    };
    let mut uncertain =
        !(0..=MOB_LATE_MS as i64).contains(&raw) || b["clockUnverified"].as_bool() == Some(true);
    let ago = raw.clamp(0, MOB_LATE_MS as i64 * 100) as u64;
    let screen = match (b["lat"].as_f64(), b["lon"].as_f64()) {
        (Some(lat), Some(lon))
            if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) =>
        {
            Some((
                LatLon { lat, lon },
                b["fixAgeMs"].as_u64().unwrap_or(u64::MAX),
            ))
        }
        _ => None,
    };
    let core = fix_at(ago);
    let (fix, src, alt) = match (screen, core) {
        (Some(s), Some(c)) if disagree(s, c) => {
            uncertain = true;
            (Some(s), Some("schermo"), Some(c.0))
        }
        (Some(s), _) => (Some(s), Some("schermo"), None),
        (None, Some(c)) => {
            uncertain |= !legacy;
            (Some(c), Some("core"), None)
        }
        (None, None) => (None, None, None),
    };
    MobPoint {
        pos: fix.map(|(p, _)| p),
        fix_age_ms: fix.map(|(_, a)| a).filter(|a| *a != u64::MAX),
        t: now.saturating_sub(ago),
        delay_ms: (!legacy).then_some(ago),
        uncertain,
        src,
        alt,
        sim: false,
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    app.pos.poll(&app.bus);
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let name = b["name"]
        .as_str()
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    let id = match b["id"].as_str() {
        Some(i) if valid_id(i) => i.to_string(),
        _ => format!(
            "core-{}-{}",
            now_ms(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
    };
    let mut point = press_point(&b, |ago| app.pos.at(ago), now_ms());
    point.sim = app.simulated;
    // Prima l'allarme, poi tutto il resto: un errore dopo non lo deve fermare.
    let (state, kind, disk, saved) = app.mob.press(point.clone(), &name, &id);
    if let Err(e) = &disk {
        tracing::error!("MOB: stato non salvato su disco: {e}");
    }
    publish_mob(&app);
    if matches!(kind, Press::Repeated | Press::AlreadyClosed) {
        return Json(
            json!({ "ok": true, "id": id, "first": false, "repeated": true, "saved": saved,
                            "closed": kind == Press::AlreadyClosed,
                            "mob": state.map(|m| m.to_json()) }),
        )
        .into_response();
    }
    let state = state.expect("MOB appena registrato");
    let first = kind == Press::First;
    tracing::warn!(
        "UOMO A MARE ({}): posizione {}{}",
        if first {
            "primo punto"
        } else {
            "punto in più"
        },
        match point.fix_age_ms {
            Some(a) => format!("di {} s prima della pressione", a / 1000),
            None => "non disponibile".into(),
        },
        match point.delay_ms {
            Some(d) if d > 2000 => format!(", richiesta partita {} s dopo", d / 1000),
            _ => String::new(),
        }
    );
    let mut wp_err = None;
    if let Some(p) = point.pos {
        let wname = if first {
            name.clone()
        } else {
            format!("{} ({})", name, state.others.len() + 1)
        };
        // Una posizione vecchia, incerta o simulata resta sulla carta, ma non cambia la destinazione.
        let dest = first
            && !point.uncertain
            && !point.sim
            && point.fix_age_ms.is_some_and(|a| a <= MOB_DEST_MAX_AGE_MS);
        if let Err(e) = app
            .userdata
            .update(|ud| Some(add_mob(ud, p, point.t, &wname, dest)))
        {
            tracing::warn!("MOB: waypoint non salvato: {e}");
            wp_err = Some(e.to_string());
        }
    }
    Json(
        json!({ "ok": true, "id": id, "first": first, "saved": saved, "mob": state.to_json(),
                 "diskError": disk.err().map(|e| e.to_string()), "waypointError": wp_err }),
    )
    .into_response()
}

/// `{"ids": [...]}` chiude il MOB se gli id sono tutti quelli visti sullo schermo (altrimenti 409
/// e il MOB resta); `{"unknown": true}` chiude lo stato sconosciuto. Sono due cose separate.
async fn mob_clear(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    if b["unknown"].as_bool() == Some(true) {
        return match app.mob.clear_unknown() {
            Ok(_) => {
                tracing::info!("stato MOB sconosciuto chiuso");
                publish_mob(&app);
                Json(json!({ "ok": true })).into_response()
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
    match app.mob.clear(&seen) {
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        Ok(Cleared::Changed(m)) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "changed": true, "mob": m.to_json(),
                         "error": "Nel frattempo è stata segnalata un'altra pressione MOB: l'allarme resta attivo" })),
        )
            .into_response(),
        Ok(Cleared::Nothing) => Json(json!({ "ok": true, "closed": false })).into_response(),
        Ok(Cleared::Closed) => {
            publish_mob(&app);
            tracing::info!("MOB chiuso");
            match app.userdata.update(|ud| clear_mob(ud).then_some(())) {
                Ok(_) => Json(json!({ "ok": true, "closed": true })).into_response(),
                // L'allarme è chiuso; resta solo il waypoint da togliere a mano.
                Err(e) => Json(json!({ "ok": true, "closed": true, "waypointError": e.to_string() }))
                    .into_response(),
            }
        }
    }
}

/// `alarm.mob`: il MOB attivo (con `unsaved`), e `unknown: true` se lo stato di prima non si
/// legge. Senza MOB e con lo stato sconosciuto: solo `{unknown: true}`.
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

    #[test]
    fn mob_waypoints() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        let wp = add_mob(&mut ud, P, 1000, "MOB 12:00", true);
        assert_eq!(wp["id"], json!(4));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        // un secondo punto non cambia la destinazione
        add_mob(
            &mut ud,
            LatLon {
                lat: 43.8,
                lon: 10.3,
            },
            2000,
            "MOB 12:00 (2)",
            false,
        );
        assert_eq!(ud["dest"], json!(4));
        assert!(clear_mob(&mut ud));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert!(!clear_mob(&mut ud));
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

    fn press(s: &MobStore, p: &MobPoint, name: &str, id: &str) -> (Mob, Press) {
        let (m, k, r, saved) = s.press(p.clone(), name, id);
        r.unwrap();
        assert!(saved);
        (m.unwrap(), k)
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn mob_first_point_stays_and_survives_restart() {
        let d = tmpdir("mob");
        let s = MobStore::new(Some(&d));
        let p1 = pt(Some(P), 1);
        let (m, k) = press(&s, &p1, "MOB 12:00", "aaaaaaaa");
        assert_eq!(k, Press::First);
        let far = pt(
            Some(LatLon {
                lat: 43.8,
                lon: 10.3,
            }),
            2,
        );
        let (m2, k2) = press(&s, &far, "ignorato", "bbbbbbbb");
        assert_eq!(k2, Press::Another);
        assert_eq!(m2.first, m.first);
        assert_eq!(m2.name, "MOB 12:00");
        assert_eq!(m2.others, vec![far.clone()]);
        // la stessa richiesta ripetuta (rete) non aggiunge punti
        let (m3, k3) = press(&s, &far, "x", "bbbbbbbb");
        assert_eq!(k3, Press::Repeated);
        assert_eq!(m3.others.len(), 1);
        // riavvio: lo stesso MOB, con il primo punto
        let again = MobStore::new(Some(&d)).get().unwrap();
        assert_eq!(again, m2);
        assert_eq!(again.to_json()["presses"], json!(2));
        assert_eq!(
            s.clear(&ids(&["aaaaaaaa", "bbbbbbbb"])).unwrap(),
            Cleared::Closed
        );
        assert!(MobStore::new(Some(&d)).get().is_none());
        // una richiesta già vista arrivata dopo la chiusura non riapre il MOB (anche dopo un riavvio)
        let s2 = MobStore::new(Some(&d));
        let (m, k, _, saved) = s2.press(far.clone(), "x", "aaaaaaaa");
        assert_eq!(k, Press::AlreadyClosed);
        assert!(saved && m.is_none() && s2.get().is_none());
    }

    #[test]
    fn clear_only_what_was_seen() {
        // A attivo; B segnalato mentre è aperta la conferma di chiusura di A
        let d = tmpdir("seen");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), "MOB", "aaaaaaaa");
        press(&s, &pt(Some(P), 2), "MOB", "bbbbbbbb");
        let r = s.clear(&ids(&["aaaaaaaa"])).unwrap();
        assert!(matches!(r, Cleared::Changed(_)));
        assert!(s.get().is_some());
        // B riprovato: è ancora nel MOB attivo, non "già chiuso"
        let (_, k, _, _) = s.press(pt(Some(P), 2), "MOB", "bbbbbbbb");
        assert_eq!(k, Press::Repeated);
        // una chiusura arrivata in ritardo (vuota) non chiude niente
        assert!(matches!(s.clear(&[]).unwrap(), Cleared::Changed(_)));
        assert_eq!(
            s.clear(&ids(&["aaaaaaaa", "bbbbbbbb"])).unwrap(),
            Cleared::Closed
        );
        assert_eq!(s.clear(&ids(&["aaaaaaaa"])).unwrap(), Cleared::Nothing);
    }

    #[test]
    fn ids_are_checked() {
        assert!(valid_id("1d4aa8fd-ed6e-4e20-a996-ffe5f0a9ec61"));
        assert!(!valid_id(""));
        assert!(!valid_id("abc"));
        assert!(!valid_id(&"a".repeat(65)));
        assert!(!valid_id("aaaaaaaa\"x"));
        // id lungo 64: salvato intero, una ripetizione dopo la chiusura non riapre
        let s = MobStore::new(Some(&tmpdir("ids")));
        let long = "a".repeat(64);
        press(&s, &pt(None, 1), "MOB", &long);
        assert_eq!(s.get().unwrap().ids, vec![long.clone()]);
        s.clear(std::slice::from_ref(&long)).unwrap();
        assert_eq!(s.press(pt(None, 1), "MOB", &long).1, Press::AlreadyClosed);
    }

    #[test]
    fn screen_position_always_wins() {
        let now = 1_000_000;
        let at_press = LatLon {
            lat: 10.0,
            lon: 10.0,
        };
        let later = LatLon {
            lat: 11.0,
            lon: 10.0,
        };
        // richiesta rimasta ferma: per il core la pressione è "adesso" e la barca è già a 11
        let stalled = |_ago: u64| Some((later, 100));
        let b = json!({ "pressedAgoMs": 5, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300 });
        let p = press_point(&b, stalled, now);
        assert_eq!(
            (p.pos, p.src, p.alt),
            (Some(at_press), Some("schermo"), Some(later))
        );
        assert!(p.uncertain, "posizioni discordi: incerto, non destinazione");
        // posizioni che concordano: certo
        let same = |_ago: u64| Some((at_press, 250));
        let p = press_point(&b, same, now);
        assert_eq!((p.pos, p.alt, p.uncertain), (Some(at_press), None, false));
        assert_eq!((p.t, p.fix_age_ms), (999_995, Some(300)));
        // orologio tornato indietro dopo un ricaricamento: posizione dello schermo, incerta
        let b = json!({ "pressedAgoMs": -60000, "clockUnverified": true, "lat": 10.0, "lon": 10.0, "fixAgeMs": 300 });
        let p = press_point(&b, stalled, now);
        assert_eq!(p.pos, Some(at_press));
        assert!(p.uncertain);
        // lo schermo non aveva posizione: quella del core, ma incerta
        let p = press_point(&json!({ "pressedAgoMs": 6000 }), same, now);
        assert_eq!(
            (p.pos, p.src, p.uncertain),
            (Some(at_press), Some("core"), true)
        );
        let p = press_point(&json!({ "pressedAgoMs": 6000 }), |_| None, now);
        assert!(p.pos.is_none() && p.src.is_none());
        // richiesta vecchissima: incerta
        assert!(press_point(&json!({ "pressedAgoMs": 3_600_000 }), |_| None, now).uncertain);
        // client vecchio: posizione del core adesso
        let p = press_point(&json!({ "name": "MOB" }), stalled, now);
        assert_eq!((p.pos, p.uncertain), (Some(later), false));
    }

    #[test]
    fn mob_never_saved_is_not_taken_as_closed() {
        // Interruzione prima del salvataggio di mob.json: l'id non è da nessuna parte, quindi
        // ripetendo la richiesta il MOB si registra (non "già chiuso").
        let d = tmpdir("crash");
        let s = MobStore::new(Some(&d));
        let (_, k, _, _) = s.press(pt(Some(P), 1), "MOB", "xxxxxxxx");
        assert_eq!(k, Press::First);
        std::fs::remove_file(d.join("mob.json")).unwrap();
        let s2 = MobStore::new(Some(&d));
        let (m, k, _, _) = s2.press(pt(Some(P), 1), "MOB", "xxxxxxxx");
        assert_eq!(k, Press::First);
        assert!(m.is_some());
        assert_eq!(
            MobStore::new(Some(&d)).get().unwrap().ids,
            ids(&["xxxxxxxx"])
        );
    }

    #[test]
    fn non_utf8_state_is_copied_first() {
        let d = tmpdir("utf8");
        std::fs::write(d.join("mob.json"), b"{\"name\":\"\xff\"}").unwrap();
        let m = MobStore::new(Some(&d));
        assert!(m.unknown());
        assert_eq!(
            std::fs::read(d.join("mob.json")).unwrap(),
            b"{\"name\":\"\xff\"}"
        );
        assert!(std::fs::read_dir(&d).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains("illeggibile")
        }));
    }

    #[test]
    fn mob_without_fix_still_alarms() {
        let s = MobStore::new(None);
        let (m, _) = press(&s, &pt(None, 5), "MOB", "nofix-001");
        let v = m.to_json();
        assert!(v["lat"].is_null() && v["fixAgeMs"].is_null());
        assert_eq!(v["t"], json!(5));
        assert!(s.get().is_some());
    }

    #[test]
    fn unknown_state_is_separate_from_new_mob() {
        let d = tmpdir("bad");
        std::fs::write(d.join("mob.json"), "{\"name\":").unwrap();
        std::fs::write(d.join("anchor.json"), "").unwrap();
        let m = MobStore::new(Some(&d));
        assert!(m.get().is_none() && m.unknown());
        let a = AnchorStore::new(Some(&d));
        assert!(a.get().is_none() && a.unknown());
        // il file illeggibile resta, con una copia
        assert!(d.join("mob.json").exists());
        // un nuovo MOB: salvato a parte, mob.json non si tocca, lo stato sconosciuto resta
        press(&m, &pt(Some(P), 1), "MOB", "newmob-01");
        assert_eq!(
            std::fs::read_to_string(d.join("mob.json")).unwrap(),
            "{\"name\":"
        );
        assert!(m.unknown());
        // riavvio: il nuovo MOB c'è ancora e lo stato resta sconosciuto
        let m2 = MobStore::new(Some(&d));
        assert!(m2.unknown() && m2.get().is_some());
        // chiudere il nuovo MOB non chiude lo stato sconosciuto
        assert_eq!(m2.clear(&ids(&["newmob-01"])).unwrap(), Cleared::Closed);
        assert!(m2.unknown());
        assert!(MobStore::new(Some(&d)).unknown());
        // chiuso a parte: il file si sposta (il contenuto resta)
        assert!(m2.clear_unknown().unwrap());
        assert!(!m2.unknown() && !d.join("mob.json").exists());
        assert!(!MobStore::new(Some(&d)).unknown());
    }

    #[test]
    fn unknown_cleared_keeps_active_mob() {
        let d = tmpdir("bad2");
        std::fs::write(d.join("mob.json"), "x").unwrap();
        let m = MobStore::new(Some(&d));
        press(&m, &pt(Some(P), 1), "MOB", "keepme-01");
        assert!(m.clear_unknown().unwrap());
        // il MOB è ora in mob.json, non più in mob-2.json
        assert!(d.join("mob.json").exists() && !d.join("mob-2.json").exists());
        let again = MobStore::new(Some(&d));
        assert!(!again.unknown());
        assert_eq!(again.get().unwrap().ids, ids(&["keepme-01"]));
    }

    #[test]
    fn clear_failure_keeps_mob_active() {
        let d = tmpdir("clear");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), "MOB", "clearf-01");
        // al posto del file una cartella non vuota: la cancellazione non riesce
        std::fs::remove_file(d.join("mob.json")).unwrap();
        std::fs::create_dir_all(d.join("mob.json").join("x")).unwrap();
        assert!(s.clear(&ids(&["clearf-01"])).is_err());
        assert!(s.get().is_some());
        // ripetere la pressione: ancora attiva, non "già chiusa"
        assert_eq!(
            s.press(pt(Some(P), 1), "MOB", "clearf-01").1,
            Press::Repeated
        );
    }

    #[test]
    fn interrupted_clear_keeps_mob_after_restart() {
        // id già scritti come chiusi ma mob.json ancora lì (interruzione): al riavvio resta attivo
        let d = tmpdir("intr");
        let s = MobStore::new(Some(&d));
        press(&s, &pt(Some(P), 1), "MOB", "intrpt-01");
        std::fs::write(d.join("mob-closed.json"), "[\"intrpt-01\"]").unwrap();
        let s2 = MobStore::new(Some(&d));
        assert!(s2.get().is_some());
        assert_eq!(
            s2.press(pt(Some(P), 1), "MOB", "intrpt-01").1,
            Press::Repeated
        );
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
