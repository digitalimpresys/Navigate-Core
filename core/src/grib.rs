//! Lettura dei file GRIB (edizione 1 e 2) per il meteo: vento a 10 m (U e V), raffiche e
//! pressione al livello del mare su griglie regolari latitudine/longitudine, come quelli di
//! Saildocs, XyGrib, Windy, PredictWind, NOAA GFS e ECMWF.
//!
//! Compressioni lette: GRIB1 semplice; GRIB2 semplice (5.0) e complessa con o senza differenze
//! spaziali (5.2, 5.3). JPEG2000, PNG e CCSDS no: il messaggio si salta e lo si dice.
//! Il risultato è una griglia nel formato della pagina Meteo (vedi meteo.rs), con il passo
//! di tempo del file (`dt`), al più 40 × 40 punti.

use serde_json::{Value, json};
use std::collections::BTreeMap;

const MS_TO_KN: f64 = 3600.0 / 1852.0;
/// Punti per lato al massimo nella griglia per la pagina (si prende un punto ogni tanti).
const MAX_SIDE: usize = 40;
/// Passi di tempo al massimo.
const MAX_STEPS: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Param {
    U10,
    V10,
    Gust,
    Prmsl,
}

/// Griglia regolare: punto (i, j) a lat = la1 + j*dj, lon = lo1 + i*di (dopo aver sistemato
/// l'ordine di scansione i valori stanno riga per riga, da sud a nord e da ovest a est).
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub ni: usize,
    pub nj: usize,
    pub la1: f64,
    pub lo1: f64,
    pub di: f64,
    pub dj: f64,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub param: Param,
    /// Ora di validità (secondi Unix).
    pub time: i64,
    pub grid: Grid,
    /// ni*nj valori (NaN = mancante), da sud a nord, ovest → est.
    pub values: Vec<f64>,
}

#[derive(Default, Debug)]
pub struct Read {
    pub fields: Vec<Field>,
    /// Messaggi saltati perché in un formato non letto (con il motivo).
    pub skipped: Vec<String>,
    pub center: Option<u32>,
}

// ---------------------------------------------------------------- bit e numeri

struct Bits<'a> {
    d: &'a [u8],
    pos: usize, // in bit
}

impl<'a> Bits<'a> {
    fn new(d: &'a [u8]) -> Self {
        Bits { d, pos: 0 }
    }
    fn read(&mut self, n: u32) -> Option<u64> {
        if n == 0 {
            return Some(0);
        }
        if n > 64 || self.pos + n as usize > self.d.len() * 8 {
            return None;
        }
        let mut v: u64 = 0;
        for _ in 0..n {
            let b = (self.d[self.pos / 8] >> (7 - (self.pos % 8))) & 1;
            v = (v << 1) | b as u64;
            self.pos += 1;
        }
        Some(v)
    }
    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
}

fn u(d: &[u8], at: usize, n: usize) -> Option<u64> {
    let s = d.get(at..at + n)?;
    Some(s.iter().fold(0u64, |a, b| (a << 8) | *b as u64))
}

/// Intero con il segno nel primo bit (come li scrive il GRIB).
fn s(d: &[u8], at: usize, n: usize) -> Option<i64> {
    let v = u(d, at, n)?;
    let sign = 1u64 << (n * 8 - 1);
    Some(if v & sign != 0 {
        -((v & !sign) as i64)
    } else {
        v as i64
    })
}

/// Numero in virgola mobile IBM (GRIB1).
fn ibm(d: &[u8], at: usize) -> Option<f64> {
    let b = d.get(at..at + 4)?;
    let sign = if b[0] & 0x80 != 0 { -1.0 } else { 1.0 };
    let exp = (b[0] & 0x7f) as i32 - 64;
    let mant = ((b[1] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32) as f64 / 16_777_216.0;
    Some(sign * mant * 16f64.powi(exp))
}

fn ieee(d: &[u8], at: usize) -> Option<f64> {
    let b = d.get(at..at + 4)?;
    Some(f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64)
}

/// Giorni dal 1970 per una data (calendario gregoriano).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn unix(y: i64, mo: i64, d: i64, h: i64, mi: i64, se: i64) -> i64 {
    days(y, mo, d) * 86400 + h * 3600 + mi * 60 + se
}

