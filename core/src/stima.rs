//! Navigazione stimata: quando il GPS tace il core continua a muovere la barca con la prua
//! (giroscopio o bussola) e la velocità (sull'acqua dal log, altrimenti l'ultima sul fondo).
//!
//! - Finché il GPS c'è, il core impara come si muove la barca rispetto alla prua: la corrente
//!   (con il log) oppure lo scarto fra rotta sul fondo e prua e la velocità media (senza log).
//! - Perso il GPS (nessuna posizione da più di 5 s) pubblica `nav.position` con `est: true` e il
//!   raggio d'incertezza `errM`, che cresce con il tempo e la strada fatta. Ha la priorità più
//!   bassa dopo i valori calcolati: qualunque posizione vera (anche il simulatore) vince subito.
//! - Quando il GPS torna, confronta la stima con il fix vero, lo scrive nel giornale e lo dice in
//!   `nav.dr.back` per 10 minuti.
//!
//! Stato in `nav.dr`: `{active, since, errM, distM, mode, speed, course}` (unità SI, angoli in
//! radianti); `mode` = "acqua" (log + prua), "prua" (prua + ultima velocità), "rotta" (senza prua:
//! ultima rotta e velocità).
//! Non riparte dopo un riavvio del core: senza un fix dopo l'avvio non c'è niente da cui partire.

use crate::bus::{Bus, Entry, FRESH_MS, Source, now_ms};
use crate::logbook::Logbook;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Duration;

pub const SOURCE_NAME: &str = "stima";
/// Sotto ogni sensore e simulatore, sopra solo ai valori calcolati (255).
pub const PRIORITY: u8 = 254;
const EARTH_M: f64 = 6_371_000.0;
/// Si parte quando la posizione vera è più vecchia di così (poi il bus accetta la stima).
const START_MS: u64 = FRESH_MS + 500;
/// Per quanto resta visibile il confronto stima/GPS al ritorno del fix.
const BACK_SHOW_MS: u64 = 10 * 60_000;
/// Incertezza di partenza (precisione di un GPS normale), metri.
const ERR0_M: f64 = 15.0;
/// Sotto questa velocità senza log la barca si considera ferma (mezzo nodo, rumore del GPS).
const STILL_MS: f64 = 0.25;
const KN: f64 = 1852.0 / 3600.0;

/// Quanto cresce l'incertezza per modo: (frazione della strada fatta, metri al secondo).
fn growth(mode: Mode) -> (f64, f64) {
    match mode {
        // log + prua + corrente imparata: ~10% della strada e 0,1 nodi di corrente non nota
        Mode::Water => (0.10, 0.05),
        // prua + ultima velocità sul fondo: la velocità può cambiare (raffiche, motore)
        Mode::Heading => (0.15, 0.10),
        // né log né prua: si va dritti sull'ultima rotta
        Mode::Course => (0.30, 0.20),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Water,
    Heading,
    Course,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Water => "acqua",
            Mode::Heading => "prua",
            Mode::Course => "rotta",
        }
    }
}

/// I dati del momento, già filtrati (solo valori freschi). Angoli in radianti, velocità in m/s.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub now: u64,
    /// ultima posizione vera: lat, lon, ora del bus, sorgente
    pub fix: Option<(f64, f64, u64)>,
    /// la posizione vera c'è ma è stata tolta (simulazione spenta): si dimentica tutto
    pub cleared: bool,
    pub heading: Option<f64>,
    pub heading_mag: Option<f64>,
    pub variation: Option<f64>,
    pub stw: Option<f64>,
    pub sog: Option<f64>,
    pub cog: Option<f64>,
    /// la posizione vera viene dal simulatore della dimostrazione
    pub fix_demo: bool,
    /// la dimostrazione è accesa
    pub demo_on: bool,
    /// moltiplicatore del tempo (la dimostrazione accelerata)
    pub scale: f64,
}

