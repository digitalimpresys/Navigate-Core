//! Pilota automatico su SeaTalk 1 (Autohelm ST4000 di Gianni e piloti Raymarine simili).
//!
//! Il core parla SeaTalk attraverso un'interfaccia seriale che scambia i datagrammi come righe
//! `$STALK,84,86,...*cs` (sorgente `kind = "seatalk"`): la schedina ESP32 del progetto
//! (`firmware/seatalk-bridge`) o un convertitore come Digital Yacht ST-NMEA (ISO).
//! Le altre righe NMEA della stessa interfaccia vanno al bus come al solito.
//!
//! Lettura: datagramma 84 (prua della bussola del pilota, rotta impostata, modo, timone,
//! allarmi) → `autopilot.mode` (`standby`, `auto`, `vane`, `track`), `autopilot.heading`,
//! `autopilot.course` (rad, magnetici), `autopilot.rudder` (rad, + dritta), `autopilot.alarm`.
//!
//! Comandi: gli stessi tasti di un telecomando SeaTalk (datagramma 86): Auto, Standby, ±1, ±10,
//! virata. Regole (ARCHITECTURE §8, "nessun comando attivo senza conferma"):
//! - i comandi sono spenti finché l'amministratore non li accende nel Setup;
//! - ogni comando arriva con `confirmed: true`, cioè dopo la conferma sullo schermo;
//! - si manda solo se il pilota si è fatto sentire negli ultimi 5 secondi;
//! - si aspetta che il pilota mostri il cambio (modo o rotta) e lo si dice: se non lo mostra
//!   entro 3 secondi la risposta è un errore, mai un "fatto" non verificato;
//! - un comando alla volta.
//!
//! Pilota finto per le prove al tavolo: spento a ogni avvio, risponde ai tasti come un ST4000.

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::bus::{Bus, Source, now_ms};
use crate::sources::Input;

/// Il pilota tace da più di così: niente comandi.
const LINK_MS: u64 = 5000;
/// Tempo per vedere il comando eseguito.
const VERIFY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Standby,
    Auto,
    Vane,
    Track,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Standby => "standby",
            Mode::Auto => "auto",
            Mode::Vane => "vane",
            Mode::Track => "track",
        }
    }
}

/// Stato del pilota letto dal datagramma 84.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub mode: Mode,
    /// Prua della bussola del pilota (gradi magnetici).
    pub heading: f64,
    /// Rotta impostata (gradi magnetici).
    pub course: f64,
    /// Timone (gradi, + dritta).
    pub rudder: f64,
    pub off_course: bool,
    pub wind_shift: bool,
}

/// Datagramma 84: `84 U6 VW XY 0Z 0M RR SS TT` (Thomas Knauf, SeaTalk Technical Reference).
pub fn decode_84(d: &[u8]) -> Option<Status> {
    if d.len() < 9 || d[0] != 0x84 || d[1] & 0x0f != 6 {
        return None;
    }
    let u = d[1] >> 4;
    let vw = d[2];
    let v = vw >> 4;
    let extra = match u & 0x0c {
        0 => 0.0,
        0x0c => 2.0,
        _ => 1.0,
    };
    let heading = (u & 0x03) as f64 * 90.0 + (vw & 0x3f) as f64 * 2.0 + extra;
    let course = ((v & 0x0c) >> 2) as f64 * 90.0 + d[3] as f64 / 2.0;
    let z = d[4];
    let mode = if z & 0x08 != 0 {
        Mode::Track
    } else if z & 0x04 != 0 {
        Mode::Vane
    } else if z & 0x02 != 0 {
        Mode::Auto
    } else {
        Mode::Standby
    };
    Some(Status {
        mode,
        heading: heading % 360.0,
        course: course % 360.0,
        rudder: d[6] as i8 as f64,
        off_course: d[5] & 0x04 != 0,
        wind_shift: d[5] & 0x08 != 0,
    })
}