/// Secondi di un'unità di tempo (tabella 4 del GRIB1 / 4.4 del GRIB2; le stesse fino a 12).
fn unit_secs(unit: u64) -> Option<i64> {
    Some(match unit {
        0 => 60,
        1 => 3600,
        2 => 86400,
        10 => 3 * 3600,
        11 => 6 * 3600,
        12 => 12 * 3600,
        13 => 1,
        _ => return None,
    })
}

/// Lato della griglia: sistema la scansione, da sud a nord e da ovest a est.
#[allow(clippy::too_many_arguments)]
fn normalize(
    raw: Vec<f64>,
    ni: usize,
    nj: usize,
    la1: f64,
    lo1: f64,
    la2: f64,
    lo2: f64,
    di: f64,
    dj: f64,
    scan: u8,
) -> Option<(Grid, Vec<f64>)> {
    if ni < 2 || nj < 2 || raw.len() != ni * nj {
        return None;
    }
    let i_neg = scan & 0x80 != 0;
    let j_pos = scan & 0x40 != 0;
    let j_fast = scan & 0x20 != 0;
    if scan & 0x10 != 0 {
        return None; // righe a zig-zag: non usate per il meteo
    }
    // longitudine del primo punto a ovest, crescente e continua (anche a cavallo di 0 o 180)
    let west = if i_neg { lo2 } else { lo1 };
    let east = if i_neg { lo1 } else { lo2 };
    let mut w = (west + 540.0).rem_euclid(360.0) - 180.0;
    let mut span = (east - west).rem_euclid(360.0);
    if span == 0.0 {
        span = 360.0;
    }
    let di = if di > 0.0 { di } else { span / (ni - 1) as f64 };
    if w + span > 360.0 {
        w -= 360.0;
    }
    let south = la1.min(la2);
    let dj = if dj > 0.0 {
        dj
    } else {
        (la2 - la1).abs() / (nj - 1) as f64
    };
    let mut out = vec![f64::NAN; ni * nj];
    for (k, v) in raw.into_iter().enumerate() {
        let (i, j) = if j_fast {
            (k / nj, k % nj)
        } else {
            (k % ni, k / ni)
        };
        let ii = if i_neg { ni - 1 - i } else { i };
        let jj = if j_pos { j } else { nj - 1 - j };
        out[jj * ni + ii] = v;
    }
    Some((
        Grid {
            ni,
            nj,
            la1: south,
            lo1: w,
            di,
            dj,
        },
        out,
    ))
}

// ---------------------------------------------------------------- GRIB1

