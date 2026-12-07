//! AIS: le navi e le barche con trasponder, dal ricevitore di bordo.
//!
//! Arrivano in due modi: frasi NMEA 0183 `!AIVDM` (cavo seriale/USB, rete UDP/TCP) o PGN
//! NMEA 2000 (129038/129039 posizione, 129794/129809/129810 nome e tipo). Qui si leggono e si
//! mettono da parte; il ciclo del traffico (lora/mod.rs) li unisce alle barche LoRa, calcola
//! il rischio di collisione e li pubblica in `ais.targets`.
//!
//! `!AIVDO` (la nostra barca vista dal nostro trasponder) si conta ma non si mostra.

use std::collections::HashMap;
use std::sync::Mutex;

/// Una posizione ricevuta (gradi, nodi).
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub mmsi: u32,
    pub lat: f64,
    pub lon: f64,
    pub cog: Option<f64>,
    pub sog: Option<f64>,
    pub heading: Option<f64>,
    /// 'A' (navi, obbligatorio) o 'B' (diporto)
    pub class: char,
}

/// Nome, nominativo e tipo di nave (messaggi statici).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Static {
    pub name: String,
    pub callsign: String,
    pub ship_type: u8,
}

/// Parti di un messaggio su più frasi: (totale, parti, istante della prima).
type Frag = (usize, Vec<Option<String>>, u64);

#[derive(Default)]
struct Store {
    pending: Vec<Report>,
    statics: HashMap<u32, Static>,
    /// frammenti di un messaggio su più frasi: (id sequenza, canale) -> (totale, parti, istante)
    frags: HashMap<(String, String), Frag>,
    messages: u64,
    own: u64,
    last_ms: u64,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Store::default))
}

/// Le posizioni arrivate dall'ultima volta, con il nome se già noto.
pub fn drain() -> Vec<(Report, Option<Static>)> {
    with(|s| {
        let p = std::mem::take(&mut s.pending);
        p.into_iter()
            .map(|r| {
                let st = s.statics.get(&r.mmsi).cloned();
                (r, st)
            })
            .collect()
    })
}

#[cfg(test)]
fn static_of(mmsi: u32) -> Option<Static> {
    with(|s| s.statics.get(&mmsi).cloned())
}

/// Messaggi AIS ricevuti, di cui della nostra barca, e quando l'ultimo (ms).
pub fn stats() -> (u64, u64, u64) {
    with(|s| (s.messages, s.own, s.last_ms))
}

enum Decoded {
    Pos(Report),
    Static(u32, Static),
    Other,
}

fn store(d: Decoded) {
    with(|s| {
        s.messages += 1;
        s.last_ms = crate::bus::now_ms();
        match d {
            Decoded::Pos(r) => {
                if s.pending.len() < 2000 {
                    s.pending.push(r);
                }
            }
            Decoded::Static(mmsi, st) => {
                let e = s.statics.entry(mmsi).or_default();
                if !st.name.is_empty() {
                    e.name = st.name;
                }
                if !st.callsign.is_empty() {
                    e.callsign = st.callsign;
                }
                if st.ship_type != 0 {
                    e.ship_type = st.ship_type;
                }
                if s.statics.len() > 5000 {
                    s.statics.clear();
                }
            }
            Decoded::Other => {}
        }
    });
}

static COUNTS: Mutex<(usize, usize)> = Mutex::new((0, 0));

/// Quante navi AIS e barche LoRa sono sulla carta adesso (dal ciclo del traffico).
pub fn set_counts(ais: usize, lora: usize) {
    *COUNTS.lock().unwrap_or_else(|e| e.into_inner()) = (ais, lora);
}

/// Navi AIS sulla carta adesso.
pub fn targets() -> usize {
    COUNTS.lock().unwrap_or_else(|e| e.into_inner()).0
}

/// Stato per il Setup → Traffico.
async fn status() -> axum::Json<serde_json::Value> {
    let (messages, own, last) = stats();
    let (ais, lora) = *COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let age = (last > 0).then(|| crate::bus::now_ms().saturating_sub(last) / 1000);
    axum::Json(serde_json::json!({
        "ais": { "messages": messages, "own": own, "lastAgeS": age, "targets": ais },
        "lora": { "targets": lora },
    }))
}

pub fn router() -> axum::Router {
    axum::Router::new().route("/api/v1/traffic", axum::routing::get(status))
}

// ---------------- NMEA 0183 ----------------