/// Cosa si è imparato col GPS acceso.
#[derive(Clone, Debug, Default)]
struct Learned {
    sog: Option<f64>,
    cog: Option<f64>,
    variation: Option<f64>,
    /// scarto medio fra rotta sul fondo e prua, come vettore (sin, cos)
    drift: Option<(f64, f64)>,
    /// corrente media (est, nord) in m/s: moto sul fondo meno moto sull'acqua
    current: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
struct Dr {
    lat: f64,
    lon: f64,
    /// ora dell'ultimo fix vero
    since: u64,
    /// ultimo passo calcolato
    at: u64,
    dist: f64,
    err: f64,
    mode: Mode,
    speed: f64,
    course: f64,
}

/// Il confronto al ritorno del GPS.
#[derive(Clone, Debug, PartialEq)]
pub struct Back {
    pub at: u64,
    /// metri fra la posizione stimata e quella vera
    pub off_m: f64,
    /// raggio d'incertezza che si mostrava in quel momento
    pub err_m: f64,
    /// secondi senza GPS (tempo vero)
    pub secs: u64,
}

#[derive(Default)]
pub struct Estimator {
    fix: Option<(f64, f64, u64)>,
    /// l'ultimo fix era del simulatore della dimostrazione: spenta quella, la stima finisce
    fix_demo: bool,
    last_tick: Option<u64>,
    learned: Learned,
    dr: Option<Dr>,
    back: Option<Back>,
}

/// Media mobile esponenziale con costante di tempo `tau` (secondi).
fn ema(old: Option<f64>, new: f64, dt: f64, tau: f64) -> f64 {
    match old {
        None => new,
        Some(o) => o + (new - o) * (dt / tau).min(1.0),
    }
}

fn wrap(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

/// Distanza in metri (equirettangolare: va bene per le distanze in gioco).
pub fn dist_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let k = PI / 180.0;
    let x = (b.1 - a.1) * k * ((a.0 + b.0) / 2.0 * k).cos();
    let y = (b.0 - a.0) * k;
    x.hypot(y) * EARTH_M
}

impl Estimator {
    /// Prua vera, o magnetica più la declinazione (quella fresca o l'ultima vista).
    fn heading(&self, i: &Inputs) -> Option<f64> {
        i.heading.or_else(|| {
            i.heading_mag
                .map(|m| m + i.variation.or(self.learned.variation).unwrap_or(0.0))
        })
    }

    /// Un giro (ogni secondo). Restituisce `Some(back)` quando il GPS è appena tornato.
    pub fn step(&mut self, i: &Inputs) -> Option<Back> {
        let dt = self
            .last_tick
            .map_or(1.0, |t| i.now.saturating_sub(t) as f64 / 1000.0)
            .clamp(0.0, 10.0);
        self.last_tick = Some(i.now);
        if i.cleared || (self.fix_demo && !i.demo_on) {
            *self = Self {
                back: self.back.take(),
                last_tick: self.last_tick,
                ..Default::default()
            };
            return None;
        }
        if let Some(v) = i.variation {
            self.learned.variation = Some(v);
        }
        let h = self.heading(i);
        let gps_ok = i.fix.is_some_and(|f| i.now.saturating_sub(f.2) <= FRESH_MS);
        if gps_ok {
            let f = i.fix.unwrap_or_default();
            let mut back = None;
            if let Some(mut dr) = self.dr.take() {
                // Si porta la stima all'ora del fix e si confronta.
                advance(&mut dr, f.2, i.scale);
                back = Some(Back {
                    at: i.now,
                    off_m: dist_m((dr.lat, dr.lon), (f.0, f.1)),
                    err_m: dr.err,
                    secs: f.2.saturating_sub(dr.since) / 1000,
                });
                self.back = back.clone();
            }
            self.fix = Some(f);
            self.fix_demo = i.fix_demo;
            self.learn(i, h, dt);
            return back;
        }
        // Senza GPS: si parte (o si continua) dall'ultimo fix.
        let fix = self.fix?;
        if i.now.saturating_sub(fix.2) < START_MS {
            return None;
        }
        let (mode, speed, course) = self.velocity(i, h);
        let dr = self.dr.get_or_insert(Dr {
            lat: fix.0,
            lon: fix.1,
            since: fix.2,
            at: fix.2,
            dist: 0.0,
            err: ERR0_M,
            mode,
            speed,
            course,
        });
        dr.mode = mode;
        dr.speed = speed;
        dr.course = course;
        advance(dr, i.now, i.scale);
        None
    }

