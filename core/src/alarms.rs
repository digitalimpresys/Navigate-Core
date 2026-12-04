//! Allarmi del core senza un punto sulla carta: fondale basso, batteria scarica, GPS perso,
//! arrivo al waypoint.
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
//! `{list: [{id, name, role, v, min}], since, stale?}`, `alarm.gps` = `{since, ageS}`, `alarm.arrival` = `{name, next, since}` (per un minuto), o null.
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

/// Allarmi di cui si scrive nel giornale anche la fine (e il testo della voce).
const ENDS: [(&str, &str); 5] = [
    ("alarm.depth", "Fine allarme fondale basso"),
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
        }
    }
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

    (
        vec![
            ("alarm.depth", depth),
            ("alarm.battery", battery),
            ("alarm.gps", gps),
            ("alarm.arrival", arrival),
        ],
        log,
    )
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
                .map(|e| e.ts);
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
            };
            let (vals, mut log) = step(&mut st, &s, &bats, &input);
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
            let changed: Vec<_> = vals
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
            last = vals;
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
