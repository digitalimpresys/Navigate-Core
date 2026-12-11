//! Allarmi del core senza un punto sulla carta: fondale basso, batteria scarica, GPS perso,
//! arrivo al waypoint, vento forte, temperatura del motore, ingressi digitali della 8DI8DO
//! (sentina, motore caldo, porta aperta…: ognuno col suo nome e il suo ritardo).
//! (Uomo a mare e ancora stanno in `onboard`, il rischio di collisione nel ciclo del traffico.)
//!
//! Le soglie si impostano in Setup → Allarmi (sezione "alarms" di setup.json); senza
//! impostazioni valgono quelle predefinite qui sotto. Ogni allarme:
//! - parte solo se la condizione dura un po' (un'onda o l'avviamento del motore non lo fanno
//!   suonare) e finisce solo con un margine sopra la soglia (niente allarme che va e viene);
//! - se il dato smette di arrivare mentre l'allarme è acceso, l'allarme resta con "stale";
//! - quando parte e quando finisce si scrive una voce nel giornale di bordo (anche per l'ancora
//!   che ara e il rischio di collisione, che nascono altrove).
//!
//! Pubblica `alarm.depth` = `{depth, min, since, stale?}`, `alarm.battery` =
//! `{list: [{id, name, role, v, min}], since, stale?}`, `alarm.gps` = `{since, ageS}`, `alarm.arrival` = `{name, next, since}` (per un minuto),
//! `alarm.xte` = `{xte, maxM, route, since, stale?}` (metri, >0 a dritta), `alarm.wind` = `{speed, gust, maxKn, kind, since, stale?}` (m/s; kind "true" o "apparent"),
//! `alarm.engine` = `{temp, max, overTemp, since, stale?}` (°C), `alarm.inputs` =
//! `{list: [{id, name, level, since, stale?}], since}` (level "alarm" o "warn"), o null.
//! Con "Prova" in Setup → Allarmi (`POST /api/v1/alarms/test {kind}`) un allarme finto con
//! `test: true` compare per 30 secondi su tutti gli schermi, senza voci nel giornale.
//! Suono e "Silenzia" li fa ogni schermo (ui/js/safety.js).

use crate::bus::{Bus, Source, now_ms};
use crate::logbook::Logbook;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Un dato più vecchio di così non vale più.
const FRESH_MS: u64 = 10_000;
/// Fondale sotto la soglia per almeno così prima dell'allarme.
const DEPTH_ON_MS: u64 = 3_000;
/// …e sopra soglia + margine per così prima che finisca.
const DEPTH_OFF_MS: u64 = 5_000;
/// Batteria sotto la soglia per almeno così (l'avviamento del motore dura pochi secondi).
const BAT_ON_MS: u64 = 30_000;
const BAT_OFF_MS: u64 = 30_000;
const BAT_MARGIN_V: f64 = 0.2;
/// L'avviso di arrivo resta per così.
const ARRIVAL_SHOW_MS: u64 = 60_000;
/// Vento sopra la soglia per così (una raffica sola non basta) e sotto soglia − margine per così.
const WIND_ON_MS: u64 = 10_000;
const WIND_OFF_MS: u64 = 60_000;
const WIND_MARGIN_KN: f64 = 3.0;
/// Raffica più forte negli ultimi 10 minuti.
const GUST_WINDOW_MS: u64 = 600_000;
const KN: f64 = 1852.0 / 3600.0;
/// Fuori rotta oltre la soglia per così, e rientrati sotto l'80% della soglia per così.
const XTE_ON_MS: u64 = 10_000;
const XTE_OFF_MS: u64 = 10_000;
/// Motore caldo per così, e tornato sotto soglia − margine per così.
const ENGINE_ON_MS: u64 = 5_000;
const ENGINE_OFF_MS: u64 = 30_000;
const ENGINE_MARGIN_C: f64 = 3.0;
/// Un ingresso d'allarme tornato normale finisce dopo così (un galleggiante balla con le onde).
const INPUT_OFF_MS: u64 = 10_000;
/// Un allarme di prova dura così.
pub const TEST_MS: u64 = 30_000;

/// Allarmi di cui si scrive nel giornale anche la fine (e il testo della voce).
const ENDS: [(&str, &str); 9] = [
    ("alarm.depth", "Fine allarme fondale basso"),
    ("alarm.wind", "Fine allarme vento forte"),
    ("alarm.xte", "Di nuovo sulla rotta"),
    ("alarm.engine", "Fine allarme temperatura motore"),
    ("alarm.inputs", "Fine allarme ingressi"),
    ("alarm.battery", "Fine allarme batteria scarica"),
    ("alarm.gps", "Posizione GPS di nuovo presente"),
    ("alarm.anchor", "Fine allarme ancora"),
    ("lora.alarm", "Fine rischio collisione"),
];

/// Le soglie, da Setup → Allarmi.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub depth_on: bool,
    /// metri sotto la superficie (o sotto la chiglia, secondo la correzione del trasduttore)
    pub depth_min: f64,
    pub battery_on: bool,
    /// None = in base al tipo di batteria (vedi `default_min`)
    pub house_min: Option<f64>,
    pub engine_min: Option<f64>,
    pub gps_on: bool,
    /// secondi senza posizione prima dell'allarme
    pub gps_after_s: f64,
    pub arrival_on: bool,
    /// fuori rotta: metri di scarto dalla tratta seguita
    pub xte_on: bool,
    pub xte_max_m: f64,
    pub wind_on: bool,
    /// nodi di vento (reale se c'è, altrimenti apparente)
    pub wind_max_kn: f64,
    pub engine_on: bool,
    /// °C dell'acqua di raffreddamento
    pub engine_max_c: f64,
    /// ingressi digitali usati come allarmi
    pub inputs: Vec<InputAlarm>,
}

/// Un ingresso della 8DI8DO usato come allarme (Setup → Allarmi → Ingressi).
#[derive(Clone, Debug, PartialEq)]
pub struct InputAlarm {
    /// "I1"…"I8"
    pub id: String,
    pub name: String,
    /// allarme quando l'ingresso è aperto (contatto normalmente chiuso) invece che chiuso
    pub when_open: bool,
    /// soglia di intervento: secondi in cui l'ingresso deve restare attivo
    pub delay_s: f64,
    /// "alarm" (suono continuo) o "warn" (avviso, un suono breve)
    pub level: &'static str,
    /// Tipo "pompa": il contatto dice "pompa accesa" (es. dal relè della pompa di sentina) e
    /// l'allarme scatta se resta accesa più di `pump_max_min` minuti o parte più di
    /// `pump_max_starts` volte in un'ora (entra acqua). `delay_s` allora non conta.
    pub pump: bool,
    pub pump_max_min: f64,
    pub pump_max_starts: u32,
}

