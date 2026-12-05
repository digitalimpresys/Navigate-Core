//! Polare della barca: velocità attesa per angolo e velocità del vento reale. Una sola per tutti gli
//! schermi, salvata nel Setup (sezione `polar`), usata dal core per velocità obiettivo, VMG e
//! percentuale sulla polare (`perf.*`), e dalle pagine per pianificazione, laylines e isocrone.
//!
//! Formato del file (.pol/.csv/.txt, quello di quasi tutti i programmi): prima riga `TWA\TWS` e le
//! velocità del vento in nodi, poi una riga per angolo con le velocità della barca in nodi.
//! Separatori `;`, tab, virgole o spazi. Senza file si genera una polare tipica da crociera scalata
//! sulla velocità di carena (lunghezza al galleggiamento): una stima, detta tale.

use axum::Router;
use axum::response::Json;
use axum::routing;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const KN: f64 = 1852.0 / 3600.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Polar {
    /// Velocità del vento reale (nodi), crescenti.
    pub tws: Vec<f64>,
    /// Angoli al vento reale (gradi, 0..=180), crescenti.
    pub twa: Vec<f64>,
    /// v[i][j]: velocità della barca (nodi) all'angolo twa[i] col vento tws[j].
    pub v: Vec<Vec<f64>>,
}

/// Rapporto velocità/velocità di carena per una barca da crociera (stesse tabelle della pagina Pianifica).
const RT_TWS: [f64; 8] = [6.0, 8.0, 10.0, 12.0, 14.0, 16.0, 20.0, 25.0];
const RT_TWA: [f64; 11] = [
    40.0, 52.0, 60.0, 75.0, 90.0, 110.0, 120.0, 135.0, 150.0, 165.0, 180.0,
];
const RT: [[f64; 8]; 11] = [
    [0.45, 0.55, 0.63, 0.68, 0.71, 0.72, 0.72, 0.70],
    [0.55, 0.66, 0.75, 0.80, 0.83, 0.84, 0.84, 0.82],
    [0.58, 0.70, 0.79, 0.85, 0.88, 0.89, 0.90, 0.89],
    [0.62, 0.73, 0.83, 0.89, 0.93, 0.95, 0.97, 0.97],
    [0.63, 0.75, 0.85, 0.91, 0.95, 0.98, 1.00, 1.01],
    [0.62, 0.75, 0.85, 0.92, 0.97, 1.00, 1.04, 1.07],
    [0.60, 0.73, 0.84, 0.91, 0.96, 1.00, 1.05, 1.09],
    [0.54, 0.67, 0.79, 0.88, 0.94, 0.98, 1.04, 1.10],
    [0.46, 0.59, 0.71, 0.81, 0.89, 0.95, 1.01, 1.07],
    [0.40, 0.52, 0.63, 0.74, 0.83, 0.90, 0.97, 1.03],
    [0.37, 0.49, 0.60, 0.71, 0.80, 0.87, 0.95, 1.01],
];

fn kind_factor(kind: &str) -> f64 {
    match kind {
        "light" => 1.08,
        "heavy" => 0.9,
        _ => 1.0,
    }
}

fn num(s: &str) -> Option<f64> {
    s.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
}

impl Polar {
    /// Polare tipica da crociera per una lunghezza al galleggiamento (m) e un tipo di barca.
    pub fn generate(lwl: f64, kind: &str) -> Polar {
        let vh = 2.43 * lwl.max(1.0).sqrt() * kind_factor(kind);
        Polar {
            tws: RT_TWS.to_vec(),
            twa: RT_TWA.to_vec(),
            v: RT
                .iter()
                .map(|r| r.iter().map(|x| (x * vh * 10.0).round() / 10.0).collect())
                .collect(),
        }
    }

