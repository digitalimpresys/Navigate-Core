//! Decodifica NMEA 2000 (solo lettura).
//!
//! Riceve i frame CAN (identificatore a 29 bit + fino a 8 byte), ricompone i messaggi
//! "fast packet" e trasforma i PGN conosciuti in aggiornamenti del bus, nelle stesse unità
//! SI del parser NMEA 0183. Il core non trasmette nulla sulla rete: niente address claim,
//! niente comandi (in particolare nessun comando al pilota automatico).

use crate::nmea0183::{Updates, norm, signed};
use serde_json::json;
use std::collections::HashMap;

/// PGN che viaggiano in più frame ("fast packet") fra quelli che ci interessano.
const FAST: &[u32] = &[
    126996, 127489, 129029, 129038, 129039, 129794, 129809, 129810,
];
/// Un fast packet incompleto si butta dopo questo tempo.
const FAST_TIMEOUT_MS: u64 = 750;

/// PGN e indirizzo del mittente da un identificatore CAN a 29 bit.
pub fn split_id(id: u32) -> (u32, u8) {
    let src = (id & 0xff) as u8;
    let pf = (id >> 16) & 0xff;
    let ps = (id >> 8) & 0xff;
    let dp = (id >> 24) & 0x03;
    // PDU1 (pf < 240): il byte basso è il destinatario, non fa parte del PGN.
    let pgn = if pf < 240 {
        (dp << 16) | (pf << 8)
    } else {
        (dp << 16) | (pf << 8) | ps
    };
    (pgn, src)
}

struct Partial {
    seq: u8,
    next: u8,
    len: usize,
    data: Vec<u8>,
    started_ms: u64,
}

/// Ricompone i fast packet, uno per coppia (PGN, mittente).
#[derive(Default)]
pub struct Assembler {
    partial: HashMap<(u32, u8), Partial>,
}

impl Assembler {
    /// Dato un frame, restituisce il messaggio completo quando c'è (subito per i PGN a frame
    /// singolo).
    pub fn push(&mut self, id: u32, data: &[u8], now_ms: u64) -> Option<(u32, u8, Vec<u8>)> {
        let (pgn, src) = split_id(id);
        if !FAST.contains(&pgn) {
            return Some((pgn, src, data.to_vec()));
        }
        let first = *data.first()?;
        let (seq, frame) = (first >> 5, first & 0x1f);
        let key = (pgn, src);
        if frame == 0 {
            let len = *data.get(1)? as usize;
            let mut buf = Vec::with_capacity(len);
            buf.extend_from_slice(data.get(2..)?);
            self.partial.insert(
                key,
                Partial {
                    seq,
                    next: 1,
                    len,
                    data: buf,
                    started_ms: now_ms,
                },
            );
        } else {
            let p = self.partial.get_mut(&key)?;
            if p.seq != seq
                || p.next != frame
                || now_ms.saturating_sub(p.started_ms) > FAST_TIMEOUT_MS
            {
                self.partial.remove(&key);
                return None;
            }
            p.next += 1;
            p.data.extend_from_slice(&data[1..]);
        }
        let p = self.partial.get(&key)?;
        if p.data.len() >= p.len {
            let mut p = self.partial.remove(&key)?;
            p.data.truncate(p.len);
            return Some((pgn, src, p.data));
        }
        None
    }
}

// Campi little endian; i valori "non disponibile" (tutti i bit a 1, o 0x7fff per i segnati)
// diventano None.
fn u16_at(d: &[u8], i: usize) -> Option<f64> {
    let v = u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]);
    (v < 0xfffd).then_some(v as f64)
}
fn i16_at(d: &[u8], i: usize) -> Option<f64> {
    let v = i16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]);
    (v < 0x7ffd).then_some(v as f64)
}
fn u24_at(d: &[u8], i: usize) -> Option<f64> {
    let v = u32::from_le_bytes([*d.get(i)?, *d.get(i + 1)?, *d.get(i + 2)?, 0]);
    (v < 0xff_fffd).then_some(v as f64)
}
fn u32_at(d: &[u8], i: usize) -> Option<f64> {
    let v = u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?);
    (v < 0xffff_fffd).then_some(v as f64)
}
fn i32_at(d: &[u8], i: usize) -> Option<f64> {
    let v = i32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?);
    (v < 0x7fff_fffd).then_some(v as f64)
}
fn i64_at(d: &[u8], i: usize) -> Option<f64> {
    let v = i64::from_le_bytes(d.get(i..i + 8)?.try_into().ok()?);
    (v < 0x7fff_ffff_ffff_fffd).then_some(v as f64)
}