fn grib1(m: &[u8], out: &mut Read) -> Result<(), String> {
    let pds = m.get(8..).ok_or("GRIB1 corto")?;
    let pl = u(pds, 0, 3).ok_or("GRIB1 corto")? as usize;
    let flags = pds[7];
    let param = pds[8];
    let ltype = pds[9];
    let level = u(pds, 10, 2).unwrap_or(0);
    out.center.get_or_insert(pds[4] as u32);
    let p = match (param, ltype, level) {
        (33, 105, 10) => Param::U10,
        (34, 105, 10) => Param::V10,
        (180, _, _) => Param::Gust,
        (2, 102, _) => Param::Prmsl,
        _ => return Ok(()),
    };
    let century = pds[24] as i64;
    let year = (century - 1) * 100 + pds[12] as i64;
    let t_ref = unix(
        year,
        pds[13] as i64,
        pds[14] as i64,
        pds[15] as i64,
        pds[16] as i64,
        0,
    );
    let unit = unit_secs(pds[17] as u64).ok_or("unità di tempo GRIB1 non letta")?;
    let p1 = if pds[20] == 10 {
        u(pds, 18, 2).unwrap_or(0) as i64
    } else {
        pds[18] as i64
    };
    let time = t_ref + p1 * unit;
    let dscale = s(pds, 26, 2).unwrap_or(0) as i32;

    let mut at = 8 + pl;
    if flags & 0x80 == 0 {
        return Err("GRIB1 senza griglia descritta".into());
    }
    let gds = m.get(at..).ok_or("GRIB1 corto")?;
    let gl = u(gds, 0, 3).ok_or("GRIB1 corto")? as usize;
    if gds[5] != 0 {
        out.skipped.push(format!(
            "griglia GRIB1 tipo {} (serve latitudine/longitudine)",
            gds[5]
        ));
        return Ok(());
    }
    let ni = u(gds, 6, 2).unwrap_or(0) as usize;
    let nj = u(gds, 8, 2).unwrap_or(0) as usize;
    let la1 = s(gds, 10, 3).unwrap_or(0) as f64 / 1000.0;
    let lo1 = s(gds, 13, 3).unwrap_or(0) as f64 / 1000.0;
    let resflag = gds[16];
    let la2 = s(gds, 17, 3).unwrap_or(0) as f64 / 1000.0;
    let lo2 = s(gds, 20, 3).unwrap_or(0) as f64 / 1000.0;
    let (di, dj) = if resflag & 0x80 != 0 {
        (
            u(gds, 23, 2).unwrap_or(0) as f64 / 1000.0,
            u(gds, 25, 2).unwrap_or(0) as f64 / 1000.0,
        )
    } else {
        (0.0, 0.0)
    };
    let scan = gds[27];
    at += gl;

    let n = ni * nj;
    let mut bitmap: Option<Vec<bool>> = None;
    if flags & 0x40 != 0 {
        let bms = m.get(at..).ok_or("GRIB1 corto")?;
        let bl = u(bms, 0, 3).ok_or("GRIB1 corto")? as usize;
        if u(bms, 4, 2) != Some(0) {
            return Err("GRIB1 con maschera predefinita non letta".into());
        }
        let mut b = Bits::new(bms.get(6..bl).ok_or("GRIB1 corto")?);
        bitmap = Some((0..n).map(|_| b.read(1) == Some(1)).collect());
        at += bl;
    }
    let bds = m.get(at..).ok_or("GRIB1 corto")?;
    let bl = u(bds, 0, 3).ok_or("GRIB1 corto")? as usize;
    let bflag = bds[3];
    if bflag & 0xc0 != 0 {
        out.skipped.push("GRIB1 compresso in modo complesso".into());
        return Ok(());
    }
    let e = s(bds, 4, 2).ok_or("GRIB1 corto")? as i32;
    let r = ibm(bds, 6).ok_or("GRIB1 corto")?;
    let nbits = bds[10] as u32;
    let data = bds.get(11..bl.min(bds.len())).ok_or("GRIB1 corto")?;
    let count = bitmap
        .as_ref()
        .map_or(n, |b| b.iter().filter(|x| **x).count());
    let mut bits = Bits::new(data);
    let (fe, fd) = (2f64.powi(e), 10f64.powi(-dscale));
    let mut vals = Vec::with_capacity(count);
    for _ in 0..count {
        let x = if nbits == 0 {
            0
        } else {
            bits.read(nbits).ok_or("dati GRIB1 troncati")?
        };
        vals.push((r + x as f64 * fe) * fd);
    }
    let raw = expand(vals, bitmap, n);
    if let Some((grid, values)) = normalize(raw, ni, nj, la1, lo1, la2, lo2, di, dj, scan) {
        out.fields.push(Field {
            param: p,
            time,
            grid,
            values,
        });
    }
    Ok(())
}

fn expand(vals: Vec<f64>, bitmap: Option<Vec<bool>>, n: usize) -> Vec<f64> {
    match bitmap {
        None => vals,
        Some(b) => {
            let mut it = vals.into_iter();
            (0..n)
                .map(|k| {
                    if b[k] {
                        it.next().unwrap_or(f64::NAN)
                    } else {
                        f64::NAN
                    }
                })
                .collect()
        }
    }
}

// ---------------------------------------------------------------- GRIB2

/// Griglia GRIB2 letta: ni, nj, la1, lo1, la2, lo2, di, dj, scansione.
type G2Grid = (usize, usize, f64, f64, f64, f64, f64, f64, u8);

