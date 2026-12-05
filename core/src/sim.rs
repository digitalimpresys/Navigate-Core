//! Simulatore NMEA 0183: una barca a vela che fa il giro dell'isola inventata
//! della carta demo. Genera frasi NMEA vere e le passa allo stesso parser dei
//! sensori, così prova tutta la catena. Ha la priorità più bassa: un sensore
//! reale vince sempre.

use crate::bus::{Bus, Source};
use crate::nmea0183::sentence;
use crate::sources::Input;
use std::f64::consts::PI;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PRIORITY: u8 = 250;
pub const SOURCE_NAME: &str = "simulatore";

const ORIGIN: (f64, f64) = (42.75, 10.3); // come ui/js/world.js
const ROUTE: [(&str, f64, f64); 5] = [
    ("Partenza", 0.0, 0.0),
    ("Punta Nera", -1.5, 4.5),
    ("Cala Azzurra", 2.5, 8.5),
    ("Porto Lume", 8.6, 7.0),
    ("Secca del Faro", 6.0, 1.8),
];
const VARIATION_DEG: f64 = 2.8; // declinazione magnetica est
const TICK: Duration = Duration::from_millis(250);
const RAD: f64 = PI / 180.0;

pub fn spawn(bus: Arc<Bus>, time_scale: f64) -> Arc<Input> {
    let input = Input::new(
        bus.clone(),
        Source::new(SOURCE_NAME, PRIORITY),
        "simulatore NMEA".into(),
    );
    let task = input.clone();
    tokio::spawn(async move {
        let mut boat = Boat::new();
        let mut tick = tokio::time::interval(TICK);
        let mut n: u64 = 0;
        let mut was_on = false;
        loop {
            tick.tick().await;
            // Solo con la modalità dimostrazione accesa; allo spegnimento i valori spariscono.
            let on = crate::demo::active();
            if on != was_on {
                task.set_connected(on, None);
                if !on {
                    bus.release(SOURCE_NAME);
                }
                was_on = on;
            }
            if !on {
                continue;
            }
            boat.step(TICK.as_secs_f64() * time_scale.max(0.1));
            for s in boat.sentences(n.is_multiple_of(4)) {
                task.line(s.as_bytes());
            }
            n += 1;
        }
    });
    input
}

struct Boat {
    t: f64,
    x: f64,
    y: f64,
    hdg: f64,
    /// Prua con il rumore delle onde, quella che vedrebbe la bussola.
    hdg_noisy: f64,
    stw: f64,
    wp: usize,
    sog: f64,
    cog: f64,
    awa: f64,
    aws: f64,
    depth: f64,
    roll: f64,
    xte: f64,
    dtw: f64,
    btw: f64,
}

impl Boat {
    fn new() -> Self {
        Self {
            t: 0.0,
            x: -1.6,
            y: 3.7,
            hdg: 40.0,
            hdg_noisy: 40.0,
            stw: 6.0,
            wp: 2,
            sog: 0.0,
            cog: 0.0,
            awa: 0.0,
            aws: 0.0,
            depth: 20.0,
            roll: 0.0,
            xte: 0.0,
            dtw: 0.0,
            btw: 0.0,
        }
    }