const K0: f64 = 273.15;

fn position(out: &mut Updates, lat: Option<f64>, lon: Option<f64>) {
    if let (Some(lat), Some(lon)) = (lat, lon)
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
    {
        out.push(("nav.position", json!({ "lat": lat, "lon": lon })));
    }
}

fn temperature(out: &mut Updates, source: u8, kelvin: Option<f64>) {
    let Some(c) = kelvin.map(|k| k - K0).filter(|c| (-50.0..80.0).contains(c)) else {
        return;
    };
    match source {
        0 => out.push(("env.waterTemp", json!(c))),
        1 => out.push(("env.airTemp", json!(c))),
        3 => out.push(("env.engineRoomTemp", json!(c))),
        _ => {}
    }
}

/// Dalle informazioni di prodotto (PGN 126996): vero se il dispositivo si dichiara un
/// simulatore (il modello contiene "SIMULATORE"), così gli schermi possono avvisare.
pub fn is_simulator(pgn: u32, d: &[u8]) -> bool {
    pgn == 126996
        && d.get(4..36).is_some_and(|m| {
            String::from_utf8_lossy(m)
                .to_uppercase()
                .contains("SIMULATORE")
        })
}

/// Decodifica un messaggio completo. `None` se il PGN non è (ancora) gestito.
pub fn decode(pgn: u32, d: &[u8]) -> Option<Updates> {
    let mut out: Updates = Vec::new();
    match pgn {
        // Prua
        127250 => {
            let hdg = u16_at(d, 1).map(|v| norm(v * 1e-4));
            let variation = i16_at(d, 5).map(|v| v * 1e-4);
            match (d.get(7)? & 0x03, hdg) {
                (0, Some(h)) => out.push(("nav.heading", json!(h))),
                (1, Some(h)) => out.push(("nav.headingMagnetic", json!(h))),
                _ => {}
            }
            if let Some(v) = variation {
                out.push(("nav.magneticVariation", json!(v)));
            }
        }
        // Velocità di accostata
        127251 => {
            if let Some(v) = i32_at(d, 1) {
                out.push(("nav.rateOfTurn", json!(v * 3.125e-8)));
            }
        }
        // Assetto: beccheggio e sbandamento
        127257 => {
            if let Some(v) = i16_at(d, 3) {
                out.push(("nav.pitch", json!(v * 1e-4)));
            }
            if let Some(v) = i16_at(d, 5) {
                out.push(("nav.roll", json!(v * 1e-4)));
            }
        }
        // Pilota Raymarine (SeaTalk ng, anche dal convertitore SeaTalk 1): PGN proprietari
        // del costruttore 1851, settore marino 4. Solo lettura: modo, rotta impostata, prua.
        65379 | 65360 | 65359 => {
            let id = u16::from_le_bytes([*d.first()?, *d.get(1)?]);
            if id & 0x7ff != 1851 || id >> 13 != 4 {
                return Some(out);
            }
            match pgn {
                65379 => {
                    let mode = match u16::from_le_bytes([*d.get(2)?, *d.get(3)?]) {
                        0 => "standby",
                        64 => "auto",
                        256 => "vane",
                        384 | 385 => "track",
                        _ => return Some(out),
                    };
                    out.push(("autopilot.mode", json!(mode)));
                }
                _ => {
                    // Prima la magnetica (quella della bussola del pilota), poi la vera.
                    let v = u16_at(d, 5)
                        .or_else(|| u16_at(d, 3))
                        .map(|v| norm(v * 1e-4));
                    let path = if pgn == 65360 {
                        "autopilot.course"
                    } else {
                        "autopilot.heading"
                    };
                    if let Some(v) = v {
                        out.push((path, json!(v)));
                    }
                }
            }
        }
        // Angolo di barra
        127245 => {
            if let Some(v) = i16_at(d, 4) {
                out.push(("nav.rudder", json!(v * 1e-4)));
            }
        }
        // Motore, dati rapidi: giri (solo il primo motore, istanza 0)
        127488 => {
            if *d.first()? == 0
                && let Some(v) = u16_at(d, 1)
            {
                out.push(("engine.rpm", json!(v * 0.25)));
            }
        }
        // Motore, parametri (fast packet): temperature, pressione olio, ore, avvisi del motore.
        // Solo il primo motore (istanza 0). Temperature in °C come il resto del core.
        127489 => {
            if *d.first()? != 0 {
                return Some(out);
            }
            if let Some(v) = u16_at(d, 1) {
                out.push(("engine.oilPressure", json!(v * 100.0)));
            }
            if let Some(k) = u16_at(d, 3) {
                out.push(("engine.oilTemp", json!(k * 0.1 - K0)));
            }
            if let Some(k) = u16_at(d, 5) {
                out.push(("engine.coolantTemp", json!(k * 0.01 - K0)));
            }
            if let Some(v) = i16_at(d, 7) {
                out.push(("engine.alternatorVoltage", json!(v * 0.01)));
            }
            if let Some(v) = i16_at(d, 9) {
                out.push(("engine.fuelRate", json!(v * 0.1)));
            }
            if let Some(v) = u32_at(d, 11) {
                out.push(("engine.hours", json!(v / 3600.0)));
            }
            // Avvisi del motore (stato 1): 0 controllo motore, 1 temperatura alta, 2 olio basso.
            if let Some(&lo) = d.get(18)
                && d.get(19).is_some_and(|&hi| !(lo == 0xff && hi == 0xff))
            {
                out.push(("engine.overTemp", json!(lo & 0x02 != 0)));
                out.push(("engine.lowOilPressure", json!(lo & 0x04 != 0)));
                out.push(("engine.checkEngine", json!(lo & 0x01 != 0)));
            }
        }
        // Livello dei serbatoi: solo il carburante (tipo 0), primo serbatoio, in % (0-100)
        127505 => {
            let b = *d.first()?;
            if b & 0x0f == 0
                && b >> 4 == 0
                && let Some(v) = i16_at(d, 1)
            {
                out.push(("tanks.fuel.level", json!(v * 0.004)));
            }
        }
        // Batteria (istanza 0 = servizi)
        127508 => {
            if *d.first()? == 0 {
                if let Some(v) = i16_at(d, 1) {
                    out.push(("elec.battery.house.voltage", json!(v * 0.01)));
                }
                if let Some(v) = i16_at(d, 3) {
                    out.push(("elec.battery.house.current", json!(v * 0.1)));
                }
            }
        }
        // Velocità sull'acqua
        128259 => {
            if let Some(v) = u16_at(d, 1) {
                out.push(("nav.stw", json!(v * 0.01)));
            }
        }
        // Profondità sotto il trasduttore e offset
        128267 => {
            if let Some(v) = u32_at(d, 1) {
                out.push(("nav.depthBelowTransducer", json!(v * 0.01)));
            }
            if let Some(v) = i16_at(d, 5) {
                out.push(("nav.depthTransducerOffset", json!(v * 0.001)));
            }
        }
        // Posizione rapida
        129025 => position(
            &mut out,
            i32_at(d, 0).map(|v| v * 1e-7),
            i32_at(d, 4).map(|v| v * 1e-7),
        ),
        // COG e SOG rapidi (il COG solo se riferito al nord vero)
        129026 => {
            if d.get(1)? & 0x03 == 0
                && let Some(v) = u16_at(d, 2)
            {
                out.push(("nav.cog", json!(norm(v * 1e-4))));
            }
            if let Some(v) = u16_at(d, 4) {
                out.push(("nav.sog", json!(v * 0.01)));
            }
        }
        // Posizione GNSS completa (fast packet)
        129029 => position(
            &mut out,
            i64_at(d, 7).map(|v| v * 1e-16),
            i64_at(d, 15).map(|v| v * 1e-16),
        ),
        // Vento
        130306 => {
            let speed = u16_at(d, 1).map(|v| v * 0.01);
            let angle = u16_at(d, 3).map(|v| v * 1e-4);
            match d.get(5)? & 0x07 {
                // riferito al nord (vero o magnetico): direzione del vento reale
                0 | 1 => {
                    if let Some(a) = angle {
                        out.push(("wind.twd", json!(norm(a))));
                    }
                    if let Some(s) = speed {
                        out.push(("wind.tws", json!(s)));
                    }
                }
                // apparente
                2 => {
                    if let Some(a) = angle {
                        out.push(("wind.awa", json!(signed(a))));
                    }
                    if let Some(s) = speed {
                        out.push(("wind.aws", json!(s)));
                    }
                }
                // reale riferito alla barca
                3 | 4 => {
                    if let Some(a) = angle {
                        out.push(("wind.twa", json!(signed(a))));
                    }
                    if let Some(s) = speed {
                        out.push(("wind.tws", json!(s)));
                    }
                }
                _ => {}
            }
        }
        // Parametri ambientali (vecchio messaggio): acqua, aria, pressione
        130310 => {
            temperature(&mut out, 0, u16_at(d, 1).map(|v| v * 0.01));
            temperature(&mut out, 1, u16_at(d, 3).map(|v| v * 0.01));
            if let Some(v) = u16_at(d, 5) {
                out.push(("env.pressure", json!(v * 100.0)));
            }
        }
        // Temperatura
        130312 => temperature(&mut out, *d.get(2)?, u16_at(d, 3).map(|v| v * 0.01)),
        // Temperatura, risoluzione estesa
        130316 => temperature(&mut out, *d.get(2)?, u24_at(d, 3).map(|v| v * 0.001)),
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(pgn: u32, src: u8) -> u32 {
        (6 << 26) | (pgn << 8) | src as u32
    }
    fn get(u: &Updates, path: &str) -> f64 {
        u.iter()
            .find(|(p, _)| *p == path)
            .unwrap_or_else(|| panic!("manca {path}"))
            .1
            .as_f64()
            .unwrap()
    }

    #[test]
    fn identificatore() {
        assert_eq!(split_id(0x09FD0223), (130306, 0x23));
        assert_eq!(split_id(0x0DF50B23), (128267, 0x23));
        // PDU1: il destinatario non entra nel PGN (richiesta ISO 59904 a tutti)
        assert_eq!(split_id(0x18EAFF01), (59904, 1));
    }

    #[test]
    fn vento_apparente() {
        // 6,50 m/s da 30° a sinistra (330° = 5,7596 rad)
        let u = decode(130306, &[1, 0x8a, 0x02, 0xfc, 0xe0, 0x02, 0xff, 0xff]).unwrap();
        assert!((get(&u, "wind.aws") - 6.5).abs() < 1e-9);
        assert!((get(&u, "wind.awa") + 30f64.to_radians()).abs() < 1e-3);
    }

    #[test]
    fn profondita_velocita_prua() {
        // 12,34 m con offset 0,4 m
        let u = decode(128267, &[1, 0xd2, 0x04, 0, 0, 0x90, 0x01, 0xff]).unwrap();
        assert!((get(&u, "nav.depthBelowTransducer") - 12.34).abs() < 1e-9);
        assert!((get(&u, "nav.depthTransducerOffset") - 0.4).abs() < 1e-9);
        // 2,57 m/s sull'acqua, velocità sul fondo non disponibile
        let u = decode(128259, &[1, 0x01, 0x01, 0xff, 0xff, 0, 0xff, 0xff]).unwrap();
        assert!((get(&u, "nav.stw") - 2.57).abs() < 1e-9);
        // prua magnetica 90° (1,5708 rad), deviazione e declinazione non disponibili
        let u = decode(127250, &[1, 0x5c, 0x3d, 0xff, 0x7f, 0xff, 0x7f, 0xfd]).unwrap();
        assert!((get(&u, "nav.headingMagnetic") - 90f64.to_radians()).abs() < 1e-4);
        assert_eq!(u.len(), 1);
    }

    #[test]
    fn non_disponibile_e_sconosciuto() {
        let u = decode(128267, &[1, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f, 0xff]).unwrap();
        assert!(u.is_empty());
        assert!(decode(60928, &[0; 8]).is_none());
        // messaggio troppo corto: nessun valore, nessun panico
        assert!(decode(130306, &[1, 2]).is_none() || decode(130306, &[1, 2]).unwrap().is_empty());
    }

    #[test]
    fn posizione_e_temperatura() {
        // 10,5° N, 10,25° E (posizione inventata)
        let mut d = Vec::new();
        d.extend_from_slice(&105_000_000i32.to_le_bytes());
        d.extend_from_slice(&102_500_000i32.to_le_bytes());
        let u = decode(129025, &d).unwrap();
        assert_eq!(u[0].1["lat"].as_f64().unwrap(), 10.5);
        assert_eq!(u[0].1["lon"].as_f64().unwrap(), 10.25);
        // acqua a 18,00 °C = 291,150 K
        let k = 291_150u32.to_le_bytes();
        let u = decode(130316, &[1, 0, 0, k[0], k[1], k[2], 0xff, 0xff]).unwrap();
        assert!((get(&u, "env.waterTemp") - 18.0).abs() < 1e-6);
    }

    #[test]
    fn motore() {
        // 1800 giri/min = 7200 × 0,25
        let u = decode(127488, &[0, 0x20, 0x1c, 0xff, 0xff, 0x7f, 0xff, 0xff]).unwrap();
        assert!((get(&u, "engine.rpm") - 1800.0).abs() < 1e-9);
        // acqua di raffreddamento 92 °C = 365,15 K → 36515 × 0,01; temperatura alta segnalata
        let mut d = vec![0xffu8; 26];
        d[0] = 0;
        d[5..7].copy_from_slice(&36515u16.to_le_bytes());
        d[11..15].copy_from_slice(&(1234u32 * 3600).to_le_bytes());
        d[18] = 0x02;
        d[19] = 0x00;
        let u = decode(127489, &d).unwrap();
        assert!((get(&u, "engine.coolantTemp") - 92.0).abs() < 1e-6);
        assert!((get(&u, "engine.hours") - 1234.0).abs() < 1e-9);
        assert!(u.contains(&("engine.overTemp", json!(true))));
        assert!(u.iter().all(|(p, _)| *p != "engine.oilPressure"));
        // carburante al 75 % (18750 × 0,004)
        let u = decode(127505, &[0x00, 0x3e, 0x49, 0, 0, 0, 0, 0xff]).unwrap();
        assert!((get(&u, "tanks.fuel.level") - 75.0).abs() < 1e-9);
        // secondo motore: ignorato
        d[0] = 1;
        assert!(decode(127489, &d).unwrap().is_empty());
    }

    #[test]
    fn simulatore_dichiarato() {
        let mut d = vec![0u8; 134];
        d[4..18].copy_from_slice(b"SIMULATORE N2K");
        assert!(is_simulator(126996, &d));
        d[4..18].copy_from_slice(b"ST60 Wind     ");
        assert!(!is_simulator(126996, &d));
        assert!(!is_simulator(126996, &[0; 8]));
    }

    #[test]
    fn raymarine_pilot() {
        // 1851 | 4 << 13 = 0x873b
        let u = decode(65379, &[0x3b, 0x87, 64, 0, 0, 0, 0xff, 0xff]).unwrap();
        assert_eq!(u[0], ("autopilot.mode", json!("auto")));
        let u = decode(65379, &[0x3b, 0x87, 0, 0, 0, 0, 0xff, 0xff]).unwrap();
        assert_eq!(u[0], ("autopilot.mode", json!("standby")));
        // rotta impostata: magnetica 1.5708 rad (0x3d5c ≈ 1.5708 → 15708)
        let u = decode(65360, &[0x3b, 0x87, 1, 0xff, 0xff, 0x5c, 0x3d, 0xff]).unwrap();
        assert_eq!(u[0].0, "autopilot.course");
        assert!(
            (u[0].1.as_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-3,
            "rotta"
        );
        // solo la vera
        let u = decode(65359, &[0x3b, 0x87, 1, 0x5c, 0x3d, 0xff, 0xff, 0xff]).unwrap();
        assert_eq!(u[0].0, "autopilot.heading");
        // altro costruttore: niente
        assert!(
            decode(65379, &[0x01, 0x80, 64, 0, 0, 0, 0xff, 0xff])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn fast_packet() {
        // 129029 lungo 43 byte: latitudine e longitudine ai byte 7 e 15
        let mut msg = [0u8; 43];
        msg[7..15].copy_from_slice(&((10.5 * 1e16) as i64).to_le_bytes());
        msg[15..23].copy_from_slice(&((10.25 * 1e16) as i64).to_le_bytes());
        let mut a = Assembler::default();
        let can = id(129029, 7);
        let mut done = None;
        let mut first = vec![0x40, 43];
        first.extend_from_slice(&msg[..6]);
        assert!(a.push(can, &first, 0).is_none());
        for (n, chunk) in msg[6..].chunks(7).enumerate() {
            let mut f = vec![0x40 | (n as u8 + 1)];
            f.extend_from_slice(chunk);
            done = a.push(can, &f, 10);
        }
        let (pgn, src, data) = done.expect("messaggio completo");
        assert_eq!((pgn, src, data.len()), (129029, 7, 43));
        let u = decode(pgn, &data).unwrap();
        assert!((u[0].1["lat"].as_f64().unwrap() - 10.5).abs() < 1e-9);
        // un frame fuori sequenza butta via il messaggio
        assert!(a.push(can, &first, 0).is_none());
        assert!(a.push(can, &[0x42, 0, 0, 0, 0, 0, 0, 0], 1).is_none());
        assert!(a.push(can, &[0x41, 0, 0, 0, 0, 0, 0, 0], 2).is_none());
    }
}