/// Una riga che comincia con `!`: se è AIS la legge e risponde true.
pub fn feed_0183(line: &str) -> bool {
    let line = line.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    let Some(body) = line.strip_prefix('!') else {
        return false;
    };
    let Some((data, sum)) = body.split_once('*') else {
        return false;
    };
    let ck = data.bytes().fold(0u8, |a, b| a ^ b);
    if u8::from_str_radix(sum.get(..2).unwrap_or(""), 16).ok() != Some(ck) {
        return false;
    }
    let f: Vec<&str> = data.split(',').collect();
    if f.len() < 7 || f[0].len() != 5 {
        return false;
    }
    let own = match &f[0][2..] {
        "VDM" => false,
        "VDO" => true,
        _ => return false,
    };
    let (Ok(total), Ok(num)) = (f[1].parse::<usize>(), f[2].parse::<usize>()) else {
        return false;
    };
    if total == 0 || total > 9 || num == 0 || num > total {
        return false;
    }
    let fill: usize = f[6].parse().unwrap_or(0);
    let payload = if total == 1 {
        Some(f[5].to_string())
    } else {
        let key = (f[3].to_string(), f[4].to_string());
        let now = crate::bus::now_ms();
        with(|s| {
            s.frags.retain(|_, v| now.saturating_sub(v.2) < 5000);
            let e = s
                .frags
                .entry(key.clone())
                .or_insert_with(|| (total, vec![None; total], now));
            if e.0 != total || num == 1 {
                *e = (total, vec![None; total], now);
            }
            e.1[num - 1] = Some(f[5].to_string());
            if e.1.iter().all(Option::is_some) {
                let p: String = e.1.iter().flatten().map(String::as_str).collect();
                s.frags.remove(&key);
                Some(p)
            } else {
                None
            }
        })
    };
    if let Some(p) = payload {
        if own {
            with(|s| {
                s.messages += 1;
                s.own += 1;
                s.last_ms = crate::bus::now_ms();
            });
        } else if let Some(bits) = unarmor(&p, fill) {
            store(decode_bits(&bits));
        }
    }
    true
}

/// Caratteri a 6 bit del payload -> bit.
fn unarmor(p: &str, fill: usize) -> Option<Vec<u8>> {
    let mut bits = Vec::with_capacity(p.len() * 6);
    for c in p.bytes() {
        if !(48..=119).contains(&c) || (88..=95).contains(&c) {
            return None;
        }
        let mut v = c - 48;
        if v > 40 {
            v -= 8;
        }
        for i in (0..6).rev() {
            bits.push((v >> i) & 1);
        }
    }
    bits.truncate(bits.len().saturating_sub(fill.min(5)));
    Some(bits)
}

fn uint(b: &[u8], start: usize, len: usize) -> Option<u64> {
    let s = b.get(start..start + len)?;
    Some(s.iter().fold(0u64, |a, &x| (a << 1) | x as u64))
}

fn int(b: &[u8], start: usize, len: usize) -> Option<i64> {
    let u = uint(b, start, len)? as i64;
    Some(if u & (1 << (len - 1)) != 0 {
        u - (1 << len)
    } else {
        u
    })
}

fn text(b: &[u8], start: usize, chars: usize) -> String {
    let mut s = String::new();
    for i in 0..chars {
        let Some(v) = uint(b, start + i * 6, 6) else {
            break;
        };
        let c = if v < 32 { v as u8 + 64 } else { v as u8 };
        if c == b'@' {
            break;
        }
        s.push(c as char);
    }
    s.trim().to_string()
}

fn position(b: &[u8], lon_at: usize, lat_at: usize) -> Option<(f64, f64)> {
    let lon = int(b, lon_at, 28)? as f64 / 600_000.0;
    let lat = int(b, lat_at, 27)? as f64 / 600_000.0;
    (lon.abs() <= 180.0 && lat.abs() <= 90.0 && !(lat == 0.0 && lon == 0.0)).then_some((lat, lon))
}

fn sog_cog_hdg(b: &[u8], sog_at: usize, cog_at: usize, hdg_at: usize) -> [Option<f64>; 3] {
    let sog = uint(b, sog_at, 10)
        .filter(|v| *v < 1023)
        .map(|v| v as f64 / 10.0);
    let cog = uint(b, cog_at, 12)
        .filter(|v| *v < 3600)
        .map(|v| v as f64 / 10.0);
    let hdg = uint(b, hdg_at, 9).filter(|v| *v < 360).map(|v| v as f64);
    [sog, cog, hdg]
}

