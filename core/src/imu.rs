//! Montaggio del giroscopio Esp-Now (frasi `IMU ...` dal modem Heltec): correzione di prua,
//! beccheggio e sbandamento secondo come è montato il sensore, salvata in `<data_dir>/imu.json`.
//!
//! Il firmware del giroscopio (Esp-Now, giroscopio-bno08x) calcola la prua come se l'asse **Y**
//! del BNO08x guardasse la prua, e beccheggio e rollio con le formule dell'asse **X** verso prua.
//! Con il sensore montato **X verso prua, Y verso sinistra, Z in alto** (la barca di Gianni):
//! - la prua esce 90° indietro: si aggiungono 90°;
//! - il beccheggio esce positivo a prua giù: si inverte (positivo = prua su);
//! - il rollio esce positivo sbandati a dritta: va bene così.
//!
//! Questi sono i valori di partenza; vanno confermati con una prova (bussola, prua su, poi
//! sbandamento a dritta) e si cambiano da Impostazioni senza toccare il firmware.

use crate::nmea0183::Updates;
use axum::Router;
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mount {
    pub heading_offset_deg: f64,
    pub invert_pitch: bool,
    pub invert_roll: bool,
    /// l'utente l'ha confermato (altrimenti la plancia scrive "da verificare")
    pub verified: bool,
}

impl Default for Mount {
    fn default() -> Self {
        Self {
            heading_offset_deg: 90.0,
            invert_pitch: true,
            invert_roll: false,
            verified: false,
        }
    }
}

impl Mount {
    fn to_json(self) -> Value {
        json!({
            "headingOffsetDeg": self.heading_offset_deg, "invertPitch": self.invert_pitch,
            "invertRoll": self.invert_roll, "verified": self.verified,
        })
    }

    fn from_json(v: &Value, base: Mount) -> Mount {
        Mount {
            heading_offset_deg: v["headingOffsetDeg"]
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| x.rem_euclid(360.0))
                .unwrap_or(base.heading_offset_deg),
            invert_pitch: v["invertPitch"].as_bool().unwrap_or(base.invert_pitch),
            invert_roll: v["invertRoll"].as_bool().unwrap_or(base.invert_roll),
            verified: v["verified"].as_bool().unwrap_or(base.verified),
        }
    }
}

static MOUNT: Mutex<Option<Mount>> = Mutex::new(None);
static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

fn lk() -> std::sync::MutexGuard<'static, Option<Mount>> {
    MOUNT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn get() -> Mount {
    lk().unwrap_or_default()
}

/// All'avvio: legge il montaggio salvato (se c'è).
pub fn init(data_dir: Option<&PathBuf>) {
    let path = data_dir.map(|d| d.join("imu.json"));
    let m = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| Mount::from_json(&v, Mount::default()))
        .unwrap_or_default();
    *lk() = Some(m);
    let _ = PATH.set(path);
}

/// Corregge i valori di una frase del giroscopio secondo il montaggio.
pub fn correct(updates: &mut Updates) {
    correct_with(updates, get());
}

fn correct_with(updates: &mut Updates, m: Mount) {
    for (path, v) in updates.iter_mut() {
        let Some(x) = v.as_f64() else { continue };
        *v = match *path {
            "nav.headingMagnetic" => {
                json!(crate::nmea0183::norm(x + m.heading_offset_deg.to_radians()))
            }
            "nav.pitch" if m.invert_pitch => json!(-x),
            "nav.roll" if m.invert_roll => json!(-x),
            _ => continue,
        };
    }
}

/// Giroscopio in cambio: il montaggio va riverificato. Scrittura sincronizzata (fuori dai thread
/// del server) prima di toccare la Heltec, così una conferma vecchia non torna dopo un blackout.
pub async fn mark_unverified_sync() -> std::io::Result<()> {
    let m = {
        let mut g = lk();
        let mut m = g.unwrap_or_default();
        m.verified = false;
        *g = Some(m);
        m
    };
    let Some(Some(p)) = PATH.get() else {
        return Ok(());
    };
    let p = p.clone();
    let body = m.to_json().to_string();
    tokio::task::spawn_blocking(move || crate::onboard::write_atomic(&p, &body))
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
}