impl InputAlarm {
    fn from_json(v: &Value) -> Option<Self> {
        let id = v["id"].as_str().filter(|i| input_path(i).is_some())?;
        if v["on"].as_bool() == Some(false) {
            return None;
        }
        let name = v["name"].as_str().unwrap_or("").trim();
        Some(InputAlarm {
            id: id.to_string(),
            name: if name.is_empty() {
                format!("Ingresso {id}")
            } else {
                name.chars().take(40).collect()
            },
            when_open: v["when"].as_str() == Some("open"),
            delay_s: num_in(&v["delayS"], 0.0, 3600.0).unwrap_or(5.0),
            level: if v["level"].as_str() == Some("warn") {
                "warn"
            } else {
                "alarm"
            },
            pump: v["mode"].as_str() == Some("pump"),
            pump_max_min: num_in(&v["pumpMaxMin"], 0.0, 240.0).unwrap_or(3.0),
            pump_max_starts: num_in(&v["pumpMaxStarts"], 0.0, 120.0).map_or(6, |x| x as u32),
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            depth_on: true,
            depth_min: 3.0,
            battery_on: true,
            house_min: None,
            engine_min: None,
            gps_on: true,
            gps_after_s: 30.0,
            arrival_on: true,
            xte_on: true,
            xte_max_m: 100.0,
            wind_on: true,
            wind_max_kn: 25.0,
            engine_on: true,
            engine_max_c: 95.0,
            inputs: vec![],
        }
    }
}

/// "I3" → dato del bus della scheda master (`io.master.di3`); solo ingressi esistenti.
pub fn input_path(id: &str) -> Option<String> {
    let n: u32 = id.strip_prefix('I')?.parse().ok()?;
    (1..=8).contains(&n).then(|| format!("io.master.di{n}"))
}

fn num_in(v: &Value, lo: f64, hi: f64) -> Option<f64> {
    v.as_f64()
        .filter(|x| x.is_finite() && (lo..=hi).contains(x))
}

impl Settings {
    pub fn from_json(v: &Value) -> Self {
        let d = Settings::default();
        Settings {
            depth_on: v["depthOn"].as_bool().unwrap_or(d.depth_on),
            depth_min: num_in(&v["depthMin"], 0.5, 100.0).unwrap_or(d.depth_min),
            battery_on: v["batteryOn"].as_bool().unwrap_or(d.battery_on),
            house_min: num_in(&v["houseMin"], 5.0, 60.0),
            engine_min: num_in(&v["engineMin"], 5.0, 60.0),
            gps_on: v["gpsOn"].as_bool().unwrap_or(d.gps_on),
            gps_after_s: num_in(&v["gpsAfterS"], 5.0, 600.0).unwrap_or(d.gps_after_s),
            arrival_on: v["arrivalOn"].as_bool().unwrap_or(d.arrival_on),
            xte_on: v["xteOn"].as_bool().unwrap_or(d.xte_on),
            xte_max_m: num_in(&v["xteMaxM"], 10.0, 5000.0).unwrap_or(d.xte_max_m),
            wind_on: v["windOn"].as_bool().unwrap_or(d.wind_on),
            wind_max_kn: num_in(&v["windMaxKn"], 8.0, 80.0).unwrap_or(d.wind_max_kn),
            engine_on: v["engineOn"].as_bool().unwrap_or(d.engine_on),
            engine_max_c: num_in(&v["engineMaxC"], 50.0, 130.0).unwrap_or(d.engine_max_c),
            inputs: v["inputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(InputAlarm::from_json)
                .fold(vec![], |mut acc: Vec<InputAlarm>, a| {
                    if !acc.iter().any(|x| x.id == a.id) {
                        acc.push(a);
                    }
                    acc
                }),
        }
    }
    fn load() -> Self {
        Settings::from_json(&crate::setup::section("alarms"))
    }
}

/// Tensione sotto cui una batteria è da ricaricare (a riposo circa 20-30 % di carica).
pub fn default_min(chem: &str, volts: f64) -> f64 {
    let per12 = if chem == "lifepo4" { 12.8 } else { 11.8 };
    per12 * (volts / 12.0).round().max(1.0)
}

/// Una batteria da controllare e il dato che dà la sua tensione.
#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    pub id: String,
    pub name: String,
    pub role: String,
    pub path: String,
    pub min: f64,
}

/// Le batterie del Setup (Impianto elettrico). Con un tester o BMS Bluetooth la tensione è la
/// sua; senza, quella generale di servizi o motore (NMEA 2000), una volta sola per uso.
pub fn batteries(power: &Value, s: &Settings) -> Vec<Battery> {
    let role_min = |role: &str| {
        if role == "engine" {
            s.engine_min
        } else {
            s.house_min
        }
    };
    let mut out: Vec<Battery> = vec![];
    for b in power["batteries"].as_array().into_iter().flatten() {
        let role = match b["role"].as_str() {
            Some(r @ ("house" | "engine")) => r,
            _ => continue,
        };
        let mac = crate::ble::mac_id(b["mac"].as_str().unwrap_or(""));
        let path = if mac.len() == 12 && b["monitor"].as_str().is_some_and(|m| m != "none") {
            format!("elec.ble.{mac}.v")
        } else {
            format!("elec.battery.{role}.voltage")
        };
        if out.iter().any(|x| x.path == path) {
            continue;
        }
        let volts = b["volts"].as_f64().unwrap_or(12.0);
        out.push(Battery {
            id: b["id"].as_str().unwrap_or(role).to_string(),
            name: b["name"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(if role == "engine" {
                    "Motore"
                } else {
                    "Servizi"
                })
                .to_string(),
            role: role.to_string(),
            path,
            min: role_min(role)
                .unwrap_or_else(|| default_min(b["chem"].as_str().unwrap_or("lead"), volts)),
        });
    }
    if out.is_empty() {
        for (role, name) in [("house", "Servizi"), ("engine", "Motore")] {
            out.push(Battery {
                id: role.into(),
                name: name.into(),
                role: role.into(),
                path: format!("elec.battery.{role}.voltage"),
                min: role_min(role).unwrap_or(default_min("lead", 12.0)),
            });
        }
    }
    out
}

/// Quello che il controllo legge a ogni giro.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub now: u64,
    /// fondale fresco
    pub depth: Option<f64>,
    /// tensioni fresche, per percorso del dato
    pub volts: HashMap<String, f64>,
    /// istante dell'ultima posizione valida
    pub pos_ts: Option<u64>,
    /// destinazione (`route.nextWp`) e distanza (`route.dtw`), fresche
    pub next_wp: Option<Value>,
    pub dtw: Option<f64>,
    /// scarto dalla tratta (`route.xte`, metri) e nome della rotta seguita, freschi
    pub xte: Option<f64>,
    pub route: Option<String>,
    /// vento fresco (m/s) e se è il reale ("true") o l'apparente ("apparent")
    pub wind: Option<(f64, &'static str)>,
    /// temperatura dell'acqua del motore (°C) e avviso "temperatura alta" del motore, freschi
    pub engine_temp: Option<f64>,
    pub engine_flag: Option<bool>,
    /// ingressi delle schede, freschi ("I1" → acceso)
    pub inputs: HashMap<String, bool>,
}

#[derive(Default, Debug)]
struct Timer {
    /// da quando la condizione di accensione (o di spegnimento) dura
    cond_since: Option<u64>,
    on_since: Option<u64>,
}

impl Timer {
    /// `bad`: sotto soglia; `good`: sopra soglia + margine; nessuno dei due: in mezzo o senza dato.
    fn step(&mut self, bad: bool, good: bool, on_ms: u64, off_ms: u64, now: u64) -> bool {
        let want = if self.on_since.is_some() { good } else { bad };
        if want {
            let since = *self.cond_since.get_or_insert(now);
            let wait = if self.on_since.is_some() {
                off_ms
            } else {
                on_ms
            };
            if now.saturating_sub(since) >= wait {
                self.on_since = if self.on_since.is_some() {
                    None
                } else {
                    Some(now)
                };
                self.cond_since = None;
                return true;
            }
        } else {
            self.cond_since = None;
        }
        false
    }
    fn reset(&mut self) {
        *self = Timer::default();
    }
}

#[derive(Default, Debug)]
pub struct State {
    depth: Timer,
    depth_last: Option<f64>,
    bats: HashMap<String, (Timer, Option<f64>)>,
    gps_since: Option<u64>,
    had_fix: bool,
    /// destinazione del giro prima: (chiave, nome, indice nella rotta)
    wp: Option<(String, String, Option<u64>)>,
    /// arrivo già segnalato per questa destinazione (chiave)
    arrived: Option<String>,
    /// avviso di arrivo in corso: (nome, prossimo, da quando)
    arrival: Option<(String, Option<String>, u64)>,
    xte: Timer,
    xte_last: Option<f64>,
    wind: Timer,
    /// (istante, m/s) degli ultimi 10 minuti, per la raffica
    gusts: std::collections::VecDeque<(u64, f64)>,
    wind_last: Option<(f64, &'static str)>,
    engine: Timer,
    engine_last: Option<f64>,
    engine_flag_last: bool,
    /// per ingresso ("I1"): ritardo
    inputs: HashMap<String, Timer>,
    /// per ingresso di tipo pompa
    pumps: HashMap<String, Pump>,
}

#[derive(Default, Debug)]
struct Pump {
    was: Option<bool>,
    on_since: Option<u64>,
    starts: std::collections::VecDeque<u64>,
    /// allarme in corso: (motivo "run" o "starts", da quando)
    alarm: Option<(&'static str, u64)>,
}

impl Pump {
    /// Un giro della pompa; restituisce il motivo dell'allarme appena partito.
    fn step(&mut self, a: &InputAlarm, on: Option<bool>, now: u64) -> Option<&'static str> {
        if let Some(p) = on {
            if p && self.was == Some(false) {
                self.starts.push_back(now);
            }
            if p {
                self.on_since.get_or_insert(now);
            } else {
                self.on_since = None;
            }
            self.was = Some(p);
        }
        while self
            .starts
            .front()
            .is_some_and(|t| now.saturating_sub(*t) > 3_600_000)
        {
            self.starts.pop_front();
        }
        let run = a.pump_max_min > 0.0
            && self
                .on_since
                .is_some_and(|t| now.saturating_sub(t) as f64 >= a.pump_max_min * 60_000.0);
        let often = a.pump_max_starts > 0 && self.starts.len() as u32 > a.pump_max_starts;
        let reason = if run {
            Some("run")
        } else if often {
            Some("starts")
        } else {
            None
        };
        match (reason, self.alarm) {
            (Some(r), None) => {
                self.alarm = Some((r, now));
                Some(r)
            }
            (Some(r), Some((_, since))) => {
                self.alarm = Some((r, since));
                None
            }
            (None, _) => {
                self.alarm = None;
                None
            }
        }
    }
}

fn wp_key(w: &Value) -> Option<String> {
    Some(format!(
        "{}|{:.6}|{:.6}",
        w["name"].as_str().unwrap_or(""),
        w["lat"].as_f64()?,
        w["lon"].as_f64()?
    ))
}

/// Un giro: i valori da pubblicare e le voci per il giornale (solo quando un allarme parte).
pub fn step(
    st: &mut State,
    s: &Settings,
    bats: &[Battery],
    i: &Input,
) -> (Vec<(&'static str, Value)>, Vec<String>) {
    let mut log = vec![];
    let fmt = |v: f64| format!("{v:.1}").replace('.', ",");

    // Fondale
    let depth = if !s.depth_on {
        st.depth.reset();
        Value::Null
    } else {
        let margin = (s.depth_min * 0.1).max(0.3);
        let bad = i.depth.is_some_and(|d| d < s.depth_min);
        let good = i.depth.is_some_and(|d| d >= s.depth_min + margin);
        if st.depth.step(bad, good, DEPTH_ON_MS, DEPTH_OFF_MS, i.now) && st.depth.on_since.is_some()
        {
            log.push(format!(
                "Fondale basso: {} m (soglia {} m)",
                fmt(i.depth.unwrap_or(0.0)),
                fmt(s.depth_min)
            ));
        }
        if i.depth.is_some() {
            st.depth_last = i.depth;
        }
        match st.depth.on_since {
            Some(since) => json!({ "depth": st.depth_last.map(|d| (d * 10.0).round() / 10.0),
                "min": s.depth_min, "since": since, "stale": i.depth.is_none() }),
            None => Value::Null,
        }
    };

    // Batterie
    st.bats
        .retain(|k, _| s.battery_on && bats.iter().any(|b| &b.id == k));
    let mut list = vec![];
    let mut since_min: Option<u64> = None;
    let mut stale = false;
    if s.battery_on {
        for b in bats {
            let v = i.volts.get(&b.path).copied();
            let (t, last) = st.bats.entry(b.id.clone()).or_default();
            let bad = v.is_some_and(|v| v < b.min);
            let good = v.is_some_and(|v| v >= b.min + BAT_MARGIN_V);
            if t.step(bad, good, BAT_ON_MS, BAT_OFF_MS, i.now) && t.on_since.is_some() {
                log.push(format!(
                    "Batteria {} scarica: {} V (soglia {} V)",
                    b.name,
                    fmt(v.unwrap_or(0.0)),
                    fmt(b.min)
                ));
            }
            if v.is_some() {
                *last = v;
            }
            if let Some(since) = t.on_since {
                since_min = Some(since_min.map_or(since, |m| m.min(since)));
                stale |= v.is_none();
                list.push(json!({ "id": b.id, "name": b.name, "role": b.role,
                    "v": last.map(|v| (v * 100.0).round() / 100.0), "min": b.min }));
            }
        }
    }
    let battery = match since_min {
        Some(since) => json!({ "list": list, "since": since, "stale": stale }),
        None => Value::Null,
    };

    // GPS perso: solo dopo averlo avuto almeno una volta (all'avvio può non esserci ancora).
    let age = i.pos_ts.map(|t| i.now.saturating_sub(t));
    if age.is_some_and(|a| a < FRESH_MS) {
        st.had_fix = true;
    }
    let lost = s.gps_on && st.had_fix && age.is_none_or(|a| a as f64 >= s.gps_after_s * 1000.0);
    let gps = if lost {
        let since = *st.gps_since.get_or_insert_with(|| {
            log.push("Posizione GPS persa".to_string());
            i.now
        });
        json!({ "since": since, "ageS": age.map(|a| a / 1000) })
    } else {
        st.gps_since = None;
        Value::Null
    };

    // Arrivo al waypoint: in una rotta il core passa da solo al successivo (indice +1); con
    // l'ultimo waypoint o un "vai a" si arriva quando si entra nel cerchio di arrivo.
    let cur = i.next_wp.as_ref().and_then(|w| {
        Some((
            wp_key(w)?,
            w["name"].as_str().unwrap_or("").to_string(),
            w["index"].as_u64(),
        ))
    });
    if let Some((key, name, idx)) = &cur {
        let switched = st.wp.as_ref().filter(|(k, _, pi)| {
            k != key && pi.is_some() && idx.is_some() && *pi == idx.map(|x| x.wrapping_sub(1))
        });
        if let Some((_, prev, _)) = switched {
            st.arrival = Some((prev.clone(), Some(name.clone()), i.now));
        } else {
            let radius = i
                .next_wp
                .as_ref()
                .and_then(|w| w["arrivalM"].as_f64())
                .unwrap_or(crate::waypoints::ARRIVAL_M);
            if st.arrived.as_ref() != Some(key) && i.dtw.is_some_and(|d| d <= radius) {
                st.arrived = Some(key.clone());
                st.arrival = Some((name.clone(), None, i.now));
            }
        }
        if st.arrived.as_ref().is_some_and(|a| a != key) {
            st.arrived = None;
        }
    }
    if cur.is_some() || i.next_wp.is_some() {
        st.wp = cur;
    }
    if !s.arrival_on {
        st.arrival = None;
    }
    if st
        .arrival
        .as_ref()
        .is_some_and(|(_, _, t)| i.now.saturating_sub(*t) >= ARRIVAL_SHOW_MS)
    {
        st.arrival = None;
    }
    let arrival = match &st.arrival {
        Some((name, next, since)) => {
            if *since == i.now {
                log.push(match next {
                    Some(n) => format!("Arrivo al waypoint {name}, ora verso {n}"),
                    None => format!("Arrivo al waypoint {name}"),
                });
            }
            json!({ "name": name, "next": next, "since": since })
        }
        None => Value::Null,
    };

    let xte = step_xte(st, s, i, &mut log);
    let wind = step_wind(st, s, i, &mut log);
    let engine = step_engine(st, s, i, &mut log);
    let inputs = step_inputs(st, s, i, &mut log);

    (
        vec![
            ("alarm.depth", depth),
            ("alarm.battery", battery),
            ("alarm.gps", gps),
            ("alarm.arrival", arrival),
            ("alarm.wind", wind),
            ("alarm.engine", engine),
            ("alarm.inputs", inputs),
            ("alarm.xte", xte),
        ],
        log,
    )
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Fuori rotta: seguendo una rotta, troppo lontani dalla tratta tra due waypoint. Senza rotta
/// (finita o tolta) l'allarme finisce subito.
fn step_xte(st: &mut State, s: &Settings, i: &Input, log: &mut Vec<String>) -> Value {
    if !s.xte_on || i.route.is_none() {
        st.xte.reset();
        st.xte_last = None;
        return Value::Null;
    }
    let v = i.xte.map(f64::abs);
    let bad = v.is_some_and(|v| v > s.xte_max_m);
    let good = v.is_some_and(|v| v <= s.xte_max_m * 0.8);
    if st.xte.step(bad, good, XTE_ON_MS, XTE_OFF_MS, i.now) && st.xte.on_since.is_some() {
        log.push(format!(
            "Fuori rotta: {:.0} m dalla tratta (soglia {:.0} m)",
            v.unwrap_or(0.0),
            s.xte_max_m
        ));
    }
    if i.xte.is_some() {
        st.xte_last = i.xte;
    }
    match st.xte.on_since {
        Some(since) => json!({ "xte": st.xte_last.map(|x| x.round()), "maxM": s.xte_max_m,
            "route": i.route, "since": since, "stale": i.xte.is_none() }),
        None => Value::Null,
    }
}

/// Vento forte: il reale se c'è, altrimenti l'apparente (all'ancora sono uguali).
fn step_wind(st: &mut State, s: &Settings, i: &Input, log: &mut Vec<String>) -> Value {
    if let Some((v, _)) = i.wind {
        st.gusts.push_back((i.now, v));
    }
    while st
        .gusts
        .front()
        .is_some_and(|(t, _)| i.now.saturating_sub(*t) > GUST_WINDOW_MS)
    {
        st.gusts.pop_front();
    }
    if !s.wind_on {
        st.wind.reset();
        return Value::Null;
    }
    let max = s.wind_max_kn * KN;
    let v = i.wind.map(|(v, _)| v);
    let bad = v.is_some_and(|v| v > max);
    let good = v.is_some_and(|v| v <= max - WIND_MARGIN_KN * KN);
    if st.wind.step(bad, good, WIND_ON_MS, WIND_OFF_MS, i.now) && st.wind.on_since.is_some() {
        log.push(format!(
            "Vento forte: {:.0} nodi (soglia {:.0})",
            v.unwrap_or(0.0) / KN,
            s.wind_max_kn
        ));
    }
    if i.wind.is_some() {
        st.wind_last = i.wind;
    }
    let gust = st.gusts.iter().map(|(_, v)| *v).fold(f64::NAN, f64::max);
    match st.wind.on_since {
        Some(since) => json!({
            "speed": st.wind_last.map(|(v, _)| r1(v)),
            "kind": st.wind_last.map(|(_, k)| k),
            "gust": gust.is_finite().then(|| r1(gust)),
            "maxKn": s.wind_max_kn, "since": since, "stale": i.wind.is_none() }),
        None => Value::Null,
    }
}

/// Temperatura del motore: dall'acqua di raffreddamento o dall'avviso del motore stesso.
fn step_engine(st: &mut State, s: &Settings, i: &Input, log: &mut Vec<String>) -> Value {
    if !s.engine_on {
        st.engine.reset();
        return Value::Null;
    }
    let flag = i.engine_flag == Some(true);
    let bad = flag || i.engine_temp.is_some_and(|t| t > s.engine_max_c);
    // finisce quando il motore non segnala più e la temperatura è scesa (o non c'è il sensore)
    let good = i.engine_flag != Some(true)
        && (i.engine_flag.is_some() || i.engine_temp.is_some())
        && i.engine_temp
            .is_none_or(|t| t <= s.engine_max_c - ENGINE_MARGIN_C);
    if st
        .engine
        .step(bad, good, ENGINE_ON_MS, ENGINE_OFF_MS, i.now)
        && st.engine.on_since.is_some()
    {
        log.push(match i.engine_temp {
            Some(t) => format!("Motore caldo: {t:.0} °C (soglia {:.0} °C)", s.engine_max_c),
            None => "Motore caldo: avviso del motore".to_string(),
        });
    }
    if i.engine_temp.is_some() {
        st.engine_last = i.engine_temp;
    }
    if i.engine_flag.is_some() {
        st.engine_flag_last = flag;
    }
    match st.engine.on_since {
        Some(since) => json!({
            "temp": st.engine_last.map(|t| t.round()), "max": s.engine_max_c,
            "overTemp": st.engine_flag_last, "since": since,
            "stale": i.engine_temp.is_none() && i.engine_flag.is_none() }),
        None => Value::Null,
    }
}

/// Ingressi della 8DI8DO usati come allarmi: ognuno parte se resta attivo per il suo ritardo.
fn step_inputs(st: &mut State, s: &Settings, i: &Input, log: &mut Vec<String>) -> Value {
    st.inputs
        .retain(|k, _| s.inputs.iter().any(|a| &a.id == k && !a.pump));
    st.pumps
        .retain(|k, _| s.inputs.iter().any(|a| &a.id == k && a.pump));
    let mut list = vec![];
    let mut since_min: Option<u64> = None;
    for a in &s.inputs {
        let raw = i.inputs.get(&a.id).copied();
        let active = raw.map(|on| on ^ a.when_open);
        if a.pump {
            let p = st.pumps.entry(a.id.clone()).or_default();
            if let Some(r) = p.step(a, active, i.now) {
                let what = if a.level == "warn" {
                    "Avviso"
                } else {
                    "Allarme"
                };
                log.push(if r == "run" {
                    format!("{what}: {} accesa da {:.0} minuti", a.name, a.pump_max_min)
                } else {
                    format!(
                        "{what}: {} partita {} volte nell'ultima ora",
                        a.name,
                        p.starts.len()
                    )
                });
            }
            if let Some((r, since)) = p.alarm {
                since_min = Some(since_min.map_or(since, |m| m.min(since)));
                list.push(json!({ "id": a.id, "name": a.name, "level": a.level,
                    "since": since, "stale": raw.is_none(), "pump": r,
                    "runS": p.on_since.map(|t| i.now.saturating_sub(t) / 1000),
                    "starts": p.starts.len() }));
            }
            continue;
        }
        let t = st.inputs.entry(a.id.clone()).or_default();
        let on_ms = (a.delay_s * 1000.0) as u64;
        if t.step(
            active == Some(true),
            active == Some(false),
            on_ms,
            INPUT_OFF_MS,
            i.now,
        ) && t.on_since.is_some()
        {
            log.push(if a.level == "warn" {
                format!("Avviso: {}", a.name)
            } else {
                format!("Allarme: {}", a.name)
            });
        }
        if let Some(since) = t.on_since {
            since_min = Some(since_min.map_or(since, |m| m.min(since)));
            list.push(json!({ "id": a.id, "name": a.name, "level": a.level,
                "since": since, "stale": raw.is_none() }));
        }
    }
    match since_min {
        Some(since) => json!({ "list": list, "since": since }),
        None => Value::Null,
    }
}

/// L'allarme finto della prova, come lo vedrebbero gli schermi.
pub fn test_value(kind: &str, s: &Settings, now: u64) -> Option<(&'static str, Value)> {
    let since = now;
    Some(match kind {
        "depth" => (
            "alarm.depth",
            json!({ "depth": r1(s.depth_min * 0.8), "min": s.depth_min, "since": since, "test": true }),
        ),
        "battery" => (
            "alarm.battery",
            json!({ "list": [{ "id": "prova", "name": "Servizi", "role": "house", "v": 11.5, "min": 11.8 }],
                "since": since, "test": true }),
        ),
        "gps" => (
            "alarm.gps",
            json!({ "since": since, "ageS": 45, "test": true }),
        ),
        "wind" => (
            "alarm.wind",
            json!({ "speed": r1((s.wind_max_kn + 4.0) * KN), "gust": r1((s.wind_max_kn + 9.0) * KN),
                "kind": "true", "maxKn": s.wind_max_kn, "since": since, "test": true }),
        ),
        "xte" => (
            "alarm.xte",
            json!({ "xte": (s.xte_max_m * 1.5).round(), "maxM": s.xte_max_m, "route": "Rotta",
                "since": since, "test": true }),
        ),
        "engine" => (
            "alarm.engine",
            json!({ "temp": (s.engine_max_c + 5.0).round(), "max": s.engine_max_c, "overTemp": false,
                "since": since, "test": true }),
        ),
        "inputs" => (
            "alarm.inputs",
            json!({ "list": [{ "id": "I1", "name": s.inputs.first().map_or("Sentina", |a| a.name.as_str()),
                "level": "alarm", "since": since }], "since": since, "test": true }),
        ),
        _ => return None,
    })
}

static TEST: std::sync::Mutex<Option<(String, u64)>> = std::sync::Mutex::new(None);

async fn post_test(
    headers: axum::http::HeaderMap,
    axum::Json(b): axum::Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !crate::setup::admin(&headers) {
        return (
            axum::http::StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "ok": false, "error": "serve l'accesso al Setup" })),
        )
            .into_response();
    }
    let kind = b["kind"].as_str().unwrap_or("");
    if kind == "stop" {
        *TEST.lock().unwrap() = None;
        return axum::Json(json!({ "ok": true })).into_response();
    }
    if test_value(kind, &Settings::default(), 0).is_none() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(json!({ "ok": false, "error": "allarme sconosciuto" })),
        )
            .into_response();
    }
    *TEST.lock().unwrap() = Some((kind.to_string(), now_ms() + TEST_MS));
    axum::Json(json!({ "ok": true, "seconds": TEST_MS / 1000 })).into_response()
}