fn decode_bits(b: &[u8]) -> Decoded {
    let (Some(kind), Some(mmsi)) = (uint(b, 0, 6), uint(b, 8, 30)) else {
        return Decoded::Other;
    };
    let mmsi = mmsi as u32;
    let pos = |lon_at, lat_at, sog_at, cog_at, hdg_at, class| {
        let Some((lat, lon)) = position(b, lon_at, lat_at) else {
            return Decoded::Other;
        };
        let [sog, cog, heading] = sog_cog_hdg(b, sog_at, cog_at, hdg_at);
        Decoded::Pos(Report {
            mmsi,
            lat,
            lon,
            cog,
            sog,
            heading,
            class,
        })
    };
    match kind {
        1..=3 => pos(61, 89, 50, 116, 128, 'A'),
        18 => pos(57, 85, 46, 112, 124, 'B'),
        19 => {
            let st = Static {
                name: text(b, 143, 20),
                ship_type: uint(b, 263, 8).unwrap_or(0) as u8,
                ..Default::default()
            };
            store(Decoded::Static(mmsi, st));
            pos(57, 85, 46, 112, 124, 'B')
        }
        5 => Decoded::Static(
            mmsi,
            Static {
                callsign: text(b, 70, 7),
                name: text(b, 112, 20),
                ship_type: uint(b, 232, 8).unwrap_or(0) as u8,
            },
        ),
        24 => match uint(b, 38, 2) {
            Some(0) => Decoded::Static(
                mmsi,
                Static {
                    name: text(b, 40, 20),
                    ..Default::default()
                },
            ),
            Some(1) => Decoded::Static(
                mmsi,
                Static {
                    ship_type: uint(b, 40, 8).unwrap_or(0) as u8,
                    callsign: text(b, 90, 7),
                    ..Default::default()
                },
            ),
            _ => Decoded::Other,
        },
        _ => Decoded::Other,
    }
}

// ---------------- NMEA 2000 ----------------

/// PGN AIS (tutti fast packet).
pub const N2K_PGNS: [u32; 5] = [129038, 129039, 129794, 129809, 129810];

fn n2k_text(d: &[u8], start: usize, len: usize) -> String {
    let s: String = d
        .get(start..start + len)
        .unwrap_or(&[])
        .iter()
        .take_while(|&&c| c != 0 && c != 0xff && c != b'@')
        .map(|&c| {
            if c.is_ascii_graphic() || c == b' ' {
                c as char
            } else {
                ' '
            }
        })
        .collect();
    s.trim().to_string()
}