    fn step(&mut self, dt: f64) {
        self.t += dt;
        let t = self.t;
        let tws = 13.5 + 2.2 * (t / 420.0).sin() + 0.8 * (t / 37.0).sin();
        let twd = 300.0 + 6.0 * (t / 600.0).sin() + 2.0 * (t / 53.0).sin();

        // Pilota: punta al prossimo waypoint.
        let (_, wx, wy) = ROUTE[self.wp];
        let mut dist = (wx - self.x).hypot(wy - self.y);
        if dist < 0.08 {
            self.wp = (self.wp + 1) % ROUTE.len();
        }
        let (_, wx, wy) = ROUTE[self.wp];
        let (dx, dy) = (wx - self.x, wy - self.y);
        dist = dx.hypot(dy);
        let btw = (dx.atan2(dy) / RAD).rem_euclid(360.0);
        let err = wrap(btw - self.hdg);
        self.hdg = (self.hdg + err.clamp(-6.0, 6.0) * (dt / 6.0).min(1.0)).rem_euclid(360.0);
        let hdg = (self.hdg + 2.5 * (t / 9.0).sin() + 1.2 * (t / 3.1).sin()).rem_euclid(360.0);

        let twa = wrap(twd - hdg);
        let target = (tws * polar(twa)).min(7.6);
        self.stw += (target - self.stw) * (dt / 20.0).min(1.0);

        // Corrente leggera verso est.
        let vx = self.stw * (hdg * RAD).sin() + 0.25;
        let vy = self.stw * (hdg * RAD).cos() + 0.05;
        self.x += vx * dt / 3600.0;
        self.y += vy * dt / 3600.0;

        // Vento apparente (vettore "da dove viene", x dritta, y prua).
        let ax = tws * (twa * RAD).sin();
        let ay = tws * (twa * RAD).cos() + self.stw;
        self.aws = ax.hypot(ay);
        self.awa = ax.atan2(ay) / RAD;
        self.roll = (-self.awa.signum() * self.aws * 0.9).clamp(-25.0, 25.0);
        self.sog = vx.hypot(vy);
        self.cog = (vx.atan2(vy) / RAD).rem_euclid(360.0);

        // Profondità: bassa vicino alla costa e alle isole.
        let land = [(3.0, 4.6, 1.3), (-3.2, -2.6, 0.5)]
            .iter()
            .map(|(cx, cy, r)| ((cx - self.x).hypot(cy - self.y) - r).max(0.0))
            .fold((10.2 - self.x).max(0.0), f64::min);
        self.depth = 2.6 + 48.0 * (1.0 - (-land / 1.3).exp()) + 0.15 * (t / 2.3).sin();

        // Errore di rotta rispetto alla tratta corrente (>0 = a dritta).
        let (_, px, py) = ROUTE[(self.wp + ROUTE.len() - 1) % ROUTE.len()];
        let (lx, ly) = (wx - px, wy - py);
        let ll = lx.hypot(ly).max(1e-6);
        self.xte = ((self.x - px) * ly - (self.y - py) * lx) / ll;
        self.dtw = dist;
        self.btw = btw;
        self.hdg_noisy = hdg;
    }

    fn sentences(&self, slow: bool) -> Vec<String> {
        let mag = (self.hdg_noisy - VARIATION_DEG).rem_euclid(360.0);
        let awa = self.awa.rem_euclid(360.0);
        let mut out = vec![
            sentence(&format!("HCHDG,{mag:.1},,,{VARIATION_DEG:.1},E")),
            sentence(&format!("WIMWV,{awa:.1},R,{:.1},N,A", self.aws)),
            sentence(&format!("IIXDR,A,{:.1},D,ROLL", self.roll)),
        ];
        if slow {
            let (lat, lon) = to_lat_lon(self.x, self.y);
            let (time, date) = utc_now();
            let (la, ns) = nmea_coord(lat, 2, 'N', 'S');
            let (lo, ew) = nmea_coord(lon, 3, 'E', 'W');
            let sats = 11 + ((self.t / 300.0).sin() * 2.0).round() as i64;
            let (_, wx, wy) = ROUTE[self.wp];
            let (wlat, wlon) = to_lat_lon(wx, wy);
            let (wla, wns) = nmea_coord(wlat, 2, 'N', 'S');
            let (wlo, wew) = nmea_coord(wlon, 3, 'E', 'W');
            let (prev, ..) = ROUTE[(self.wp + ROUTE.len() - 1) % ROUTE.len()];
            out.extend([
                sentence(&format!(
                    "GPRMC,{time},A,{la},{ns},{lo},{ew},{:.1},{:.1},{date},{VARIATION_DEG:.1},E,A",
                    self.sog, self.cog
                )),
                sentence(&format!(
                    "GPGGA,{time},{la},{ns},{lo},{ew},1,{sats:02},0.9,2.0,M,47.0,M,,"
                )),
                sentence("GPGSA,A,3,02,05,07,09,13,15,18,20,26,29,,,1.6,0.9,1.3"),
                sentence(&format!(
                    "IIVHW,,T,{mag:.1},M,{:.2},N,{:.2},K",
                    self.stw,
                    self.stw * 1.852
                )),
                sentence(&format!("SDDPT,{:.1},0.0", self.depth)),
                sentence(&format!(
                    "YXMTW,{:.1},C",
                    17.8 + 0.3 * (self.t / 800.0).sin()
                )),
                sentence(&format!(
                    "WIMDA,,I,{:.4},B,{:.1},C,,C,,,,C,,T,,M,,N,,M",
                    1.0158 + 0.0004 * (self.t / 1500.0).sin(),
                    19.4 + 0.6 * (self.t / 500.0).sin()
                )),
                sentence(&format!(
                    "ECRMB,A,{:.3},{},{prev},{},{wla},{wns},{wlo},{wew},{:.2},{:.1},{:.1},V",
                    self.xte.abs(),
                    if self.xte > 0.0 { "L" } else { "R" },
                    ROUTE[self.wp].0,
                    self.dtw,
                    self.btw,
                    self.sog
                )),
            ]);
        }
        out
    }
}