/// Il datagramma 84 di uno stato (per il pilota finto e le prove).
pub fn encode_84(s: &Status) -> Vec<u8> {
    let h = s.heading.rem_euclid(360.0).round() as u32 % 360;
    let (q, r) = (h / 90, h % 90);
    let (vw6, odd) = (r / 2, r % 2);
    // il resto dispari si scrive con un bit alto di U (vale 1)
    let u = (q as u8) | if odd == 1 { 0x04 } else { 0 };
    let c2 = (s.course.rem_euclid(360.0) * 2.0).round() as u32 % 720;
    let (cq, cr) = (c2 / 180, c2 % 180);
    let v = (cq as u8) << 2;
    let z = match s.mode {
        Mode::Standby => 0,
        Mode::Auto => 0x02,
        Mode::Vane => 0x06,
        Mode::Track => 0x0a,
    };
    let m = if s.off_course { 0x04 } else { 0 } | if s.wind_shift { 0x08 } else { 0 };
    vec![
        0x84,
        (u << 4) | 6,
        (v << 4) | vw6 as u8,
        cr as u8,
        z,
        m,
        s.rudder.round().clamp(-127.0, 127.0) as i8 as u8,
        0,
        0x08,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Auto,
    Standby,
    Minus1,
    Minus10,
    Plus1,
    Plus10,
    TackPort,
    TackStarboard,
}

impl Key {
    fn code(self) -> u8 {
        match self {
            Key::Auto => 0x01,
            Key::Standby => 0x02,
            Key::Minus1 => 0x05,
            Key::Minus10 => 0x06,
            Key::Plus1 => 0x07,
            Key::Plus10 => 0x08,
            Key::TackPort => 0x21,
            Key::TackStarboard => 0x22,
        }
    }
    fn from_cmd(s: &str) -> Option<Key> {
        Some(match s {
            "auto" => Key::Auto,
            "standby" => Key::Standby,
            "-1" => Key::Minus1,
            "-10" => Key::Minus10,
            "+1" => Key::Plus1,
            "+10" => Key::Plus10,
            "tack-port" => Key::TackPort,
            "tack-starboard" => Key::TackStarboard,
            _ => return None,
        })
    }
    fn from_code(c: u8) -> Option<Key> {
        [
            Key::Auto,
            Key::Standby,
            Key::Minus1,
            Key::Minus10,
            Key::Plus1,
            Key::Plus10,
            Key::TackPort,
            Key::TackStarboard,
        ]
        .into_iter()
        .find(|k| k.code() == c)
    }
    /// Cambio di rotta in gradi (0 per i tasti di modo). Virata: 100° come l'ST4000.
    fn delta(self) -> f64 {
        match self {
            Key::Minus1 => -1.0,
            Key::Minus10 => -10.0,
            Key::Plus1 => 1.0,
            Key::Plus10 => 10.0,
            Key::TackPort => -100.0,
            Key::TackStarboard => 100.0,
            _ => 0.0,
        }
    }
}

/// Datagramma 86 (tasto): `86 X1 YY yy`; X = 1 come il telecomando Z101/ST600R.
pub fn encode_86(k: Key) -> Vec<u8> {
    vec![0x86, 0x11, k.code(), !k.code()]
}

pub fn decode_86(d: &[u8]) -> Option<Key> {
    if d.len() < 4 || d[0] != 0x86 || d[2] != !d[3] {
        return None;
    }
    Key::from_code(d[2])
}

/// `$STALK,84,86,...*cs` → byte del datagramma (controllo della somma se c'è).
pub fn parse_stalk(line: &str) -> Option<Vec<u8>> {
    let line = line.trim();
    let body = line.strip_prefix('$')?;
    let (data, cs) = match body.split_once('*') {
        Some((d, c)) => (d, Some(c)),
        None => (body, None),
    };
    if let Some(c) = cs {
        let want = u8::from_str_radix(c.get(..2)?, 16).ok()?;
        if data.bytes().fold(0u8, |a, b| a ^ b) != want {
            return None;
        }
    }
    let mut parts = data.split(',');
    if parts.next()? != "STALK" {
        return None;
    }
    let bytes: Option<Vec<u8>> = parts
        .map(|p| u8::from_str_radix(p.trim(), 16).ok())
        .collect();
    let bytes = bytes?;
    // lunghezza dichiarata dal secondo byte: 3 + n
    (bytes.len() >= 3 && bytes.len() == 3 + (bytes[1] & 0x0f) as usize).then_some(bytes)
}

pub fn stalk_line(d: &[u8]) -> String {
    let body: Vec<String> = d.iter().map(|b| format!("{b:02X}")).collect();
    let data = format!("STALK,{}", body.join(","));
    let cs = data.bytes().fold(0u8, |a, b| a ^ b);
    format!("${data}*{cs:02X}")
}

// ---------------------------------------------------------------- stato

struct Pilot {
    status: Option<Status>,
    /// Ora dell'ultimo 84 ricevuto (ms).
    seen: u64,
    /// Interfaccia SeaTalk configurata.
    link: Option<Arc<Input>>,
    /// Pilota finto acceso.
    sim: Option<Status>,
}

static PILOT: Mutex<Pilot> = Mutex::new(Pilot {
    status: None,
    seen: 0,
    link: None,
    sim: None,
});
static BUS: OnceLock<Arc<Bus>> = OnceLock::new();
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SIM_ON: AtomicBool = AtomicBool::new(false);
const SIM_SOURCE: &str = "pilota finto";

fn pilot() -> std::sync::MutexGuard<'static, Pilot> {
    PILOT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn init(bus: Arc<Bus>) {
    let _ = BUS.set(bus);
}

/// L'interfaccia SeaTalk (una sola).
pub fn set_link(input: Arc<Input>) {
    pilot().link = Some(input);
}

fn publish(src: &Source, s: &Status) {
    let Some(bus) = BUS.get() else { return };
    let alarm = if s.off_course {
        json!("offCourse")
    } else if s.wind_shift {
        json!("windShift")
    } else {
        Value::Null
    };
    bus.publish(
        src,
        [
            ("autopilot.mode", json!(s.mode.name())),
            ("autopilot.heading", json!(s.heading.to_radians())),
            ("autopilot.course", json!(s.course.to_radians())),
            ("autopilot.rudder", json!(s.rudder.to_radians())),
            ("autopilot.alarm", alarm),
        ],
    );
}

/// Un datagramma arrivato dall'interfaccia SeaTalk.
pub fn on_datagram(src: &Source, d: &[u8]) {
    // Setup → Configurazione → Pilota "No": il pilota non si legge né si comanda.
    if !crate::hardware::pilot_allowed() {
        return;
    }
    if let Some(k) = decode_86(d) {
        tracing::debug!("SeaTalk: tasto {k:?} da un altro comando");
    }
    if let Some(s) = decode_84(d) {
        {
            let mut p = pilot();
            p.status = Some(s);
            p.seen = now_ms();
        }
        publish(src, &s);
    }
}

/// Riga dall'interfaccia SeaTalk: `$STALK` al pilota, il resto è NMEA per il bus.
/// Restituisce false se la riga non è un `$STALK` (va trattata come NMEA).
pub fn on_line(input: &Input, line: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    if !text.trim_start().starts_with("$STALK") {
        return false;
    }
    if let Some(d) = parse_stalk(text) {
        on_datagram(&input.source, &d);
    }
    true
}

fn current() -> (Option<Status>, bool) {
    let p = pilot();
    (
        p.status,
        p.status.is_some() && now_ms().saturating_sub(p.seen) <= LINK_MS,
    )
}

// ---------------------------------------------------------------- pilota finto

fn sim_key(k: Key) {
    let mut p = pilot();
    let Some(s) = p.sim.as_mut() else { return };
    match k {
        Key::Auto => {
            s.mode = Mode::Auto;
            s.course = s.heading.round();
        }
        Key::Standby => s.mode = Mode::Standby,
        _ if s.mode == Mode::Auto => s.course = (s.course + k.delta()).rem_euclid(360.0),
        _ => {}
    }
}

fn start_sim() {
    if SIM_ON.swap(true, Ordering::SeqCst) {
        return;
    }
    let hdg = BUS
        .get()
        .and_then(|b| {
            b.get("nav.headingMagnetic")
                .or_else(|| b.get("nav.heading"))
        })
        .and_then(|e| e.value.as_f64())
        .map(|r| r.to_degrees().rem_euclid(360.0))
        .unwrap_or(0.0);
    pilot().sim = Some(Status {
        mode: Mode::Standby,
        heading: hdg.round(),
        course: hdg.round(),
        rudder: 0.0,
        off_course: false,
        wind_shift: false,
    });
    tokio::spawn(async {
        let src = Source::new(SIM_SOURCE, 1);
        while SIM_ON.load(Ordering::SeqCst) {
            let s = {
                let mut p = pilot();
                let Some(s) = p.sim.as_mut() else { break };
                if s.mode == Mode::Auto {
                    // timone proporzionale all'errore, la prua lo segue a 3°/s al massimo
                    let err = ((s.course - s.heading + 540.0).rem_euclid(360.0)) - 180.0;
                    s.rudder = (err * 1.5).clamp(-30.0, 30.0);
                    s.heading = (s.heading + err.clamp(-0.75, 0.75)).rem_euclid(360.0);
                    s.off_course = err.abs() > 20.0;
                } else {
                    s.rudder = 0.0;
                    s.off_course = false;
                }
                *s
            };
            // come se arrivasse dal filo: si codifica e si decodifica
            on_datagram(&src, &encode_84(&s));
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
}

fn stop_sim() {
    SIM_ON.store(false, Ordering::SeqCst);
    let mut p = pilot();
    p.sim = None;
    p.status = None;
    p.seen = 0;
    drop(p);
    if let Some(b) = BUS.get() {
        b.release(SIM_SOURCE);
    }
}

// ---------------------------------------------------------------- comandi

fn commands_on() -> bool {
    crate::hardware::pilot_allowed()
        && crate::setup::section("autopilot")["commands"].as_bool() == Some(true)
}

/// Da quanti millisecondi il pilota non si sente (None: mai sentito).
pub fn last_seen_ms() -> Option<u64> {
    let seen = pilot().seen;
    (seen > 0).then(|| now_ms().saturating_sub(seen))
}

fn bad(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

fn status_json(s: Option<Status>, linked: bool) -> Value {
    json!({
        "linked": linked,
        "mode": s.map(|s| s.mode.name()),
        "heading": s.map(|s| s.heading),
        "course": s.map(|s| s.course),
        "rudder": s.map(|s| s.rudder),
        "offCourse": s.map(|s| s.off_course),
    })
}

async fn get_status() -> Json<Value> {
    let (s, linked) = current();
    let has_link = pilot().link.is_some();
    Json(json!({
        "ok": true,
        "status": status_json(s, linked),
        "commands": commands_on(),
        "interface": has_link,
        "sim": SIM_ON.load(Ordering::SeqCst),
    }))
}

/// Il comando si vede eseguito? (modo per Auto/Standby, rotta per gli altri)
fn done(k: Key, before: &Status, now: &Status) -> bool {
    match k {
        Key::Auto => now.mode == Mode::Auto,
        Key::Standby => now.mode == Mode::Standby,
        _ => {
            let want = (before.course + k.delta()).rem_euclid(360.0);
            let d = ((now.course - want + 540.0).rem_euclid(360.0) - 180.0).abs();
            d <= 1.0
        }
    }
}

async fn post_command(Json(b): Json<Value>) -> Response {
    let Some(k) = b["cmd"].as_str().and_then(Key::from_cmd) else {
        return bad(StatusCode::BAD_REQUEST, "comando sconosciuto");
    };
    if b["confirmed"].as_bool() != Some(true) {
        return bad(StatusCode::BAD_REQUEST, "serve la conferma sullo schermo");
    }
    let sim = SIM_ON.load(Ordering::SeqCst);
    if !sim && !commands_on() {
        return bad(StatusCode::FORBIDDEN, "Comandi al pilota spenti nel Setup");
    }
    let Ok(_g) = BUSY.try_lock() else {
        return bad(StatusCode::CONFLICT, "C'è già un comando in corso");
    };
    let (s, linked) = current();
    let Some(before) = s.filter(|_| linked) else {
        return bad(
            StatusCode::CONFLICT,
            "Il pilota non risponde: comando non mandato",
        );
    };
    if k != Key::Auto && k != Key::Standby && before.mode != Mode::Auto {
        return bad(
            StatusCode::CONFLICT,
            "Il pilota non è in Auto: prima premi Auto",
        );
    }
    if sim {
        sim_key(k);
    } else {
        let link = pilot().link.clone();
        let sent = link.is_some_and(|l| l.io_send(stalk_line(&encode_86(k))));
        if !sent {
            return bad(StatusCode::CONFLICT, "Interfaccia SeaTalk non collegata");
        }
    }
    tracing::info!("pilota: tasto {k:?}");
    let t0 = tokio::time::Instant::now();
    while t0.elapsed() < VERIFY {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (s, _) = current();
        if let Some(now) = s
            && pilot().seen > 0
            && done(k, &before, &now)
        {
            return Json(json!({ "ok": true, "status": status_json(Some(now), true) }))
                .into_response();
        }
    }
    bad(
        StatusCode::GATEWAY_TIMEOUT,
        "Il pilota non ha confermato il comando: controlla sul pilota",
    )
}

/// Spegne il pilota finto (dimostrazione spenta).
pub fn stop_demo() {
    if SIM_ON.load(Ordering::SeqCst) {
        stop_sim();
    }
}

async fn post_sim(Json(b): Json<Value>) -> Response {
    if b["on"].as_bool() == Some(true) {
        if !crate::demo::active() {
            return crate::demo::refused();
        }
        start_sim();
    } else {
        stop_sim();
    }
    Json(json!({ "ok": true, "sim": SIM_ON.load(Ordering::SeqCst) })).into_response()
}

pub fn router() -> Router {
    Router::new()
        .route(
            "/api/v1/autopilot",
            routing::get(get_status).post(post_command),
        )
        .route("/api/v1/autopilot/sim", routing::post(post_sim))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagram_84_roundtrip() {
        for h in [0.0, 1.0, 89.0, 90.0, 181.0, 245.0, 359.0] {
            for c in [0.0, 0.5, 92.5, 245.0, 359.5] {
                let s = Status {
                    mode: Mode::Auto,
                    heading: h,
                    course: c,
                    rudder: -12.0,
                    off_course: true,
                    wind_shift: false,
                };
                let d = encode_84(&s);
                assert_eq!(decode_84(&d), Some(s), "{h} {c} {d:02X?}");
            }
        }
    }

    #[test]
    fn datagram_84_knauf_example() {
        // prua 0x1F*2 + 90 = 152°, +1 per U&0xC = 4 → 153°; rotta 0x50/2 + 90 = 130°; Auto
        let d = [0x84, 0x56, 0x5F, 0x50, 0x02, 0x00, 0xFB, 0x00, 0x08];
        let s = decode_84(&d).unwrap();
        assert_eq!(s.mode, Mode::Auto);
        assert_eq!(s.heading, 153.0);
        assert_eq!(s.course, 130.0);
        assert_eq!(s.rudder, -5.0);
    }

    #[test]
    fn stalk_lines() {
        let l = stalk_line(&encode_86(Key::Plus10));
        assert_eq!(l, "$STALK,86,11,08,F7*36");
        assert_eq!(parse_stalk(&l), Some(vec![0x86, 0x11, 0x08, 0xF7]));
        assert_eq!(decode_86(&parse_stalk(&l).unwrap()), Some(Key::Plus10));
        assert!(parse_stalk("$STALK,86,11,08,F7*00").is_none());
        // lunghezza sbagliata
        assert!(parse_stalk("$STALK,84,06,00").is_none());
        assert_eq!(
            parse_stalk("$STALK,00,02,00,64,00"),
            Some(vec![0, 2, 0, 0x64, 0])
        );
    }

    #[test]
    fn done_checks() {
        let b = Status {
            mode: Mode::Auto,
            heading: 0.0,
            course: 355.0,
            rudder: 0.0,
            off_course: false,
            wind_shift: false,
        };
        let n = Status { course: 5.0, ..b };
        assert!(done(Key::Plus10, &b, &n));
        assert!(!done(Key::Minus10, &b, &n));
        assert!(done(Key::Auto, &b, &n));
        assert!(!done(Key::Standby, &b, &n));
    }
}