struct G2 {
    discipline: u8,
    t_ref: i64,
    grid: Option<G2Grid>,
    grid_err: Option<String>,
    param: Option<(Param, i64)>,
    /// Sezione 5: (punti, modello, dati del modello)
    repr: Option<(usize, u16, Vec<u8>)>,
    bitmap: Option<Vec<bool>>,
}

fn grib2(m: &[u8], out: &mut Read) -> Result<(), String> {
    let mut g = G2 {
        discipline: m[6],
        t_ref: 0,
        grid: None,
        grid_err: None,
        param: None,
        repr: None,
        bitmap: None,
    };
    let mut at = 16;
    while at + 4 <= m.len() {
        if &m[at..at + 4] == b"7777" {
            break;
        }
        let len = u(m, at, 4).ok_or("GRIB2 corto")? as usize;
        if len < 5 || at + len > m.len() {
            return Err("sezione GRIB2 non valida".into());
        }
        let sec = &m[at..at + len];
        match sec[4] {
            1 => {
                out.center.get_or_insert(u(sec, 5, 2).unwrap_or(0) as u32);
                g.t_ref = unix(
                    u(sec, 12, 2).unwrap_or(1970) as i64,
                    sec[14] as i64,
                    sec[15] as i64,
                    sec[16] as i64,
                    sec[17] as i64,
                    sec[18] as i64,
                );
            }
            3 => {
                let tpl = u(sec, 12, 2).unwrap_or(0xffff);
                if tpl != 0 {
                    g.grid = None;
                    g.grid_err = Some(format!(
                        "griglia GRIB2 modello 3.{tpl} (serve latitudine/longitudine)"
                    ));
                } else {
                    let ni = u(sec, 30, 4).unwrap_or(0) as usize;
                    let nj = u(sec, 34, 4).unwrap_or(0) as usize;
                    let basic = u(sec, 38, 4).unwrap_or(0);
                    let sub = u(sec, 42, 4).unwrap_or(0);
                    let k = if basic == 0 || basic == 0xffff_ffff || sub == 0xffff_ffff || sub == 0
                    {
                        1e-6
                    } else {
                        basic as f64 / sub as f64
                    };
                    let la1 = s(sec, 46, 4).unwrap_or(0) as f64 * k;
                    let lo1 = u(sec, 50, 4).unwrap_or(0) as f64 * k;
                    let la2 = s(sec, 55, 4).unwrap_or(0) as f64 * k;
                    let lo2 = u(sec, 59, 4).unwrap_or(0) as f64 * k;
                    let res = sec[54];
                    let (di, dj) = if res & 0x20 != 0 {
                        (
                            u(sec, 63, 4).unwrap_or(0) as f64 * k,
                            u(sec, 67, 4).unwrap_or(0) as f64 * k,
                        )
                    } else {
                        (0.0, 0.0)
                    };
                    g.grid = Some((ni, nj, la1, lo1, la2, lo2, di, dj, sec[71]));
                    g.grid_err = None;
                }
            }
            4 => {
                g.param = None;
                let tpl = u(sec, 7, 2).unwrap_or(0xffff);
                if tpl == 0 || tpl == 1 || tpl == 8 || tpl == 11 {
                    let (cat, num) = (sec[9], sec[10]);
                    let unit = unit_secs(sec[17] as u64);
                    let ft = s(sec, 18, 4).unwrap_or(0);
                    let surf = sec[22];
                    let sv = u(sec, 24, 4).unwrap_or(0) as f64 / 10f64.powi(sec[23] as i8 as i32);
                    let p = match (g.discipline, cat, num, surf) {
                        (0, 2, 2, 103) if (sv - 10.0).abs() < 0.5 => Some(Param::U10),
                        (0, 2, 3, 103) if (sv - 10.0).abs() < 0.5 => Some(Param::V10),
                        (0, 2, 22, _) => Some(Param::Gust),
                        (0, 3, 1, _) => Some(Param::Prmsl),
                        (0, 3, 0, 101) => Some(Param::Prmsl),
                        _ => None,
                    };
                    // per le medie e i massimi (4.8, 4.11) conta la fine del periodo
                    let end = if tpl == 8 || tpl == 11 {
                        let o = if tpl == 8 { 34 } else { 37 };
                        u(sec, o, 2).map(|y| {
                            unix(
                                y as i64,
                                sec[o + 2] as i64,
                                sec[o + 3] as i64,
                                sec[o + 4] as i64,
                                sec[o + 5] as i64,
                                sec[o + 6] as i64,
                            )
                        })
                    } else {
                        None
                    };
                    if let (Some(p), Some(unit)) = (p, unit) {
                        g.param = Some((p, end.unwrap_or(g.t_ref + ft * unit)));
                    }
                }
            }
            5 => {
                let n = u(sec, 5, 4).unwrap_or(0) as usize;
                let tpl = u(sec, 9, 2).unwrap_or(0xffff) as u16;
                g.repr = Some((n, tpl, sec[11..].to_vec()));
            }
            6 => {
                g.bitmap = match sec[5] {
                    0 => {
                        let mut b = Bits::new(&sec[6..]);
                        Some(
                            (0..(sec.len() - 6) * 8)
                                .map(|_| b.read(1) == Some(1))
                                .collect(),
                        )
                    }
                    254 => g.bitmap.take(), // la stessa del campo prima
                    _ => None,
                };
            }
            7 => {
                if let (Some((p, time)), Some(gr)) = (g.param, g.grid) {
                    let (n, tpl, r) = g.repr.as_ref().ok_or("GRIB2 senza sezione 5")?;
                    let (ni, nj, la1, lo1, la2, lo2, di, dj, scan) = gr;
                    let total = ni * nj;
                    let bm = g.bitmap.as_ref().map(|b| b[..total.min(b.len())].to_vec());
                    let vals = match tpl {
                        0 => simple2(r, &sec[5..], *n),
                        2 | 3 => complex2(r, &sec[5..], *n, *tpl == 3),
                        40 => Err("compresso JPEG2000".to_string()),
                        41 => Err("compresso PNG".to_string()),
                        42 => Err("compresso CCSDS".to_string()),
                        t => Err(format!("compressione 5.{t}")),
                    };
                    match vals {
                        Ok(vals) => {
                            let raw = expand(vals, bm.filter(|b| b.len() == total), total);
                            if raw.len() == total
                                && let Some((grid, values)) =
                                    normalize(raw, ni, nj, la1, lo1, la2, lo2, di, dj, scan)
                            {
                                out.fields.push(Field {
                                    param: p,
                                    time,
                                    grid,
                                    values,
                                });
                            }
                        }
                        Err(e) => out.skipped.push(e),
                    }
                } else if g.param.is_some()
                    && let Some(e) = &g.grid_err
                {
                    out.skipped.push(e.clone());
                }
            }
            _ => {}
        }
        at += len;
    }
    Ok(())
}