async fn get_mount() -> Json<Value> {
    Json(get().to_json())
}

/// Nuovo montaggio da una richiesta: correzione di prua non valida -> errore. Se offset o segni
/// cambiano, la conferma vale solo se la richiesta la ridà (è per quei valori).
fn update(cur: Mount, b: &Value) -> Result<Mount, &'static str> {
    let off = &b["headingOffsetDeg"];
    if !off.is_null() && !off.as_f64().is_some_and(f64::is_finite) {
        return Err("Correzione di prua non valida: servono i gradi");
    }
    let mut m = Mount::from_json(b, cur);
    let changed = (m.heading_offset_deg - cur.heading_offset_deg).abs() > 1e-9
        || m.invert_pitch != cur.invert_pitch
        || m.invert_roll != cur.invert_roll;
    if changed && b["verified"] != true {
        m.verified = false;
    }
    Ok(m)
}

pub(crate) async fn set_mount(headers: axum::http::HeaderMap, Json(b): Json<Value>) -> Response {
    if !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    // Mentre si cambia giroscopio (o un cambio è in sospeso) non si conferma il montaggio:
    // varrebbe per un giroscopio diverso.
    if b["verified"] == true && crate::imupair::hold() {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "Cambio di giroscopio in corso: conferma il montaggio dopo" })),
        )
            .into_response();
    }
    let mut g = lk();
    let m = match update(g.unwrap_or_default(), &b) {
        Ok(m) => m,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e })),
            )
                .into_response();
        }
    };
    *g = Some(m);
    drop(g);
    if let Some(Some(p)) = PATH.get() {
        crate::bgwrite::write(p.clone(), m.to_json().to_string().into_bytes());
    }
    Json(json!({ "ok": true, "mount": m.to_json() })).into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/imu", routing::get(get_mount).post(set_mount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_forward_y_port_mounting() {
        let mut u: Updates = vec![
            ("nav.headingMagnetic", json!(270f64.to_radians())),
            ("nav.pitch", json!(-0.1)),
            ("nav.roll", json!(0.2)),
            ("nav.rateOfTurn", json!(0.01)),
        ];
        correct_with(&mut u, Mount::default());
        // prua: 270° letti con la prua a nord -> 0°
        assert!(u[0].1.as_f64().unwrap().abs() < 1e-9);
        assert_eq!(u[1].1, json!(0.1)); // prua su
        assert_eq!(u[2].1, json!(0.2));
        assert_eq!(u[3].1, json!(0.01));
    }

    #[test]
    fn changing_the_mount_drops_the_confirmation() {
        let ok = Mount {
            verified: true,
            ..Mount::default()
        };
        // stessi valori, conferma tenuta
        assert!(
            update(ok, &json!({ "headingOffsetDeg": 90.0 }))
                .unwrap()
                .verified
        );
        // valori nuovi senza conferma: da verificare
        assert!(
            !update(ok, &json!({ "invertPitch": false }))
                .unwrap()
                .verified
        );
        // valori nuovi confermati insieme
        assert!(
            update(ok, &json!({ "headingOffsetDeg": 0.0, "verified": true }))
                .unwrap()
                .verified
        );
        // offset vuoto o testo: rifiutato
        assert!(update(ok, &json!({ "headingOffsetDeg": "" })).is_err());
    }

    #[test]
    fn settings_are_kept_and_normalised() {
        let m = Mount::from_json(
            &json!({ "headingOffsetDeg": -10.0, "invertPitch": false, "verified": true }),
            Mount::default(),
        );
        assert_eq!(m.heading_offset_deg, 350.0);
        assert!(!m.invert_pitch && !m.invert_roll && m.verified);
    }
}