pub fn router() -> axum::Router {
    axum::Router::new().route("/api/v1/alarms/test", axum::routing::post(post_test))
}

fn fresh_num(bus: &Bus, path: &str, now: u64) -> Option<f64> {
    bus.get(path)
        .filter(|e| now.saturating_sub(e.ts) < FRESH_MS)
        .and_then(|e| e.value.as_f64())
        .filter(|v| v.is_finite())
}

pub fn spawn(bus: Arc<Bus>, logbook: Logbook) {
    tokio::spawn(async move {
        let src = Source::new("allarmi", 20);
        let mut st = State::default();
        let mut last: Vec<(&'static str, Value)> = vec![];
        let mut active: Vec<&'static str> = vec![];
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let now = now_ms();
            let s = Settings::load();
            let bats = batteries(&crate::setup::section("power"), &s);
            let pos_ts = bus
                .get("nav.position")
                .filter(|e| e.value["lat"].as_f64().is_some_and(f64::is_finite))
                // la posizione stimata non è un fix: conta l'ora dell'ultimo fix vero
                .and_then(|e| {
                    if &*e.src == crate::stima::SOURCE_NAME {
                        e.value["fixTs"].as_u64()
                    } else {
                        Some(e.ts)
                    }
                });
            let input = Input {
                now,
                depth: fresh_num(&bus, "nav.depth", now),
                volts: bats
                    .iter()
                    .filter_map(|b| fresh_num(&bus, &b.path, now).map(|v| (b.path.clone(), v)))
                    .collect(),
                pos_ts,
                next_wp: bus
                    .get("route.nextWp")
                    .filter(|e| now.saturating_sub(e.ts) < FRESH_MS && e.value.is_object())
                    .map(|e| e.value),
                dtw: fresh_num(&bus, "route.dtw", now),
                xte: fresh_num(&bus, "route.xte", now),
                route: bus
                    .get("route.active")
                    .filter(|e| now.saturating_sub(e.ts) < FRESH_MS)
                    .and_then(|e| e.value["name"].as_str().map(str::to_owned)),
                wind: fresh_num(&bus, "wind.tws", now)
                    .map(|v| (v, "true"))
                    .or_else(|| fresh_num(&bus, "wind.aws", now).map(|v| (v, "apparent"))),
                engine_temp: fresh_num(&bus, "engine.coolantTemp", now),
                engine_flag: bus
                    .get("engine.overTemp")
                    .filter(|e| now.saturating_sub(e.ts) < FRESH_MS)
                    .and_then(|e| e.value.as_bool()),
                inputs: s
                    .inputs
                    .iter()
                    .filter_map(|a| {
                        let e = bus.get(&input_path(&a.id)?)?;
                        (now.saturating_sub(e.ts) < FRESH_MS)
                            .then(|| Some((a.id.clone(), e.value.as_bool()?)))
                            .flatten()
                    })
                    .collect(),
            };
            let (vals, mut log) = step(&mut st, &s, &bats, &input);
            // Allarme di prova (Setup → Allarmi → Prova): solo sugli schermi, niente giornale.
            let test = {
                let mut t = TEST.lock().unwrap();
                if t.as_ref().is_some_and(|(_, until)| now >= *until) {
                    *t = None;
                }
                t.clone()
            };
            let mut shown = vals.clone();
            if let Some((kind, until)) = &test
                && let Some((path, mut v)) = test_value(kind, &s, now)
            {
                v["since"] = json!(until - TEST_MS);
                if let Some(x) = shown.iter_mut().find(|(p, _)| *p == path) {
                    x.1 = v;
                }
            }
            // Fine degli allarmi, e inizio e fine di ancora e collisione.
            let anchor = bus
                .get("alarm.anchor")
                .map(|e| e.value)
                .filter(|v| !v.is_null());
            let collision = bus
                .get("lora.alarm")
                .and_then(|e| e.value.as_str().map(str::to_owned))
                .filter(|n| !n.is_empty());
            let now_on = |k: &str| match k {
                "alarm.anchor" => anchor.is_some(),
                "lora.alarm" => collision.is_some(),
                _ => vals.iter().any(|(p, v)| *p == k && !v.is_null()),
            };
            for (k, end) in ENDS {
                let on = now_on(k);
                let was = active.contains(&k);
                if on && !was {
                    active.push(k);
                    match k {
                        "alarm.anchor" => {
                            log.push(match anchor.as_ref().and_then(|a| a["distance"].as_f64()) {
                                Some(d) => {
                                    format!("Allarme ancora: la barca è a {d:.0} m dall'ancora")
                                }
                                None => "Allarme ancora".to_string(),
                            })
                        }
                        "lora.alarm" => log.push(format!(
                            "Rischio collisione: {}",
                            collision.as_deref().unwrap_or("?")
                        )),
                        _ => {}
                    }
                } else if !on && was {
                    active.retain(|x| *x != k);
                    log.push(end.to_string());
                }
            }
            for text in log {
                let _ = logbook.add("allarme", Some(&text), true);
            }
            // si ripubblica ogni giro solo ciò che è acceso (gli schermi vedono che è vivo)
            let changed: Vec<_> = shown
                .iter()
                .filter(|(k, v)| {
                    !v.is_null()
                        || last
                            .iter()
                            .find(|(lk, _)| lk == k)
                            .is_none_or(|(_, lv)| !lv.is_null())
                })
                .cloned()
                .collect();
            if !changed.is_empty() {
                bus.publish(&src, changed);
            }
            last = shown;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrival_on_route_and_at_last() {
        let s = Settings::default();
        let mut st = State::default();
        let wp = |n: &str, lat: f64, idx: u64| json!({ "name": n, "lat": lat, "lon": 10.0, "arrivalM": 50.0, "index": idx });
        let at = |now, w: Value, dtw| Input {
            now,
            next_wp: Some(w),
            dtw: Some(dtw),
            pos_ts: Some(now),
            ..Default::default()
        };
        let (v, _) = step(&mut st, &s, &[], &at(0, wp("A", 43.0, 0), 400.0));
        assert!(v[3].1.is_null());
        let (v, log) = step(&mut st, &s, &[], &at(1000, wp("B", 43.1, 1), 900.0));
        assert_eq!(v[3].1["name"], json!("A"));
        assert_eq!(v[3].1["next"], json!("B"));
        assert_eq!(log, vec!["Arrivo al waypoint A, ora verso B".to_string()]);
        // ultimo waypoint: nel cerchio, una volta sola
        let (v, log) = step(&mut st, &s, &[], &at(70_000, wp("B", 43.1, 1), 40.0));
        assert_eq!((v[3].1["name"].clone(), log.len()), (json!("B"), 1));
        let (_, log) = step(&mut st, &s, &[], &at(71_000, wp("B", 43.1, 1), 30.0));
        assert!(log.is_empty());
        let (v, _) = step(&mut st, &s, &[], &at(140_000, wp("B", 43.1, 1), 30.0));
        assert!(v[3].1.is_null());
    }

    fn inp(now: u64, depth: Option<f64>) -> Input {
        Input {
            now,
            depth,
            pos_ts: Some(now),
            ..Default::default()
        }
    }

    #[test]
    fn depth_needs_time_and_margin() {
        let s = Settings::default();
        let mut st = State::default();
        let get = |v: &Vec<(&str, Value)>| {
            v.iter()
                .find(|(k, _)| *k == "alarm.depth")
                .unwrap()
                .1
                .clone()
        };
        // un'onda di un secondo non basta
        let (v, _) = step(&mut st, &s, &[], &inp(0, Some(2.0)));
        assert!(get(&v).is_null());
        let (v, _) = step(&mut st, &s, &[], &inp(1000, Some(5.0)));
        assert!(get(&v).is_null());
        step(&mut st, &s, &[], &inp(2000, Some(2.5)));
        let (v, log) = step(&mut st, &s, &[], &inp(5000, Some(2.4)));
        assert_eq!(get(&v)["depth"], json!(2.4));
        assert_eq!(log, vec!["Fondale basso: 2,4 m (soglia 3,0 m)".to_string()]);
        // appena sopra la soglia resta; senza dato resta "stale"
        let (v, _) = step(&mut st, &s, &[], &inp(20_000, Some(3.1)));
        assert!(!get(&v).is_null());
        let (v, _) = step(&mut st, &s, &[], &inp(21_000, None));
        assert_eq!(get(&v)["stale"], json!(true));
        step(&mut st, &s, &[], &inp(22_000, Some(3.5)));
        let (v, _) = step(&mut st, &s, &[], &inp(27_000, Some(3.5)));
        assert!(get(&v).is_null());
    }

    #[test]
    fn battery_ignores_engine_start() {
        let s = Settings::default();
        let power = json!({ "batteries": [
            { "id": "b1", "name": "Motore", "role": "engine", "chem": "lead", "volts": 12 },
            { "id": "b2", "name": "Servizi", "role": "house", "chem": "lifepo4", "volts": 12, "monitor": "bms", "mac": "AA:BB:CC:DD:EE:FF" },
        ]});
        let bats = batteries(&power, &s);
        assert_eq!(bats[1].path, "elec.ble.aabbccddeeff.v");
        assert_eq!(bats[1].min, 12.8);
        let mut st = State::default();
        let at = |now, eng: f64| {
            let mut i = inp(now, None);
            i.volts.insert("elec.battery.engine.voltage".into(), eng);
            i.volts.insert("elec.ble.aabbccddeeff.v".into(), 13.2);
            i
        };
        // avviamento: 9,5 V per 5 s, niente allarme
        for t in 0..5 {
            let (v, _) = step(&mut st, &s, &bats, &at(t * 1000, 9.5));
            assert!(v[1].1.is_null());
        }
        step(&mut st, &s, &bats, &at(6000, 12.4));
        for t in 10..40 {
            step(&mut st, &s, &bats, &at(t * 1000, 11.5));
        }
        let (v, log) = step(&mut st, &s, &bats, &at(41_000, 11.5));
        assert_eq!(v[1].1["list"][0]["name"], json!("Motore"));
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn xte_needs_route_time_and_margin() {
        let s = Settings::default();
        let mut st = State::default();
        let at = |t: u64, x: Option<f64>, route: bool| Input {
            now: t,
            xte: x,
            route: route.then(|| "Giro".to_string()),
            ..Default::default()
        };
        let on = |st: &mut State, i: &Input| !step_xte(st, &s, i, &mut vec![]).is_null();
        assert!(!on(&mut st, &at(0, Some(150.0), true)));
        assert!(!on(&mut st, &at(9_000, Some(-150.0), true)));
        assert!(on(&mut st, &at(10_000, Some(-150.0), true)));
        // ancora oltre l'80%: resta
        assert!(on(&mut st, &at(30_000, Some(90.0), true)));
        assert!(on(&mut st, &at(31_000, Some(50.0), true)));
        assert!(!on(&mut st, &at(41_000, Some(50.0), true)));
        // senza rotta niente allarme
        assert!(!on(&mut st, &at(60_000, Some(500.0), false)));
        assert!(!on(&mut st, &at(80_000, Some(500.0), false)));
    }

    #[test]
    fn wind_needs_time_and_margin() {
        let s = Settings::default(); // 25 nodi
        let mut st = State::default();
        let at = |now, kn: f64| Input {
            now,
            pos_ts: Some(now),
            wind: Some((kn * KN, "true")),
            ..Default::default()
        };
        // una raffica di 5 s non basta
        for t in 0..5 {
            assert!(step(&mut st, &s, &[], &at(t * 1000, 30.0)).0[4].1.is_null());
        }
        step(&mut st, &s, &[], &at(6000, 20.0));
        for t in 10..20 {
            step(&mut st, &s, &[], &at(t * 1000, 28.0));
        }
        let (v, log) = step(&mut st, &s, &[], &at(20_000, 28.0));
        assert_eq!(v[4].1["kind"], json!("true"));
        assert!((v[4].1["gust"].as_f64().unwrap() - r1(30.0 * KN)).abs() < 1e-9);
        assert_eq!(log, vec!["Vento forte: 28 nodi (soglia 25)".to_string()]);
        // a 23 nodi resta (margine 3), a 21 per un minuto finisce
        let (v, _) = step(&mut st, &s, &[], &at(90_000, 23.0));
        assert!(!v[4].1.is_null());
        step(&mut st, &s, &[], &at(100_000, 21.0));
        let (v, _) = step(&mut st, &s, &[], &at(160_000, 21.0));
        assert!(v[4].1.is_null());
    }

    #[test]
    fn engine_temp_and_flag() {
        let s = Settings::default(); // 95 °C
        let mut st = State::default();
        let at = |now, t: f64, flag: Option<bool>| Input {
            now,
            pos_ts: Some(now),
            engine_temp: Some(t),
            engine_flag: flag,
            ..Default::default()
        };
        step(&mut st, &s, &[], &at(0, 98.0, None));
        let (v, log) = step(&mut st, &s, &[], &at(5000, 98.0, None));
        assert_eq!(v[5].1["temp"], json!(98.0));
        assert_eq!(log, vec!["Motore caldo: 98 °C (soglia 95 °C)".to_string()]);
        // l'avviso del motore lo tiene acceso anche se la temperatura scende
        step(&mut st, &s, &[], &at(10_000, 80.0, Some(true)));
        let (v, _) = step(&mut st, &s, &[], &at(50_000, 80.0, Some(true)));
        assert_eq!(v[5].1["overTemp"], json!(true));
        step(&mut st, &s, &[], &at(51_000, 80.0, Some(false)));
        let (v, _) = step(&mut st, &s, &[], &at(81_000, 80.0, Some(false)));
        assert!(v[5].1.is_null());
    }

    #[test]
    fn input_alarms_with_name_and_delay() {
        let s = Settings::from_json(&json!({ "inputs": [
            { "id": "I1", "name": "Sentina", "when": "closed", "delayS": 5 },
            { "id": "I2", "name": "Porta", "when": "open", "delayS": 0, "level": "warn" },
            { "id": "I2", "name": "doppione" },
            { "id": "I9", "name": "non esiste" },
            { "id": "I3", "name": "spento", "on": false },
        ]}));
        assert_eq!(s.inputs.len(), 2);
        let mut st = State::default();
        let at = |now, i1: bool, i2: bool| Input {
            now,
            pos_ts: Some(now),
            inputs: [("I1".to_string(), i1), ("I2".to_string(), i2)].into(),
            ..Default::default()
        };
        // porta aperta (ingresso a 0) subito; sentina dopo 5 s
        let (v, log) = step(&mut st, &s, &[], &at(0, true, false));
        assert_eq!(v[6].1["list"][0]["name"], json!("Porta"));
        assert_eq!(log, vec!["Avviso: Porta".to_string()]);
        let (v, log) = step(&mut st, &s, &[], &at(5000, true, true));
        assert_eq!(v[6].1["list"].as_array().unwrap().len(), 2);
        assert_eq!(log, vec!["Allarme: Sentina".to_string()]);
        // un galleggiante che balla: l'allarme resta
        let (v, _) = step(&mut st, &s, &[], &at(6000, false, true));
        assert!(!v[6].1.is_null());
        // scheda scollegata: resta con "stale"
        let none = Input {
            now: 7000,
            pos_ts: Some(7000),
            ..Default::default()
        };
        let (v, _) = step(&mut st, &s, &[], &none);
        assert_eq!(v[6].1["list"][0]["stale"], json!(true));
    }

    #[test]
    fn bilge_pump_runs_too_often() {
        let s = Settings::from_json(&json!({ "inputs": [
            { "id": "I4", "name": "Pompa sentina", "mode": "pump", "pumpMaxMin": 3, "pumpMaxStarts": 2 },
        ]}));
        let mut st = State::default();
        let at = |now, on: bool| Input {
            now,
            pos_ts: Some(now),
            inputs: [("I4".to_string(), on)].into(),
            ..Default::default()
        };
        let mut t = 0;
        // tre partenze brevi in pochi minuti: alla terza suona
        for n in 0..3 {
            step(&mut st, &s, &[], &at(t, false));
            t += 1000;
            let (v, log) = step(&mut st, &s, &[], &at(t, true));
            t += 20_000;
            if n < 2 {
                assert!(v[6].1.is_null());
            } else {
                assert_eq!(v[6].1["list"][0]["pump"], json!("starts"));
                assert_eq!(
                    log,
                    vec!["Allarme: Pompa sentina partita 3 volte nell'ultima ora".to_string()]
                );
            }
        }
        // dopo un'ora senza partenze finisce
        let (v, _) = step(&mut st, &s, &[], &at(t + 3_700_000, false));
        assert!(v[6].1.is_null());
        // accesa per più di 3 minuti
        let t0 = t + 3_800_000;
        step(&mut st, &s, &[], &at(t0, true));
        let (v, _) = step(&mut st, &s, &[], &at(t0 + 180_000, true));
        assert_eq!(v[6].1["list"][0]["pump"], json!("run"));
        assert_eq!(v[6].1["list"][0]["runS"], json!(180));
    }

    #[test]
    fn gps_lost_only_after_a_fix() {
        let s = Settings::default();
        let mut st = State::default();
        let none = Input {
            now: 100_000,
            ..Default::default()
        };
        assert!(step(&mut st, &s, &[], &none).0[2].1.is_null());
        step(
            &mut st,
            &s,
            &[],
            &Input {
                now: 200_000,
                pos_ts: Some(200_000),
                ..Default::default()
            },
        );
        let i = Input {
            now: 240_000,
            pos_ts: Some(200_000),
            ..Default::default()
        };
        let (v, log) = step(&mut st, &s, &[], &i);
        assert_eq!(v[2].1["ageS"], json!(40));
        assert_eq!(log, vec!["Posizione GPS persa".to_string()]);
    }
}