fn wrap(d: f64) -> f64 {
    (d + 540.0).rem_euclid(360.0) - 180.0
}

/// Polare semplificata: frazione della velocità del vento reale.
fn polar(twa: f64) -> f64 {
    const P: [(f64, f64); 8] = [
        (0.0, 0.0),
        (35.0, 0.36),
        (45.0, 0.5),
        (60.0, 0.58),
        (90.0, 0.62),
        (120.0, 0.6),
        (150.0, 0.5),
        (180.0, 0.42),
    ];
    let a = twa.abs();
    P.windows(2)
        .find(|w| a <= w[1].0)
        .map(|w| w[0].1 + (a - w[0].0) / (w[1].0 - w[0].0) * (w[1].1 - w[0].1))
        .unwrap_or(0.42)
}

fn to_lat_lon(x: f64, y: f64) -> (f64, f64) {
    let cos0 = (ORIGIN.0 * RAD).cos();
    (ORIGIN.0 + y / 60.0, ORIGIN.1 + x / (60.0 * cos0))
}

/// Gradi decimali -> `ddmm.mmmm` (o `dddmm.mmmm`) e emisfero.
fn nmea_coord(v: f64, deg_digits: usize, pos: char, neg: char) -> (String, char) {
    let a = v.abs();
    let d = a.trunc();
    let m = (a - d) * 60.0;
    (
        format!("{:0w$}{:07.4}", d as u32, m, w = deg_digits),
        if v >= 0.0 { pos } else { neg },
    )
}

/// Ora `hhmmss.ss` e data `ddmmyy` UTC dall'orologio di sistema.
fn utc_now() -> (String, String) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0) as i64;
    let secs = ms.div_euclid(1000);
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Algoritmo "civil from days" (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let time = format!(
        "{:02}{:02}{:02}.{:02}",
        sod / 3600,
        sod / 60 % 60,
        sod % 60,
        ms.rem_euclid(1000) / 10
    );
    (time, format!("{day:02}{month:02}{:02}", year % 100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nmea0183::parse;

    #[test]
    fn sentences_parse() {
        let mut b = Boat::new();
        b.step(1.0);
        for s in b.sentences(true) {
            let u = parse(&s).unwrap_or_else(|e| panic!("{s}: {e:?}"));
            assert!(!u.is_empty(), "{s}");
        }
    }

    #[test]
    fn coord_format() {
        assert_eq!(nmea_coord(42.5, 2, 'N', 'S'), ("4230.0000".into(), 'N'));
        assert_eq!(nmea_coord(-9.25, 3, 'E', 'W'), ("00915.0000".into(), 'W'));
    }
}