    pub fn parse(text: &str) -> Result<Polar, String> {
        let rows: Vec<Vec<String>> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
            .map(|l| {
                let parts: Vec<&str> = if l.contains(';') || l.contains('\t') {
                    l.split([';', '\t']).collect()
                } else {
                    // "6,5 7,2" con la virgola decimale non c'è: qui la virgola separa
                    l.split([' ', ',']).collect()
                };
                parts
                    .into_iter()
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .collect();
        if rows.len() < 3 {
            return Err(
                "servono la riga delle velocità del vento e almeno due righe di angoli".into(),
            );
        }
        let tws: Vec<f64> = rows[0].iter().skip(1).filter_map(|x| num(x)).collect();
        if tws.len() < 2 || tws.len() != rows[0].len() - 1 {
            return Err("la prima riga deve avere TWA\\TWS e le velocità del vento".into());
        }
        let mut twa = Vec::new();
        let mut v = Vec::new();
        for r in &rows[1..] {
            let Some(a) = num(&r[0]) else { continue };
            let sp: Vec<f64> = r
                .iter()
                .skip(1)
                .take(tws.len())
                .filter_map(|x| num(x))
                .collect();
            if sp.len() != tws.len() {
                return Err(format!("riga {}: numero di valori sbagliato", r[0]));
            }
            if a <= 0.0 || sp.iter().all(|x| *x == 0.0) {
                continue;
            }
            if a > 180.0 || sp.iter().any(|x| *x < 0.0 || *x > 60.0) {
                return Err(format!("riga {}: valori fuori misura", r[0]));
            }
            twa.push(a);
            v.push(sp);
        }
        if twa.len() < 2 {
            return Err("servono almeno due righe di angoli".into());
        }
        if twa.windows(2).any(|w| w[1] <= w[0]) {
            return Err("gli angoli devono crescere".into());
        }
        if tws.windows(2).any(|w| w[1] <= w[0]) {
            return Err("le velocità del vento devono crescere".into());
        }
        Ok(Polar { tws, twa, v })
    }

    pub fn format(&self) -> String {
        let mut s = String::from("TWA\\TWS");
        for w in &self.tws {
            s.push_str(&format!(";{}", fmt_n(*w)));
        }
        for (a, row) in self.twa.iter().zip(&self.v) {
            s.push_str(&format!("\n{}", fmt_n(*a)));
            for x in row {
                s.push_str(&format!(";{x:.1}"));
            }
        }
        s
    }

    /// Velocità della barca (nodi) a un angolo (gradi, segno ignorato) e vento (nodi).
    /// Interpolazione bilineare; sotto il primo angolo si spegne in 15°, sotto il vento più
    /// leggero scende in proporzione, oltre l'ultimo resta all'ultimo valore.
    pub fn speed(&self, twa: f64, tws: f64) -> f64 {
        let twa = twa.abs().min(180.0);
        let a0 = self.twa[0];
        if twa < a0 - 15.0 || tws <= 0.0 {
            return 0.0;
        }
        let low_a = if twa < a0 {
            (twa - (a0 - 15.0)) / 15.0
        } else {
            1.0
        };
        let low_w = if tws < self.tws[0] {
            tws / self.tws[0]
        } else {
            1.0
        };
        let (i, fa) = seek(&self.twa, twa);
        let (j, fw) = seek(&self.tws, tws);
        let at = |a: usize, b: usize| self.v[a][b];
        let v = (at(i, j) * (1.0 - fw) + at(i, j + 1) * fw) * (1.0 - fa)
            + (at(i + 1, j) * (1.0 - fw) + at(i + 1, j + 1) * fw) * fa;
        v * low_a * low_w
    }

    /// Angoli migliori per la VMG (gradi): (bolina, poppa) con le loro velocità (nodi).
    pub fn best(&self, tws: f64) -> Best {
        let mut b = Best {
            up: 45.0,
            up_speed: 0.0,
            down: 160.0,
            down_speed: 0.0,
        };
        let (mut bu, mut bd) = (-1.0, -1.0);
        for a in 25..=90 {
            let s = self.speed(a as f64, tws);
            let m = s * (a as f64).to_radians().cos();
            if m > bu {
                bu = m;
                b.up = a as f64;
                b.up_speed = s;
            }
        }
        for a in 100..=180 {
            let s = self.speed(a as f64, tws);
            let m = -s * (a as f64).to_radians().cos();
            if m > bd {
                bd = m;
                b.down = a as f64;
                b.down_speed = s;
            }
        }
        b
    }

    pub fn to_json(&self) -> Value {
        json!({ "tws": self.tws, "twa": self.twa, "v": self.v })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Best {
    pub up: f64,
    pub up_speed: f64,
    pub down: f64,
    pub down_speed: f64,
}

fn fmt_n(x: f64) -> String {
    if x.fract() == 0.0 {
        format!("{x:.0}")
    } else {
        format!("{x}")
    }
}

fn seek(arr: &[f64], x: f64) -> (usize, f64) {
    if x <= arr[0] {
        return (0, 0.0);
    }
    for i in 1..arr.len() {
        if x <= arr[i] {
            return (i - 1, (x - arr[i - 1]) / (arr[i] - arr[i - 1]));
        }
    }
    (arr.len() - 2, 1.0)
}

/// La polare in uso e da dove viene.
#[derive(Clone, Debug)]
pub struct Current {
    pub polar: Polar,
    /// "file" (importata o scritta a mano) o "stima" (generata dalla lunghezza).
    pub origin: &'static str,
    /// Nome del file importato, se c'è.
    pub name: Option<String>,
    pub lwl: f64,
    pub kind: String,
}

/// Lunghezza al galleggiamento: quella scritta in Polare, se no circa l'88% della fuori tutto.
fn lwl_of(sec: &Value, boat: &Value) -> Option<f64> {
    sec["lwl"]
        .as_f64()
        .filter(|x| *x > 1.0 && *x < 100.0)
        .or_else(|| {
            boat["loa"]
                .as_f64()
                .filter(|x| *x > 1.0)
                .map(|l| (l * 0.88 * 10.0).round() / 10.0)
        })
}

/// Polare dalla sezione `polar` del Setup (e la lunghezza dalla sezione `boat`).
pub fn from_setup(sec: &Value, boat: &Value) -> Option<Current> {
    let kind = sec["kind"].as_str().unwrap_or("cruiser").to_string();
    let lwl = lwl_of(sec, boat);
    // mode "stima": la tabella resta salvata (per tornarci) ma non si usa
    if sec["mode"].as_str() != Some("stima")
        && let Some(t) = sec["text"].as_str().filter(|t| !t.trim().is_empty())
        && let Ok(p) = Polar::parse(t)
    {
        return Some(Current {
            polar: p,
            origin: "file",
            name: sec["name"].as_str().map(str::to_string),
            lwl: lwl.unwrap_or(0.0),
            kind,
        });
    }
    let lwl = lwl?;
    Some(Current {
        polar: Polar::generate(lwl, &kind),
        origin: "stima",
        name: None,
        lwl,
        kind,
    })
}

/// Controlla una sezione `polar` prima di salvarla: la tabella, se c'è, deve essere valida.
pub fn validate(sec: &Value) -> Result<(), String> {
    if !sec.is_object() {
        return Err("polare non valida".into());
    }
    if let Some(t) = sec["text"].as_str() {
        if t.len() > 64 * 1024 {
            return Err("file della polare troppo grande".into());
        }
        if sec["mode"].as_str() != Some("stima") && !t.trim().is_empty() {
            Polar::parse(t)?;
        }
    }
    Ok(())
}

static GEN: AtomicU64 = AtomicU64::new(1);
static CACHE: Mutex<Option<(u64, Option<Arc<Current>>)>> = Mutex::new(None);

/// Da chiamare quando cambiano le sezioni `polar` o `boat` del Setup. Non prende lock: può
/// essere chiamata con il lock del Setup tenuto.
pub fn reset() {
    GEN.fetch_add(1, Ordering::SeqCst);
}

/// Polare in uso (o nessuna, se non c'è tabella né lunghezza della barca).
pub fn current() -> Option<Arc<Current>> {
    let g = GEN.load(Ordering::SeqCst);
    if let Some((cg, c)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *cg == g
    {
        return c.clone();
    }
    // Il lock della cache non resta preso mentre si legge il Setup (niente incroci di lock).
    let c = from_setup(
        &crate::setup::section("polar"),
        &crate::setup::section("boat"),
    )
    .map(Arc::new);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((g, c.clone()));
    c
}

/// Valori di prestazione (unità SI) da vento reale e velocità della barca.
/// twa in radianti (con segno: + dritta), tws e stw in m/s.
pub fn perf(p: &Polar, twa: f64, tws: f64, stw: Option<f64>) -> Vec<(&'static str, Value)> {
    let tws_kn = tws / KN;
    let twa_deg = twa.to_degrees();
    let mut out = Vec::new();
    if tws_kn < 1.0 {
        return out;
    }
    let target = p.speed(twa_deg, tws_kn) * KN;
    out.push(("perf.polarSpeed", json!(target)));
    let b = p.best(tws_kn);
    let side = if twa < 0.0 { -1.0 } else { 1.0 };
    let (ang, sp) = if twa_deg.abs() < 90.0 {
        (b.up, b.up_speed)
    } else {
        (b.down, b.down_speed)
    };
    out.push(("perf.targetTwa", json!(side * ang.to_radians())));
    out.push(("perf.targetSpeed", json!(sp * KN)));
    out.push(("perf.targetVmg", json!(sp * KN * ang.to_radians().cos())));
    if let Some(s) = stw {
        out.push(("perf.vmg", json!(s * twa.cos())));
        if target > 0.3 {
            out.push(("perf.polarRatio", json!(s / target)));
        }
    }
    out
}

async fn get_polar() -> Json<Value> {
    let Some(c) = current() else {
        return Json(json!({ "ok": true, "polar": null }));
    };
    let best: Vec<Value> = c
        .polar
        .tws
        .iter()
        .map(|w| {
            let b = c.polar.best(*w);
            json!({ "tws": w, "up": b.up, "upSpeed": b.up_speed, "down": b.down, "downSpeed": b.down_speed })
        })
        .collect();
    Json(json!({
        "ok": true,
        "polar": c.polar.to_json(),
        "text": c.polar.format(),
        "origin": c.origin,
        "name": c.name,
        "lwl": c.lwl,
        "kind": c.kind,
        "best": best,
    }))
}

pub fn router() -> Router {
    Router::new().route("/api/v1/polar", routing::get(get_polar))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_formats() {
        let a = Polar::parse("TWA\\TWS;6;10\n45;4,5;6\n90;5.5;7\n").unwrap();
        assert_eq!(a.tws, vec![6.0, 10.0]);
        assert_eq!(a.v[0], vec![4.5, 6.0]);
        let b = Polar::parse("twa/tws\t6\t10\n0\t0\t0\n45\t4.5\t6\n90\t5.5\t7").unwrap();
        assert_eq!(b.twa, vec![45.0, 90.0]);
        let c = Polar::parse("TWA 6 10\n45 4.5 6\n90 5.5 7").unwrap();
        assert_eq!(c, b);
        assert!(Polar::parse("TWA;6;10\n90;5;6\n45;4;5").is_err());
        assert!(Polar::parse("TWA;6;10\n45;4\n90;5;6").is_err());
        assert!(Polar::parse("ciao").is_err());
    }

    #[test]
    fn roundtrip_and_speed() {
        let p = Polar::generate(8.5, "cruiser");
        let q = Polar::parse(&p.format()).unwrap();
        assert_eq!(p, q);
        // nei nodi della tabella torna il valore, fra due nodi sta in mezzo
        assert_eq!(p.speed(90.0, 10.0), p.v[4][2]);
        let mid = p.speed(90.0, 11.0);
        assert!(mid > p.v[4][2] && mid < p.v[4][3]);
        assert_eq!(p.speed(20.0, 10.0), 0.0);
        assert_eq!(p.speed(-90.0, 10.0), p.speed(90.0, 10.0));
        let b = p.best(12.0);
        assert!(b.up > 35.0 && b.up < 60.0, "bolina {}", b.up);
        assert!(b.down > 130.0, "poppa {}", b.down);
    }

    #[test]
    fn perf_values() {
        let p = Polar::generate(8.5, "cruiser");
        let tws = 12.0 * KN;
        let out = perf(&p, (-50f64).to_radians(), tws, Some(5.0 * KN));
        let get = |k: &str| {
            out.iter()
                .find(|(p, _)| *p == k)
                .unwrap()
                .1
                .as_f64()
                .unwrap()
        };
        assert!(get("perf.targetTwa") < 0.0);
        assert!((get("perf.vmg") - 5.0 * KN * 50f64.to_radians().cos()).abs() < 1e-9);
        let ratio = get("perf.polarRatio");
        assert!((ratio - 5.0 / p.speed(50.0, 12.0)).abs() < 1e-9);
        assert!(perf(&p, 1.0, 0.2, None).is_empty());
    }

    #[test]
    fn from_setup_rules() {
        let boat = json!({ "loa": 10.0 });
        let c = from_setup(&Value::Null, &boat).unwrap();
        assert_eq!(c.origin, "stima");
        assert_eq!(c.lwl, 8.8);
        assert!(from_setup(&Value::Null, &Value::Null).is_none());
        let f = from_setup(
            &json!({ "text": "TWA;6;10\n45;4;5\n90;5;6", "name": "x.pol" }),
            &Value::Null,
        )
        .unwrap();
        assert_eq!(f.origin, "file");
        assert!(validate(&json!({ "text": "rotta" })).is_err());
        assert!(validate(&json!({ "lwl": 8 })).is_ok());
        assert!(validate(&json!({ "mode": "stima", "text": "rotta" })).is_ok());
        let st = from_setup(
            &json!({ "mode": "stima", "text": "TWA;6;10\n45;4;5\n90;5;6", "lwl": 9 }),
            &Value::Null,
        )
        .unwrap();
        assert_eq!((st.origin, st.lwl), ("stima", 9.0));
    }
}