/// R, E, D, bit per valore dai dati della sezione 5 (a partire dall'ottetto 12).
fn rep(r: &[u8]) -> Option<(f64, i32, i32, u32)> {
    Some((
        ieee(r, 0)?,
        s(r, 4, 2)? as i32,
        s(r, 6, 2)? as i32,
        *r.get(8)? as u32,
    ))
}

fn simple2(r: &[u8], data: &[u8], n: usize) -> Result<Vec<f64>, String> {
    let (rv, e, d, nbits) = rep(r).ok_or("sezione 5 corta")?;
    let (fe, fd) = (2f64.powi(e), 10f64.powi(-d));
    let mut b = Bits::new(data);
    (0..n)
        .map(|_| {
            let x = if nbits == 0 {
                0
            } else {
                b.read(nbits).ok_or("dati GRIB2 troncati")?
            };
            Ok((rv + x as f64 * fe) * fd)
        })
        .collect()
}

/// Compressione complessa a gruppi (5.2) e con differenze spaziali (5.3).
fn complex2(r: &[u8], data: &[u8], n: usize, spatial: bool) -> Result<Vec<f64>, String> {
    let short = || "sezione 5 corta".to_string();
    let (rv, e, d, nbits) = rep(r).ok_or_else(short)?;
    let mvm = *r.get(11).ok_or_else(short)?;
    let ng = u(r, 20, 4).ok_or_else(short)? as usize;
    let gw_ref = *r.get(24).ok_or_else(short)? as u64;
    let gw_bits = *r.get(25).ok_or_else(short)? as u32;
    let gl_ref = u(r, 26, 4).ok_or_else(short)?;
    let gl_inc = *r.get(30).ok_or_else(short)? as u64;
    let gl_last = u(r, 31, 4).ok_or_else(short)?;
    let gl_bits = *r.get(35).ok_or_else(short)? as u32;
    let (order, extra) = if spatial {
        (
            *r.get(36).ok_or_else(short)? as usize,
            *r.get(37).ok_or_else(short)? as usize,
        )
    } else {
        (0, 0)
    };
    if ng == 0 || ng > n.max(1) || order > 2 {
        return Err("compressione complessa non valida".into());
    }
    let mut b = Bits::new(data);
    let mut ivals = [0i64; 2];
    let mut minsd = 0i64;
    if spatial {
        if extra == 0 || extra > 8 {
            return Err("compressione complessa non valida".into());
        }
        for iv in ivals.iter_mut().take(order) {
            let at = b.pos / 8;
            *iv = s(data, at, extra).ok_or("dati GRIB2 troncati")?;
            b.pos += extra * 8;
        }
        minsd = s(data, b.pos / 8, extra).ok_or("dati GRIB2 troncati")?;
        b.pos += extra * 8;
    }
    let trunc = || "dati GRIB2 troncati".to_string();
    let mut refs = Vec::with_capacity(ng);
    for _ in 0..ng {
        refs.push(b.read(nbits).ok_or_else(trunc)?);
    }
    b.align();
    let mut widths = Vec::with_capacity(ng);
    for _ in 0..ng {
        widths.push(b.read(gw_bits).ok_or_else(trunc)? + gw_ref);
    }
    b.align();
    let mut lens = Vec::with_capacity(ng);
    for k in 0..ng {
        let l = b.read(gl_bits).ok_or_else(trunc)?;
        lens.push(if k == ng - 1 {
            gl_last
        } else {
            gl_ref + l * gl_inc
        });
    }
    b.align();
    let total: u64 = lens.iter().sum();
    if total as usize != n {
        return Err("compressione complessa: lunghezze dei gruppi sbagliate".into());
    }
    // valori interi (None = mancante)
    let mut xs: Vec<Option<i64>> = Vec::with_capacity(n);
    for k in 0..ng {
        let (w, rf, l) = (widths[k] as u32, refs[k], lens[k]);
        if w > 63 {
            return Err("compressione complessa non valida".into());
        }
        if w == 0 {
            let miss = mvm >= 1 && nbits > 0 && rf == (1u64 << nbits) - 1;
            for _ in 0..l {
                xs.push(if miss { None } else { Some(rf as i64) });
            }
        } else {
            let all = (1u64 << w) - 1;
            for _ in 0..l {
                let x = b.read(w).ok_or_else(trunc)?;
                let miss = (mvm >= 1 && x == all) || (mvm == 2 && x == all - 1);
                xs.push(if miss {
                    None
                } else {
                    Some(rf as i64 + x as i64)
                });
            }
        }
    }
    if spatial && order > 0 {
        // si ricostruisce sui soli valori presenti
        let idx: Vec<usize> = (0..n).filter(|k| xs[*k].is_some()).collect();
        let mut y: Vec<i64> = idx.iter().map(|k| xs[*k].unwrap_or(0)).collect();
        for k in 0..y.len() {
            if k < order {
                y[k] = ivals[k];
            } else if order == 1 {
                y[k] = y[k] + minsd + y[k - 1];
            } else {
                y[k] = y[k] + minsd + 2 * y[k - 1] - y[k - 2];
            }
        }
        for (p, k) in idx.into_iter().enumerate() {
            xs[k] = Some(y[p]);
        }
    }
    let (fe, fd) = (2f64.powi(e), 10f64.powi(-d));
    Ok(xs
        .into_iter()
        .map(|x| x.map_or(f64::NAN, |x| (rv + x as f64 * fe) * fd))
        .collect())
}