    fn learn(&mut self, i: &Inputs, h: Option<f64>, dt: f64) {
        let l = &mut self.learned;
        if let Some(s) = i.sog {
            l.sog = Some(ema(l.sog, s, dt, 30.0));
        }
        if let (Some(c), Some(s)) = (i.cog, i.sog)
            && s >= STILL_MS
        {
            l.cog = Some(c);
        }
        if let (Some(h), Some(c), Some(s)) = (h, i.cog, i.sog) {
            if s >= 2.0 * STILL_MS {
                let d = wrap(c - h);
                let (os, oc) = l.drift.unwrap_or((d.sin(), d.cos()));
                l.drift = Some((
                    ema(Some(os), d.sin(), dt, 120.0),
                    ema(Some(oc), d.cos(), dt, 120.0),
                ));
            }
            if let Some(w) = i.stw {
                let ge = s * c.sin() - w * h.sin();
                let gn = s * c.cos() - w * h.cos();
                let (ce, cn) = l.current.unwrap_or((ge, gn));
                let (ce, cn) = (ema(Some(ce), ge, dt, 300.0), ema(Some(cn), gn, dt, 300.0));
                // più di 4 nodi di "corrente" è un errore della prua o del log: non si usa
                l.current = (ce.hypot(cn) <= 4.0 * KN).then_some((ce, cn));
            }
        }
    }

    /// Come si muove la barca senza GPS: (modo, velocità m/s, rotta rad).
    fn velocity(&self, i: &Inputs, h: Option<f64>) -> (Mode, f64, f64) {
        let l = &self.learned;
        if let (Some(h), Some(w)) = (h, i.stw) {
            let (ce, cn) = l.current.unwrap_or((0.0, 0.0));
            let (e, n) = (w * h.sin() + ce, w * h.cos() + cn);
            let s = e.hypot(n);
            let c = if s > 0.0 { e.atan2(n) } else { h };
            return (Mode::Water, s, c.rem_euclid(2.0 * PI));
        }
        let s = l.sog.filter(|s| *s >= STILL_MS).unwrap_or(0.0);
        if let Some(h) = h {
            let d = l.drift.map_or(0.0, |(s, c)| s.atan2(c));
            return (Mode::Heading, s, (h + d).rem_euclid(2.0 * PI));
        }
        match l.cog {
            Some(c) => (Mode::Course, s, c),
            None => (Mode::Course, 0.0, 0.0),
        }
    }

    /// Valori da pubblicare (`nav.position` solo durante la stima).
    pub fn values(&self, now: u64) -> Vec<(&'static str, Value)> {
        let back = self
            .back
            .as_ref()
            .filter(|b| now.saturating_sub(b.at) < BACK_SHOW_MS)
            .map(|b| json!({ "at": b.at, "offM": b.off_m.round(), "errM": b.err_m.round(), "secs": b.secs }))
            .unwrap_or(Value::Null);
        match &self.dr {
            Some(d) => vec![
                (
                    "nav.position",
                    json!({ "lat": d.lat, "lon": d.lon, "est": true, "errM": d.err.round(), "fixTs": d.since }),
                ),
                (
                    "nav.dr",
                    json!({ "active": true, "since": d.since, "errM": d.err.round(), "distM": d.dist.round(),
                            "mode": d.mode.name(), "speed": d.speed, "course": d.course, "back": back }),
                ),
            ],
            None => vec![("nav.dr", json!({ "active": false, "back": back }))],
        }
    }