fn n2k_decode(pgn: u32, d: &[u8]) -> Decoded {
    let le32 = |i: usize| {
        d.get(i..i + 4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    };
    let le16 = |i: usize| d.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let Some(mmsi) = le32(1).filter(|m| *m != 0 && *m < 1_000_000_000) else {
        return Decoded::Other;
    };
    match pgn {
        129038 | 129039 => {
            let (Some(lon), Some(lat)) = (le32(5), le32(9)) else {
                return Decoded::Other;
            };
            let (lon, lat) = (lon as i32, lat as i32);
            if lon == i32::MAX || lat == i32::MAX {
                return Decoded::Other;
            }
            let (lon, lat) = (lon as f64 * 1e-7, lat as f64 * 1e-7);
            if lon.abs() > 180.0 || lat.abs() > 90.0 {
                return Decoded::Other;
            }
            let ang = |v: Option<u16>| {
                v.filter(|v| *v < 0xfffd)
                    .map(|v| (v as f64 * 1e-4).to_degrees().rem_euclid(360.0))
            };
            Decoded::Pos(Report {
                mmsi,
                lat,
                lon,
                cog: ang(le16(14)),
                sog: le16(16)
                    .filter(|v| *v < 0xfffd)
                    .map(|v| v as f64 * 0.01 * 3600.0 / 1852.0),
                heading: ang(le16(21)),
                class: if pgn == 129038 { 'A' } else { 'B' },
            })
        }
        129794 => Decoded::Static(
            mmsi,
            Static {
                callsign: n2k_text(d, 9, 7),
                name: n2k_text(d, 16, 20),
                ship_type: d.get(36).copied().filter(|v| *v != 0xff).unwrap_or(0),
            },
        ),
        129809 => Decoded::Static(
            mmsi,
            Static {
                name: n2k_text(d, 5, 20),
                ..Default::default()
            },
        ),
        129810 => Decoded::Static(
            mmsi,
            Static {
                ship_type: d.get(5).copied().filter(|v| *v != 0xff).unwrap_or(0),
                callsign: n2k_text(d, 13, 7),
                ..Default::default()
            },
        ),
        _ => Decoded::Other,
    }
}

/// Un messaggio NMEA 2000 completo: se è AIS lo legge e risponde true.
pub fn is_ais_pgn(pgn: u32) -> bool {
    N2K_PGNS.contains(&pgn)
}

pub fn feed_n2k(pgn: u32, d: &[u8]) -> bool {
    if !N2K_PGNS.contains(&pgn) {
        return false;
    }
    store(n2k_decode(pgn, d));
    true
}

/// Tipo di nave AIS in due parole (per la carta e l'elenco).
pub fn ship_kind(t: u8) -> &'static str {
    match t {
        30 => "pesca",
        31 | 32 | 52 => "rimorchio",
        33 => "dragaggio",
        35 => "militare",
        36 => "vela",
        37 => "diporto",
        40..=49 => "veloce",
        50 => "pilota",
        51 => "soccorso",
        55 => "polizia",
        60..=69 => "passeggeri",
        70..=79 => "carico",
        80..=89 => "cisterna",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(p: &str, fill: usize) -> Vec<u8> {
        unarmor(p, fill).unwrap()
    }

    #[test]
    fn type1_position() {
        // Esempio classico (gpsd AIVDM.txt): MMSI 477553000, 47,58283 N 122,34583 W, SOG 0, COG 51°
        let Decoded::Pos(r) = decode_bits(&bits("177KQJ5000G?tO`K>RA1wUbN0TKH", 0)) else {
            panic!()
        };
        assert_eq!(r.mmsi, 477553000);
        assert!((r.lat - 47.582833).abs() < 1e-5, "{r:?}");
        assert!((r.lon + 122.345832).abs() < 1e-5, "{r:?}");
        assert_eq!(r.sog, Some(0.0));
        assert_eq!(r.cog, Some(51.0));
        assert_eq!(r.heading, Some(181.0));
        assert_eq!(r.class, 'A');
    }

    #[test]
    fn type5_two_sentences() {
        assert!(feed_0183(
            "!AIVDM,2,1,1,A,55?MbV02;H;s<HtKR20EHE:0@T4@Dn2222222216L961O5Gf0NSQEp6ClRp8,0*1C"
        ));
        assert!(feed_0183("!AIVDM,2,2,1,A,88888888880,2*25"));
        let st = static_of(351759000).expect("statico");
        assert_eq!(st.name, "EVER DIADEM");
        assert_eq!(st.callsign, "3FOF8");
        assert_eq!(st.ship_type, 70);
    }

    #[test]
    fn type18_class_b() {
        let Decoded::Pos(r) = decode_bits(&bits("B6CdCm0t3`tba35f@V9faHi7kP06", 0)) else {
            panic!()
        };
        assert_eq!(r.mmsi, 423302100);
        assert_eq!(r.class, 'B');
        assert!((r.lat - 40.005283).abs() < 1e-4, "{r:?}");
        assert!((r.lon - 53.010997).abs() < 1e-4, "{r:?}");
    }

    #[test]
    fn rejects_bad_checksum_and_other_sentences() {
        assert!(!feed_0183(
            "!AIVDM,1,1,,A,177KQJ5000G?tO`K>RA1wUbN0TKH,0*00"
        ));
        assert!(!feed_0183(
            "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A"
        ));
    }

    #[test]
    fn n2k_position_and_name() {
        let mut d = vec![0u8; 27];
        d[0] = 1;
        d[1..5].copy_from_slice(&247_123_456u32.to_le_bytes());
        d[5..9].copy_from_slice(&((12.5f64 * 1e7) as i32).to_le_bytes());
        d[9..13].copy_from_slice(&((45.25f64 * 1e7) as i32).to_le_bytes());
        d[14..16].copy_from_slice(&((90f64.to_radians() * 1e4) as u16).to_le_bytes());
        d[16..18].copy_from_slice(&(257u16).to_le_bytes()); // 2,57 m/s = 5 nodi
        d[21..23].copy_from_slice(&0xffffu16.to_le_bytes());
        let Decoded::Pos(r) = n2k_decode(129039, &d) else {
            panic!()
        };
        assert_eq!(r.mmsi, 247_123_456);
        assert!((r.lat - 45.25).abs() < 1e-6 && (r.lon - 12.5).abs() < 1e-6);
        assert!((r.cog.unwrap() - 90.0).abs() < 0.01);
        assert!((r.sog.unwrap() - 4.996).abs() < 0.01, "{r:?}");
        assert_eq!(r.heading, None);
        assert_eq!(r.class, 'B');

        let mut s = vec![0u8; 25];
        s[1..5].copy_from_slice(&247_123_456u32.to_le_bytes());
        s[5..25].copy_from_slice(b"ALBACHIARA@@@@@@@@@@");
        let Decoded::Static(m, st) = n2k_decode(129809, &s) else {
            panic!()
        };
        assert_eq!((m, st.name.as_str()), (247_123_456, "ALBACHIARA"));
    }
}