// ---------------------------------------------------------------- file

/// Legge tutti i messaggi di un file (anche con byte estranei fra un messaggio e l'altro).
pub fn read(data: &[u8]) -> Read {
    let mut out = Read::default();
    let mut at = 0;
    while at + 16 <= data.len() {
        let Some(k) = data[at..].windows(4).position(|w| w == b"GRIB") else {
            break;
        };
        at += k;
        if at + 16 > data.len() {
            break;
        }
        let ed = data[at + 7];
        let len = match ed {
            1 => u(data, at + 4, 3).unwrap_or(0) as usize,
            2 => u(data, at + 8, 8).unwrap_or(0) as usize,
            _ => 0,
        };
        if len < 16 || at + len > data.len() {
            at += 4;
            continue;
        }
        let m = &data[at..at + len];
        let r = if ed == 1 {
            grib1(m, &mut out)
        } else {
            grib2(m, &mut out)
        };
        if let Err(e) = r {
            out.skipped.push(e);
        }
        at += len;
    }
    out
}

fn center_name(c: u32) -> Option<&'static str> {
    Some(match c {
        7 => "NOAA GFS",
        98 => "ECMWF",
        78 | 79 => "DWD ICON",
        84 | 85 => "Météo-France",
        54 => "Canada",
        34 => "JMA",
        74 => "UK Met Office",
        _ => return None,
    })
}

