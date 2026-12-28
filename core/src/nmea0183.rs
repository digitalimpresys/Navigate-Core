//! Parser NMEA 0183.
//!
//! Trasforma una frase (`$GPRMC,...*hh`) in una lista di aggiornamenti del bus
//! (`percorso -> valore`) già in unità SI: m/s, radianti, metri, °C, Pa.
//! Il talker ID (GP, GN, II, SD, WI, ...) è ignorato: conta solo il tipo di frase.

use serde_json::{Value, json};
use std::f64::consts::PI;

pub type Updates = Vec<(&'static str, Value)>;

#[derive(Debug, PartialEq)]
pub enum Error {
    /// Non è una frase NMEA (manca `$`, troppo corta, caratteri non validi).
    Framing,
    /// Checksum presente ma sbagliato.
    Checksum,
    /// Frase valida ma non (ancora) gestita, es. `!AIVDM`.
    Unsupported,
}

const KN: f64 = 1852.0 / 3600.0; // nodi -> m/s
const KMH: f64 = 1000.0 / 3600.0; // km/h -> m/s
const RAD: f64 = PI / 180.0;

pub fn parse(line: &str) -> Result<Updates, Error> {
    let line = line.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if line.starts_with('!') {
        return Err(Error::Unsupported); // AIS: fase 5
    }
    let body = line.strip_prefix('$').ok_or(Error::Framing)?;
    if !body.is_ascii() || body.len() < 6 {
        return Err(Error::Framing);
    }
    let (data, checksum) = match body.split_once('*') {
        Some((d, c)) => (d, Some(c)),
        None => (body, None),
    };
    if let Some(c) = checksum {
        let expected = u8::from_str_radix(c.get(..2).ok_or(Error::Checksum)?, 16)
            .map_err(|_| Error::Checksum)?;
        let actual = data.bytes().fold(0u8, |acc, b| acc ^ b);
        if actual != expected {
            return Err(Error::Checksum);
        }
    }

    let f: Vec<&str> = data.split(',').collect();
    let address = f[0];
    // Giroscopio Esp-Now (repository Esp-Now): contatore pacchetti e taratura 0-3.
    if address == "PNVIMU" {
        let cal = data
            .split(',')
            .nth(2)
            .and_then(|c| c.trim().parse::<i64>().ok())
            .ok_or(Error::Framing)?;
        return Ok(vec![("sys.imu.calibration", json!(cal))]);
    }
    if address.len() < 5 || address.starts_with('P') {
        return Err(Error::Unsupported); // proprietarie
    }
    let kind = &address[address.len() - 3..];
    let f = Fields(&f[1..]);
    let mut out = Updates::new();

    match kind {
        "RMC" => {
            // ora, stato, lat, N/S, lon, E/W, SOG kn, COG °T, data, var. magn., E/W
            if f.s(1) == "A" {
                position(&mut out, f.lat_lon(2));
                if let Some(v) = f.num(6) {
                    out.push(("nav.sog", json!(v * KN)));
                }
                if let Some(v) = f.num(7) {
                    out.push(("nav.cog", json!(v * RAD)));
                }
                if let Some(v) = f.num(9) {
                    let v = if f.s(10) == "W" { -v } else { v };
                    out.push(("nav.magneticVariation", json!(v * RAD)));
                }
            }
        }
        "GLL" => {
            // lat, N/S, lon, E/W, ora, stato
            if f.s(5) != "V" {
                position(&mut out, f.lat_lon(0));
            }
        }
        "GGA" => {
            // ora, lat, N/S, lon, E/W, qualità, satelliti, HDOP, altitudine, M, ...
            let quality = f.num(5).unwrap_or(0.0) as i64;
            out.push(("sys.gnss.quality", json!(quality)));
            if quality > 0 {
                position(&mut out, f.lat_lon(1));
            } else {
                out.push(("sys.gnss.fix", json!("none")));
            }
            if let Some(v) = f.num(6) {
                out.push(("sys.gnss.sats", json!(v as i64)));
            }
            if let Some(v) = f.num(7) {
                out.push(("sys.gnss.hdop", json!(v)));
            }
        }
        "GSA" => {
            // modo M/A, fix 1=nessuno 2=2D 3=3D, ...
            let fix = match f.s(1) {
                "2" => "2D",
                "3" => "3D",
                _ => "none",
            };
            out.push(("sys.gnss.fix", json!(fix)));
        }
        "VTG" => {
            // COG °T, T, COG °M, M, SOG kn, N, SOG km/h, K
            if let Some(v) = f.num(0) {
                out.push(("nav.cog", json!(v * RAD)));
            }
            if let Some(v) = f.num(4) {
                out.push(("nav.sog", json!(v * KN)));
            } else if let Some(v) = f.num(6) {
                out.push(("nav.sog", json!(v * KMH)));
            }
        }
        "HDT" => {
            if let Some(v) = f.num(0) {
                out.push(("nav.heading", json!(norm(v * RAD))));
            }
        }
        "HDM" => {
            if let Some(v) = f.num(0) {
                out.push(("nav.headingMagnetic", json!(norm(v * RAD))));
            }
        }
        "HDG" => {
            // prua magnetica, deviazione, E/W, variazione, E/W
            if let Some(mut v) = f.num(0) {
                if let Some(d) = f.num(1) {
                    v += if f.s(2) == "W" { -d } else { d };
                }
                out.push(("nav.headingMagnetic", json!(norm(v * RAD))));
            }
            if let Some(var) = f.num(3) {
                let var = if f.s(4) == "W" { -var } else { var };
                out.push(("nav.magneticVariation", json!(var * RAD)));
            }
        }
        "VHW" => {
            // prua °T, T, prua °M, M, STW kn, N, STW km/h, K
            if let Some(v) = f.num(0) {
                out.push(("nav.heading", json!(norm(v * RAD))));
            }
            if let Some(v) = f.num(2) {
                out.push(("nav.headingMagnetic", json!(norm(v * RAD))));
            }
            if let Some(v) = f.num(4) {
                out.push(("nav.stw", json!(v * KN)));
            } else if let Some(v) = f.num(6) {
                out.push(("nav.stw", json!(v * KMH)));
            }
        }
        "DPT" => {
            // profondità sotto il trasduttore (m), offset (+ alla superficie, - alla chiglia)
            if let Some(v) = f.num(0) {
                out.push(("nav.depthBelowTransducer", json!(v)));
            }
            if let Some(v) = f.num(1) {
                out.push(("nav.depthTransducerOffset", json!(v)));
            }
        }
        "DBT" => {
            // piedi, f, metri, M, braccia, F
            let m = f.num(2).or_else(|| f.num(0).map(|ft| ft * 0.3048));
            if let Some(v) = m {
                out.push(("nav.depthBelowTransducer", json!(v)));
            }
        }
        "MWV" => {
            // angolo, R (relativo)/T (vero), velocità, unità K/M/N/S, stato A/V
            if f.s(4) != "V"
                && let (Some(a), Some(s)) = (f.num(0), f.num(2))
            {
                let speed = match f.s(3) {
                    "M" => s,
                    "K" => s * KMH,
                    _ => s * KN,
                };
                let angle = json!(signed(a * RAD));
                if f.s(1) == "T" {
                    out.push(("wind.twa", angle));
                    out.push(("wind.tws", json!(speed)));
                } else {
                    out.push(("wind.awa", angle));
                    out.push(("wind.aws", json!(speed)));
                }
            }
        }
        "VWR" => {
            // angolo 0-180, L/R, nodi, N, m/s, M, km/h, K
            if let Some(a) = f.num(0) {
                let a = if f.s(1) == "L" { -a } else { a };
                out.push(("wind.awa", json!(a * RAD)));
            }
            if let Some(s) = f.num(4).or_else(|| f.num(2).map(|k| k * KN)) {
                out.push(("wind.aws", json!(s)));
            }
        }
        "MWD" => {
            // direzione °T, T, direzione °M, M, nodi, N, m/s, M
            if let Some(d) = f.num(0) {
                out.push(("wind.twd", json!(norm(d * RAD))));
            }
            if let Some(s) = f.num(6).or_else(|| f.num(4).map(|k| k * KN)) {
                out.push(("wind.tws", json!(s)));
            }
        }
        "MTW" => {
            if let Some(v) = f.num(0) {
                out.push(("env.waterTemp", json!(v)));
            }
        }
        "MTA" => {
            if let Some(v) = f.num(0) {
                out.push(("env.airTemp", json!(v)));
            }
        }
        "MDA" => {
            // pressione inHg, I, bar, B, aria °C, C, acqua °C, C, umidità %, ...
            if let Some(b) = f.num(2) {
                out.push(("env.pressure", json!(b * 1e5)));
            } else if let Some(i) = f.num(0) {
                out.push(("env.pressure", json!(i * 3386.389)));
            }
            if let Some(v) = f.num(4) {
                out.push(("env.airTemp", json!(v)));
            }
            if let Some(v) = f.num(6) {
                out.push(("env.waterTemp", json!(v)));
            }
            if let Some(v) = f.num(8) {
                out.push(("env.humidity", json!(v / 100.0)));
            }
        }
        "XDR" => {
            // gruppi di 4 campi: tipo, valore, unità, nome
            for g in f.0.chunks(4) {
                let g = Fields(g);
                let (Some(v), name) = (g.num(1), g.s(3).to_ascii_uppercase()) else {
                    continue;
                };
                match (g.s(0), g.s(2)) {
                    ("A", "D") if name.contains("ROLL") || name == "HEEL" => {
                        out.push(("nav.roll", json!(v * RAD)))
                    }
                    ("A", "D") if name.contains("PTCH") || name.contains("PITCH") => {
                        out.push(("nav.pitch", json!(v * RAD)))
                    }
                    ("P", "B") => out.push(("env.pressure", json!(v * 1e5))),
                    ("P", "P") => out.push(("env.pressure", json!(v))),
                    // batteria servizi, come la manda il ponte NMEA 2000
                    ("U", "V") if name == "BATTERY" => {
                        out.push(("elec.battery.house.voltage", json!(v)))
                    }
                    ("C", "C") if name.contains("AIR") || name.contains("ENV_OUTAIR") => {
                        out.push(("env.airTemp", json!(v)))
                    }
                    _ => {}
                }
            }
        }
        "RSA" => {
            // timone dritta, stato; negativo = barra a sinistra
            if f.s(1) == "A"
                && let Some(v) = f.num(0)
            {
                out.push(("nav.rudder", json!(v * RAD)));
            }
        }
        "ROT" => {
            if f.s(1) == "A"
                && let Some(v) = f.num(0)
            {
                out.push(("nav.rateOfTurn", json!(v * RAD / 60.0)));
            }
        }
        "RMB" => {
            // stato, XTE nm, L/R (dove correggere), wp origine, wp destinazione,
            // lat, N/S, lon, E/W, distanza nm, rilevamento °T, velocità verso wp, arrivo
            if f.s(0) == "A" {
                if let Some(x) = f.num(1) {
                    // "correggi a dritta" = siamo a sinistra della rotta (XTE negativo)
                    let x = if f.s(2) == "R" { -x } else { x };
                    out.push(("route.xte", json!(x * 1852.0)));
                }
                let mut wp = serde_json::Map::new();
                wp.insert("name".into(), json!(f.s(4)));
                if let Some((lat, lon)) = f.lat_lon(5) {
                    wp.insert("lat".into(), json!(lat));
                    wp.insert("lon".into(), json!(lon));
                }
                out.push(("route.nextWp", Value::Object(wp)));
                if let Some(v) = f.num(9) {
                    out.push(("route.dtw", json!(v * 1852.0)));
                }
                if let Some(v) = f.num(10) {
                    out.push(("route.btw", json!(norm(v * RAD))));
                }
            }
        }
        _ => return Err(Error::Unsupported),
    }
    Ok(out)
}

/// Calcola il checksum e restituisce la frase completa (`$...*hh`).
pub fn sentence(data: &str) -> String {
    let cs = data.bytes().fold(0u8, |acc, b| acc ^ b);
    format!("${data}*{cs:02X}")
}

fn position(out: &mut Updates, p: Option<(f64, f64)>) {
    if let Some((lat, lon)) = p {
        out.push(("nav.position", json!({ "lat": lat, "lon": lon })));
    }
}

/// Angolo in [0, 2π).
pub fn norm(a: f64) -> f64 {
    a.rem_euclid(2.0 * PI)
}

/// Angolo in (-π, π].
pub fn signed(a: f64) -> f64 {
    let a = norm(a);
    if a > PI { a - 2.0 * PI } else { a }
}

struct Fields<'a>(&'a [&'a str]);

impl Fields<'_> {
    fn s(&self, i: usize) -> &str {
        self.0.get(i).copied().unwrap_or("")
    }

    fn num(&self, i: usize) -> Option<f64> {
        self.s(i).parse::<f64>().ok().filter(|v| v.is_finite())
    }

    /// Coppia `ddmm.mmmm,N,dddmm.mmmm,E` a partire dal campo `i`.
    fn lat_lon(&self, i: usize) -> Option<(f64, f64)> {
        let lat = dm(self.num(i)?);
        let lon = dm(self.num(i + 2)?);
        let lat = if self.s(i + 1) == "S" { -lat } else { lat };
        let lon = if self.s(i + 3) == "W" { -lon } else { lon };
        ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
    }
}

fn dm(v: f64) -> f64 {
    let deg = (v / 100.0).trunc();
    deg + (v - deg * 100.0) / 60.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(u: &'a Updates, path: &str) -> &'a Value {
        &u.iter()
            .find(|(p, _)| *p == path)
            .unwrap_or_else(|| panic!("manca {path}"))
            .1
    }
    fn f(u: &Updates, path: &str) -> f64 {
        get(u, path).as_f64().unwrap()
    }

    #[test]
    fn rmc() {
        let u =
            parse("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A").unwrap();
        let p = get(&u, "nav.position");
        assert!((p["lat"].as_f64().unwrap() - 48.1173).abs() < 1e-4);
        assert!((p["lon"].as_f64().unwrap() - 11.516_666).abs() < 1e-4);
        assert!((f(&u, "nav.sog") - 22.4 * KN).abs() < 1e-9);
        assert!((f(&u, "nav.cog") - 84.4 * RAD).abs() < 1e-9);
        assert!((f(&u, "nav.magneticVariation") + 3.1 * RAD).abs() < 1e-9);
    }

    #[test]
    fn rmc_void_has_no_position() {
        let u = parse(&sentence("GPRMC,123519,V,,,,,,,230394,,")).unwrap();
        assert!(u.is_empty());
    }

    #[test]
    fn bad_checksum() {
        assert_eq!(
            parse("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*00"),
            Err(Error::Checksum)
        );
        assert_eq!(parse("ciao"), Err(Error::Framing));
        assert_eq!(
            parse("!AIVDM,1,1,,A,13aEOK?P00PD2wVMdLDRhgvL289?,0*26"),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn gga_and_gsa() {
        let u = parse("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47").unwrap();
        assert_eq!(get(&u, "sys.gnss.sats"), &json!(8));
        let u = parse(&sentence("GNGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1")).unwrap();
        assert_eq!(get(&u, "sys.gnss.fix"), &json!("3D"));
    }

    #[test]
    fn wind_relative_port() {
        let u = parse(&sentence("WIMWV,315.0,R,12.0,N,A")).unwrap();
        assert!((f(&u, "wind.awa") + 45.0 * RAD).abs() < 1e-9);
        assert!((f(&u, "wind.aws") - 12.0 * KN).abs() < 1e-9);
        let u = parse(&sentence("IIVWR,45.0,L,12.0,N,6.17,M,22.2,K")).unwrap();
        assert!((f(&u, "wind.awa") + 45.0 * RAD).abs() < 1e-9);
    }

    #[test]
    fn heading_depth_water() {
        let u = parse(&sentence("HCHDG,98.3,0.0,E,12.6,W")).unwrap();
        assert!((f(&u, "nav.headingMagnetic") - 98.3 * RAD).abs() < 1e-9);
        assert!((f(&u, "nav.magneticVariation") + 12.6 * RAD).abs() < 1e-9);
        let u = parse(&sentence("SDDPT,12.4,-1.2")).unwrap();
        assert_eq!(f(&u, "nav.depthBelowTransducer"), 12.4);
        assert_eq!(f(&u, "nav.depthTransducerOffset"), -1.2);
        let u = parse(&sentence("SDDBT,40.7,f,12.4,M,6.8,F")).unwrap();
        assert_eq!(f(&u, "nav.depthBelowTransducer"), 12.4);
        let u = parse(&sentence("IIVHW,,T,,M,6.5,N,12.0,K")).unwrap();
        assert!((f(&u, "nav.stw") - 6.5 * KN).abs() < 1e-9);
        let u = parse(&sentence("YXMTW,17.5,C")).unwrap();
        assert_eq!(f(&u, "env.waterTemp"), 17.5);
    }

    #[test]
    fn gyro_esp_now() {
        let u = parse(&sentence("HCHDM,231.4,M")).unwrap();
        assert!((f(&u, "nav.headingMagnetic") - 231.4 * RAD).abs() < 1e-9);
        let u = parse(&sentence("TIROT,35.2,A")).unwrap();
        assert!((f(&u, "nav.rateOfTurn") - 35.2 * RAD / 60.0).abs() < 1e-12);
        let u = parse(&sentence("PNVIMU,1234,3")).unwrap();
        assert_eq!(get(&u, "sys.imu.calibration"), &json!(3));
    }

    #[test]
    fn xdr_roll_and_rmb() {
        let u = parse(&sentence("IIXDR,A,-12.5,D,ROLL,A,2.0,D,PTCH")).unwrap();
        assert!((f(&u, "nav.roll") + 12.5 * RAD).abs() < 1e-9);
        assert!((f(&u, "nav.pitch") - 2.0 * RAD).abs() < 1e-9);
        let u = parse(&sentence(
            "ECRMB,A,0.20,R,A,B,4245.00,N,01018.00,E,2.5,45.0,6.0,V",
        ))
        .unwrap();
        assert!((f(&u, "route.xte") + 0.2 * 1852.0).abs() < 1e-6);
        assert_eq!(get(&u, "route.nextWp")["name"], json!("B"));
        assert!((f(&u, "route.dtw") - 2.5 * 1852.0).abs() < 1e-6);
    }
}