    pub fn active(&self) -> bool {
        self.dr.is_some()
    }
}

/// Muove la stima fino a `to` (ms del bus).
fn advance(dr: &mut Dr, to: u64, scale: f64) {
    let dt = to.saturating_sub(dr.at) as f64 / 1000.0 * scale.max(1.0);
    dr.at = dr.at.max(to);
    if dt <= 0.0 {
        return;
    }
    let d = dr.speed * dt;
    let (n, e) = (d * dr.course.cos(), d * dr.course.sin());
    dr.lat += (n / EARTH_M).to_degrees();
    dr.lon += (e / (EARTH_M * dr.lat.to_radians().cos().max(0.01))).to_degrees();
    dr.lon = (dr.lon + 540.0).rem_euclid(360.0) - 180.0;
    dr.dist += d;
    let (kd, kt) = growth(dr.mode);
    dr.err += kd * d + kt * dt;
}

fn fresh(e: Option<Entry>, now: u64) -> Option<Entry> {
    e.filter(|e| now.saturating_sub(e.ts) <= FRESH_MS && &*e.src != SOURCE_NAME)
}

fn num(bus: &Bus, path: &str, now: u64) -> Option<f64> {
    fresh(bus.get(path), now)
        .and_then(|e| e.value.as_f64())
        .filter(|v| v.is_finite())
}

/// Legge il bus. La prova di rotta (simulazione lungo la rotta) non fa partire la stima: lì
/// la posizione è già inventata e si ferma da sola.
fn inputs(bus: &Bus, now: u64) -> Inputs {
    let pos = bus.get("nav.position");
    let mut cleared = false;
    let demo_on = crate::demo::active();
    let fix_demo = pos
        .as_ref()
        .is_some_and(|e| &*e.src == crate::sim::SOURCE_NAME);
    let fix = match &pos {
        Some(e) if &*e.src == SOURCE_NAME => None,
        Some(e) if &*e.src == crate::routesim::SOURCE_NAME => {
            cleared = true;
            None
        }
        Some(e) if fix_demo && !demo_on => {
            cleared = true;
            None
        }
        Some(e) => match (e.value["lat"].as_f64(), e.value["lon"].as_f64()) {
            (Some(la), Some(lo)) if la.is_finite() && lo.is_finite() => Some((la, lo, e.ts)),
            // posizione tolta di proposito (Null): niente da stimare
            _ => {
                cleared = true;
                None
            }
        },
        None => None,
    };
    Inputs {
        now,
        fix,
        cleared,
        heading: num(bus, "nav.heading", now),
        heading_mag: num(bus, "nav.headingMagnetic", now),
        variation: num(bus, "nav.magneticVariation", now),
        stw: num(bus, "nav.stw", now),
        sog: num(bus, "nav.sog", now),
        cog: num(bus, "nav.cog", now),
        fix_demo,
        demo_on,
        scale: if demo_on {
            crate::demo::time_scale()
        } else {
            1.0
        },
    }
}

fn fmt_secs(s: u64) -> String {
    if s < 120 {
        format!("{s} s")
    } else if s < 7200 {
        format!("{} min", s / 60)
    } else {
        format!("{} h {} min", s / 3600, s / 60 % 60)
    }
}

pub fn spawn(bus: Arc<Bus>, logbook: Logbook) {
    tokio::spawn(async move {
        let src = Source::new(SOURCE_NAME, PRIORITY);
        let mut est = Estimator::default();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut was_active = false;
        loop {
            tick.tick().await;
            let now = now_ms();
            let i = inputs(&bus, now);
            let back = est.step(&i);
            if was_active && !est.active() && back.is_none() {
                // stima interrotta (simulazione spenta): la posizione inventata non resta
                bus.release(SOURCE_NAME);
            }
            if !was_active && est.active() {
                tracing::info!("GPS perso: parte la navigazione stimata");
            }
            was_active = est.active();
            if let Some(b) = back {
                let text = format!(
                    "GPS tornato dopo {}: la posizione stimata era a {} m da quella vera (cerchio d'incertezza {} m)",
                    fmt_secs(b.secs),
                    b.off_m.round(),
                    b.err_m.round()
                );
                tracing::info!("{text}");
                let lb = logbook.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = lb.add("nota", Some(&text), true);
                });
            }
            bus.publish(&src, est.values(now));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_000_000;
    const DEG: f64 = PI / 180.0;

    fn gps(now: u64, lat: f64, lon: f64) -> Inputs {
        Inputs {
            now,
            fix: Some((lat, lon, now)),
            scale: 1.0,
            ..Default::default()
        }
    }

    /// Barca che va a est a 5 nodi con la prua a 90°, per `secs` secondi col GPS.
    fn run_with_gps(e: &mut Estimator, secs: u64, stw: Option<f64>, cog_deg: f64) -> (f64, f64) {
        let sog = 5.0 * KN;
        let (mut lat, mut lon) = (45.0, 13.0);
        for s in 0..secs {
            let now = T0 + s * 1000;
            let mut i = gps(now, lat, lon);
            i.heading = Some(90.0 * DEG);
            i.sog = Some(sog);
            i.cog = Some(cog_deg * DEG);
            i.stw = stw;
            e.step(&i);
            let c = cog_deg * DEG;
            lat += (sog * c.cos() / EARTH_M).to_degrees();
            lon += (sog * c.sin() / (EARTH_M * lat.to_radians().cos())).to_degrees();
        }
        (lat, lon)
    }

    #[test]
    fn starts_after_gps_loss_and_moves_with_heading() {
        let mut e = Estimator::default();
        let (lat, lon) = run_with_gps(&mut e, 120, None, 90.0);
        let last = T0 + 119 * 1000;
        // 3 s dopo: ancora niente stima
        let mut i = Inputs {
            now: last + 3000,
            heading: Some(90.0 * DEG),
            scale: 1.0,
            ..Default::default()
        };
        i.fix = Some((lat, lon, last));
        e.step(&i);
        assert!(!e.active());
        // 10 minuti senza GPS, prua sempre a est: ~1543 m a est dell'ultimo fix
        let mut p = None;
        for s in 6..=600 {
            i.now = last + s * 1000;
            e.step(&i);
            p = e
                .values(i.now)
                .into_iter()
                .find(|(k, _)| *k == "nav.position");
        }
        let p = p.expect("posizione stimata").1;
        assert_eq!(p["est"], true);
        let d = dist_m(
            (lat, lon),
            (p["lat"].as_f64().unwrap(), p["lon"].as_f64().unwrap()),
        );
        assert!((d - 600.0 * 5.0 * KN).abs() < 20.0, "{d}");
        assert!(p["lon"].as_f64().unwrap() > lon);
        let err = p["errM"].as_f64().unwrap();
        // 15 + 15% di ~1543 + 0,1 × 600
        assert!((err - (15.0 + 0.15 * d + 60.0)).abs() < 5.0, "{err}");
    }

    #[test]
    fn learns_drift_between_heading_and_course() {
        // Prua 90°, ma sul fondo si va a 100° (corrente/scarroccio): la stima va a 100°.
        let mut e = Estimator::default();
        let (lat, lon) = run_with_gps(&mut e, 600, None, 100.0);
        let last = T0 + 599 * 1000;
        let mut i = Inputs {
            now: last,
            fix: Some((lat, lon, last)),
            heading: Some(90.0 * DEG),
            scale: 1.0,
            ..Default::default()
        };
        for s in 1..=300 {
            i.now = last + s * 1000;
            e.step(&i);
        }
        let dr = e.dr.as_ref().unwrap();
        assert_eq!(dr.mode, Mode::Heading);
        assert!((dr.course / DEG - 100.0).abs() < 1.0, "{}", dr.course / DEG);
    }

    #[test]
    fn learns_current_with_log() {
        // Sull'acqua 4 nodi a 90°, sul fondo 5 nodi a 90°: 1 nodo di corrente a favore.
        let mut e = Estimator::default();
        let (lat, lon) = run_with_gps(&mut e, 1800, Some(4.0 * KN), 90.0);
        let last = T0 + 1799 * 1000;
        // Senza GPS la barca gira verso nord (prua 0°): la corrente resta verso est.
        let mut i = Inputs {
            now: last,
            fix: Some((lat, lon, last)),
            heading: Some(0.0),
            stw: Some(4.0 * KN),
            scale: 1.0,
            ..Default::default()
        };
        for s in 1..=60 {
            i.now = last + s * 1000;
            e.step(&i);
        }
        let dr = e.dr.as_ref().unwrap();
        assert_eq!(dr.mode, Mode::Water);
        let (ce, cn) = (dr.speed * dr.course.sin(), dr.speed * dr.course.cos());
        assert!((ce - 1.0 * KN).abs() < 0.05, "est {ce}");
        assert!((cn - 4.0 * KN).abs() < 0.05, "nord {cn}");
    }

    #[test]
    fn gps_back_compares_and_stops() {
        let mut e = Estimator::default();
        let (lat, lon) = run_with_gps(&mut e, 60, None, 90.0);
        let last = T0 + 59 * 1000;
        let mut i = Inputs {
            now: last,
            fix: Some((lat, lon, last)),
            heading: Some(90.0 * DEG),
            scale: 1.0,
            ..Default::default()
        };
        for s in 1..=120 {
            i.now = last + s * 1000;
            e.step(&i);
        }
        assert!(e.active());
        // Il GPS torna 50 m più a nord di dove la stima mette la barca.
        let dr = e.dr.clone().unwrap();
        let now = last + 121_000;
        let mut g = gps(now, dr.lat + (50.0 / EARTH_M).to_degrees(), dr.lon);
        g.heading = Some(90.0 * DEG);
        let back = e.step(&g).expect("confronto");
        assert!(!e.active());
        assert!((back.off_m - 51.0).abs() < 5.0, "{}", back.off_m);
        assert_eq!(back.secs, 121);
        let v = e.values(now);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].1["active"], false);
        assert!(v[0].1["back"]["offM"].as_f64().is_some());
    }