/// Il file come griglia per la pagina Meteo.
pub fn to_grid(data: &[u8]) -> Result<Value, String> {
    let r = read(data);
    let mut u10: BTreeMap<i64, &Field> = BTreeMap::new();
    let mut v10: BTreeMap<i64, &Field> = BTreeMap::new();
    let mut gust: BTreeMap<i64, &Field> = BTreeMap::new();
    let mut prmsl: BTreeMap<i64, &Field> = BTreeMap::new();
    let base = r
        .fields
        .iter()
        .find(|f| f.param == Param::U10)
        .map(|f| f.grid.clone());
    let Some(base) = base else {
        let why = r
            .skipped
            .first()
            .map(|s| format!(" (messaggi saltati: {s})"))
            .unwrap_or_default();
        return Err(format!(
            "nel file non c'è il vento a 10 m su una griglia regolare{why}"
        ));
    };
    for f in r.fields.iter().filter(|f| f.grid == base) {
        let m = match f.param {
            Param::U10 => &mut u10,
            Param::V10 => &mut v10,
            Param::Gust => &mut gust,
            Param::Prmsl => &mut prmsl,
        };
        m.entry(f.time).or_insert(f);
    }
    let times: Vec<i64> = u10
        .keys()
        .filter(|t| v10.contains_key(t))
        .copied()
        .collect();
    if times.is_empty() {
        return Err("nel file c'è il vento U ma non il V".into());
    }
    let t0 = times[0];
    let dt = times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 0)
        .min()
        .unwrap_or(3600)
        .max(600);
    let nt = (((times[times.len() - 1] - t0) / dt) as usize + 1).min(MAX_STEPS);
    let step_i = base.ni.div_ceil(MAX_SIDE).max(1);
    let step_j = base.nj.div_ceil(MAX_SIDE).max(1);
    let is: Vec<usize> = (0..base.ni).step_by(step_i).collect();
    let js: Vec<usize> = (0..base.nj).step_by(step_j).collect();
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let lats: Vec<f64> = js
        .iter()
        .map(|j| r3(base.la1 + *j as f64 * base.dj))
        .collect();
    let lons: Vec<f64> = is
        .iter()
        .map(|i| r3(base.lo1 + *i as f64 * base.di))
        .collect();
    let at_t = |m: &BTreeMap<i64, &Field>, k: usize, idx: usize, kf: f64| -> Value {
        match m.get(&(t0 + k as i64 * dt)) {
            Some(f) if f.values[idx].is_finite() => {
                json!((f.values[idx] * kf * 10.0).round() / 10.0)
            }
            _ => Value::Null,
        }
    };
    let has_gust = !gust.is_empty();
    let has_p = !prmsl.is_empty();
    let mut cells = Vec::with_capacity(is.len() * js.len());
    for j in &js {
        for i in &is {
            let idx = j * base.ni + i;
            let series = |m: &BTreeMap<i64, &Field>, kf: f64| -> Value {
                json!((0..nt).map(|k| at_t(m, k, idx, kf)).collect::<Vec<_>>())
            };
            cells.push(json!({
                "wu": series(&u10, MS_TO_KN),
                "wv": series(&v10, MS_TO_KN),
                "wg": if has_gust { series(&gust, MS_TO_KN) } else { Value::Null },
                "ps": if has_p { series(&prmsl, 0.01) } else { Value::Null },
                "cu": null, "cv": null, "wh": null, "wc": null, "cape": null, "pr": null,
            }));
        }
    }
    let mut params = vec!["vento"];
    if has_gust {
        params.push("raffiche");
    }
    if has_p {
        params.push("pressione");
    }
    Ok(json!({
        "lats": lats, "lons": lons, "t0": t0, "nt": nt, "dt": dt, "cells": cells,
        "src": "grib", "model": r.center.and_then(center_name), "params": params,
        "skipped": r.skipped.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata")
            .join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    /// I file di prova sono fatti con ecCodes (testdata/make_grib.py): U = lat + lon/100 + ora,
    /// V = -U, griglia 2°..5° N × 8°..12° E con passo 0,5°, ore 0, 3, 6.
    fn check(name: &str) {
        let r = read(&fixture(name));
        assert!(r.skipped.is_empty(), "{name}: {:?}", r.skipped);
        let u: Vec<&Field> = r.fields.iter().filter(|f| f.param == Param::U10).collect();
        assert_eq!(u.len(), 3, "{name}");
        let f = u[1];
        assert_eq!((f.grid.ni, f.grid.nj), (9, 7), "{name}");
        assert!(
            (f.grid.la1 - 2.0).abs() < 1e-6 && (f.grid.lo1 - 8.0).abs() < 1e-6,
            "{name}: {:?}",
            f.grid
        );
        for j in 0..7 {
            for i in 0..9 {
                let (lat, lon) = (2.0 + j as f64 * 0.5, 8.0 + i as f64 * 0.5);
                let want = lat + lon / 100.0 + 3.0;
                let got = f.values[j * 9 + i];
                assert!(
                    (got - want).abs() < 0.02,
                    "{name} ({lat},{lon}): {got} invece di {want}"
                );
            }
        }
        let g = to_grid(&fixture(name)).unwrap();
        assert_eq!(g["nt"], json!(3));
        assert_eq!(g["dt"], json!(3 * 3600));
        assert_eq!(g["lats"].as_array().unwrap().len(), 7);
        let c = &g["cells"][0];
        assert!(
            (c["wu"][0].as_f64().unwrap() - (2.08 * MS_TO_KN)).abs() < 0.1,
            "{name}: {c}"
        );
        assert!(
            (c["wv"][0].as_f64().unwrap() + (2.08 * MS_TO_KN)).abs() < 0.1,
            "{name}"
        );
    }

    #[test]
    fn grib1_simple() {
        check("vento-grib1.grb");
    }

    #[test]
    fn grib2_simple() {
        check("vento-grib2-semplice.grb2");
    }

    #[test]
    fn grib2_complex() {
        check("vento-grib2-complesso.grb2");
    }

    #[test]
    fn grib2_bitmap_and_scan() {
        // scansione da nord a sud e un punto mancante
        let r = read(&fixture("vento-grib2-maschera.grb2"));
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let f = r.fields.iter().find(|f| f.param == Param::U10).unwrap();
        assert!(f.values[0].is_nan());
        assert!((f.values[1] - (2.0 + 8.5 / 100.0)).abs() < 0.02);
    }

    #[test]
    fn not_grib() {
        assert!(to_grid(b"ciao ciao ciao ciao ciao").is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(unix(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(unix(2026, 12, 5, 12, 0, 0), 1_796_472_000);
    }
}