    #[test]
    fn no_fix_no_estimate_and_cleared_forgets() {
        let mut e = Estimator::default();
        e.step(&Inputs {
            now: T0,
            heading: Some(0.0),
            ..Default::default()
        });
        assert!(e.values(T0).iter().all(|(k, _)| *k != "nav.position"));
        run_with_gps(&mut e, 30, None, 90.0);
        e.step(&Inputs {
            now: T0 + 60_000,
            heading: Some(0.0),
            scale: 1.0,
            ..Default::default()
        });
        assert!(e.active());
        e.step(&Inputs {
            now: T0 + 61_000,
            cleared: true,
            ..Default::default()
        });
        assert!(!e.active());
        e.step(&Inputs {
            now: T0 + 90_000,
            heading: Some(0.0),
            scale: 1.0,
            ..Default::default()
        });
        assert!(!e.active());
    }

    #[test]
    fn still_boat_stays_put() {
        // In porto (SOG rumore 0,2 nodi) la stima non si sposta.
        let mut e = Estimator::default();
        for s in 0..60 {
            let mut i = gps(T0 + s * 1000, 45.0, 13.0);
            i.sog = Some(0.2 * KN);
            i.cog = Some(1.0);
            i.heading = Some(2.0);
            e.step(&i);
        }
        let mut i = Inputs {
            now: T0,
            heading: Some(2.0),
            scale: 1.0,
            ..Default::default()
        };
        for s in 60..3600 {
            i.now = T0 + s * 1000;
            e.step(&i);
        }
        let dr = e.dr.as_ref().unwrap();
        assert!(dist_m((45.0, 13.0), (dr.lat, dr.lon)) < 0.5);
    }

    #[test]
    fn demo_time_scale_speeds_up() {
        let mut e = Estimator::default();
        let (lat, lon) = run_with_gps(&mut e, 60, None, 90.0);
        let last = T0 + 59 * 1000;
        let mut i = Inputs {
            now: last,
            fix: Some((lat, lon, last)),
            heading: Some(90.0 * DEG),
            scale: 10.0,
            ..Default::default()
        };
        for s in 6..=66 {
            i.now = last + s * 1000;
            e.step(&i);
        }
        let dr = e.dr.as_ref().unwrap();
        assert!((dr.dist - 660.0 * 5.0 * KN).abs() < 30.0, "{}", dr.dist);
    }
}
