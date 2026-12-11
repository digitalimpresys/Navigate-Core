//! Giornale di bordo: voci automatiche (partenza, arrivo, ogni ora in navigazione, ancora, MOB) e
//! voci a mano dagli schermi (nota, motore, vele, terzaroli, meteo...). Ogni voce porta con sé i
//! dati del momento: posizione, rotta e velocità, prua, vento reale, fondale, pressione.
//!
//! Un file per giorno (ora locale del Raspberry): `<data_dir>/logbook/AAAA-MM-GG.jsonl`, una riga
//! per voce, solo aggiunte: niente si cancella né si modifica (una correzione è una nuova nota),
//! come sul giornale di carta. Ogni riga si scrive e si sincronizza sul disco subito.
//!
//! Le miglia si contano qui, sommando la posizione ogni 5 s (salti assurdi esclusi): ogni voce
//! porta `nm`, le miglia dalla voce precedente; il totale del giorno è la loro somma.
//!
//! - `GET  /api/v1/logbook/days` → `{days: [{day, n, nm, first, last}]}` (più recente prima)
//! - `GET  /api/v1/logbook?day=AAAA-MM-GG` → `{day, entries: [...]}` (oggi se manca `day`)
//! - `GET  /api/v1/logbook.csv?day=AAAA-MM-GG` → lo stesso giorno in CSV (per il foglio di calcolo)
//! - `POST /api/v1/logbook` `{ev, text}` → voce a mano (`ev` fra `MANUAL`)

use crate::bus::{Bus, Entry, FRESH_MS, now_ms};
use crate::waypoints::{LatLon, dist_brg};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Voci che si possono scrivere a mano.
pub const MANUAL: &[&str] = &[
    "nota",
    "partenza",
    "arrivo",
    "motore-on",
    "motore-off",
    "vele-su",
    "vele-giu",
    "terzarolo",
    "meteo",
    "equipaggio",
    "manovra",
];
const TEXT_MAX: usize = 500;
const TICK_S: u64 = 5;
/// Partenza: almeno 1,5 nodi per un minuto. Arrivo: sotto 0,5 nodi per dieci minuti.
const GO_MS: f64 = 1.5 * 1852.0 / 3600.0;
const STOP_MS: f64 = 0.5 * 1852.0 / 3600.0;
const GO_AFTER: u64 = 60_000;
const STOP_AFTER: u64 = 600_000;
/// Fra due letture a 5 s più di così è un salto del GPS, non strada fatta (≈ 200 nodi).
const JUMP_M: f64 = 500.0;
/// Sotto questo spostamento la posizione ferma "trema": non si conta.
const JITTER_M: f64 = 4.0;

#[derive(Clone)]
pub struct Logbook {
    dir: Option<PathBuf>,
    st: Arc<Mutex<St>>,
    bus: Arc<Bus>,
}

#[derive(Default)]
struct St {
    underway: bool,
    fast_since: Option<u64>,
    slow_since: Option<u64>,
    last_hour: Option<i64>,
    anchor: Option<String>,
    mob: bool,
    last_pos: Option<LatLon>,
    /// metri dalla voce precedente
    meters: f64,
}

/// Data e ora locali (anno, mese, giorno, ora) di un istante in ms, con il fuso del Raspberry.
fn local(ms: u64) -> (i32, u32, u32, i64) {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r scrive solo in `tm`, che è nostro.
    let ok = !unsafe { libc::localtime_r(&t, &mut tm) }.is_null();
    if !ok {
        let d = (ms / 86_400_000) as i64;
        return (1970, 1, 1, d * 24);
    }
    let hour_index = (ms / 3_600_000) as i64; // cambia a ogni ora piena (fusi con mezz'ora a parte)
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        hour_index,
    )
}

pub fn day_of(ms: u64) -> String {
    let (y, m, d, _) = local(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn valid_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn fresh(e: Option<Entry>, now: u64) -> Option<Entry> {
    e.filter(|e| now.saturating_sub(e.ts) <= FRESH_MS)
}
fn num(bus: &Bus, path: &str, now: u64) -> Option<f64> {
    fresh(bus.get(path), now)
        .and_then(|e| e.value.as_f64())
        .filter(|v| v.is_finite())
}
fn pos(bus: &Bus, now: u64) -> Option<(LatLon, bool)> {
    let e = fresh(bus.get("nav.position"), now)?;
    let (lat, lon) = (e.value["lat"].as_f64()?, e.value["lon"].as_f64()?);
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let sim = &*e.src == crate::sim::SOURCE_NAME || &*e.src == crate::routesim::SOURCE_NAME;
    Some((LatLon { lat, lon }, sim))
}
fn r(v: f64, k: f64) -> f64 {
    (v * k).round() / k
}
fn deg(rad: f64) -> f64 {
    r(rad.to_degrees().rem_euclid(360.0), 1.0) % 360.0
}

/// I dati del momento, nelle unità del giornale (gradi, nodi, metri, hPa, °C).
fn snapshot(bus: &Bus, now: u64) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    if let Some((p, sim)) = pos(bus, now) {
        m.insert("lat".into(), json!(r(p.lat, 1e5)));
        m.insert("lon".into(), json!(r(p.lon, 1e5)));
        if sim {
            m.insert("sim".into(), json!(true));
        }
        // posizione della navigazione stimata (GPS perso)
        if bus
            .get("nav.position")
            .is_some_and(|e| &*e.src == crate::stima::SOURCE_NAME)
        {
            m.insert("est".into(), json!(true));
        }
    }
    let kn = 3600.0 / 1852.0;
    let put = |m: &mut serde_json::Map<String, Value>, k: &str, v: Option<f64>| {
        if let Some(v) = v {
            m.insert(k.into(), json!(v));
        }
    };
    put(&mut m, "cog", num(bus, "nav.cog", now).map(deg));
    put(
        &mut m,
        "sog",
        num(bus, "nav.sog", now).map(|v| r(v * kn, 10.0)),
    );
    let hdg = num(bus, "nav.heading", now).or_else(|| num(bus, "nav.headingMagnetic", now));
    put(&mut m, "hdg", hdg.map(deg));
    put(&mut m, "twd", num(bus, "wind.twd", now).map(deg));
    put(
        &mut m,
        "tws",
        num(bus, "wind.tws", now).map(|v| r(v * kn, 10.0)),
    );
    put(
        &mut m,
        "depth",
        num(bus, "nav.depth", now).map(|v| r(v, 10.0)),
    );
    put(
        &mut m,
        "baro",
        num(bus, "env.pressure", now).map(|v| r(v / 100.0, 1.0)),
    );
    put(
        &mut m,
        "airT",
        num(bus, "env.airTemp", now).map(|v| r(v, 10.0)),
    );
    put(
        &mut m,
        "waterT",
        num(bus, "env.waterTemp", now).map(|v| r(v, 10.0)),
    );
    m
}

impl Logbook {
    pub fn new(data_dir: Option<&PathBuf>, bus: Arc<Bus>) -> Self {
        let dir = data_dir.map(|d| d.join("logbook"));
        if let Some(d) = &dir
            && let Err(e) = std::fs::create_dir_all(d)
        {
            tracing::warn!("{}: {e}: il giornale di bordo non si salva", d.display());
        }
        let lb = Self {
            dir,
            st: Default::default(),
            bus,
        };
        lb.resume();
        lb
    }

    /// Dopo un riavvio in navigazione non si scrive una nuova "partenza": se l'ultima voce di oggi
    /// o di ieri dice che si navigava (da meno di due ore), si riparte da lì.
    fn resume(&self) {
        let now = now_ms();
        for day in [day_of(now), day_of(now.saturating_sub(86_400_000))] {
            let Some(last) = self.read_day(&day).into_iter().last() else {
                continue;
            };
            let t = last["t"].as_u64().unwrap_or(0);
            let ev = last["ev"].as_str().unwrap_or("");
            if now.saturating_sub(t) < 2 * 3_600_000 && matches!(ev, "partenza" | "ora") {
                let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
                st.underway = true;
                st.last_hour = Some(local(now).3);
            }
            return;
        }
    }

    fn file(&self, day: &str) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{day}.jsonl")))
    }

    pub fn read_day(&self, day: &str) -> Vec<Value> {
        let Some(p) = self.file(day) else {
            return vec![];
        };
        std::fs::read_to_string(p)
            .map(|s| {
                s.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn days(&self) -> Vec<Value> {
        let Some(dir) = &self.dir else { return vec![] };
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .filter_map(|n| n.strip_suffix(".jsonl").map(str::to_owned))
                    .filter(|n| valid_day(n))
                    .collect()
            })
            .unwrap_or_default();
        names.sort_unstable_by(|a, b| b.cmp(a));
        names
            .into_iter()
            .take(400)
            .map(|day| {
                let e = self.read_day(&day);
                let nm: f64 = e.iter().filter_map(|x| x["nm"].as_f64()).sum();
                json!({
                    "day": day, "n": e.len(), "nm": r(nm, 10.0),
                    "first": e.first().map(|x| x["t"].clone()), "last": e.last().map(|x| x["t"].clone()),
                    "sim": e.iter().any(|x| x["sim"] == true),
                })
            })
            .collect()
    }

    /// Scrive una voce con i dati del momento. Le miglia dalla voce precedente si azzerano.
    pub fn add(&self, ev: &str, text: Option<&str>, auto: bool) -> std::io::Result<Value> {
        let now = now_ms();
        let mut m = snapshot(&self.bus, now);
        let meters = {
            let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.meters)
        };
        m.insert("t".into(), json!(now));
        m.insert("ev".into(), json!(ev));
        if auto {
            m.insert("auto".into(), json!(true));
        }
        if meters > 0.0 {
            m.insert("nm".into(), json!(r(meters / 1852.0, 100.0)));
        }
        if let Some(t) = text.map(str::trim).filter(|t| !t.is_empty()) {
            m.insert(
                "text".into(),
                json!(t.chars().take(TEXT_MAX).collect::<String>()),
            );
        }
        let v = Value::Object(m);
        if let Some(p) = self.file(&day_of(now)) {
            append(&p, &format!("{v}\n")).inspect_err(|_| {
                // le miglia non vanno perse se il disco rifiuta la scrittura
                self.st.lock().unwrap_or_else(|e| e.into_inner()).meters += meters;
            })?;
        }
        Ok(v)
    }

    /// Un giro del controllo automatico (ogni 5 s): miglia, partenza/arrivo, ora piena, ancora, MOB.
    fn tick(&self) {
        let now = now_ms();
        let bus = &self.bus;
        let sog = num(bus, "nav.sog", now);
        let p = pos(bus, now).map(|(p, _)| p);
        let anchor =
            fresh(bus.get("anchor.state"), now).and_then(|e| e.value.as_str().map(str::to_owned));
        let mob = bus
            .get("alarm.mob")
            .is_some_and(|e| e.value.is_object() && !e.value["t"].is_null());
        let hour = local(now).3;
        let mut events: Vec<&'static str> = vec![];
        {
            let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(p) = p {
                if let Some(q) = st.last_pos {
                    let (d, _) = dist_brg(q, p);
                    if d > JUMP_M {
                        st.last_pos = Some(p);
                    } else if d >= JITTER_M {
                        st.meters += d;
                        st.last_pos = Some(p);
                    }
                } else {
                    st.last_pos = Some(p);
                }
            }
            if let Some(s) = sog {
                if s >= GO_MS {
                    st.slow_since = None;
                    let since = *st.fast_since.get_or_insert(now);
                    if !st.underway && now - since >= GO_AFTER {
                        st.underway = true;
                        st.last_hour = Some(hour);
                        events.push("partenza");
                    }
                } else {
                    st.fast_since = None;
                    if s < STOP_MS {
                        let since = *st.slow_since.get_or_insert(now);
                        if st.underway && now - since >= STOP_AFTER {
                            st.underway = false;
                            events.push("arrivo");
                        }
                    }
                }
            }
            if st.underway && st.last_hour.is_some_and(|h| h != hour) {
                st.last_hour = Some(hour);
                events.push("ora");
            }
            if let Some(a) = &anchor {
                if st.anchor.as_deref().is_some_and(|old| old != a) {
                    events.push(if a == "down" {
                        "ancora-giu"
                    } else {
                        "ancora-su"
                    });
                }
                st.anchor = Some(a.clone());
            }
            if mob && !st.mob {
                events.push("mob");
            }
            st.mob = mob;
        }
        for ev in events {
            if let Err(e) = self.add(ev, None, true) {
                tracing::warn!("giornale di bordo: {ev} non scritto: {e}");
            }
        }
    }
}

fn append(p: &Path, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)?;
    f.write_all(line.as_bytes())?;
    f.sync_data()
}

pub fn spawn(lb: Logbook) {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(TICK_S));
        loop {
            iv.tick().await;
            let lb = lb.clone();
            let _ = tokio::task::spawn_blocking(move || lb.tick()).await;
        }
    });
}

pub fn router(lb: Logbook) -> Router {
    Router::new()
        .route("/api/v1/logbook", get(get_day).post(post_entry))
        .route("/api/v1/logbook/days", get(get_days))
        .route("/api/v1/logbook.csv", get(get_csv))
        .with_state(lb)
}

fn day_param(q: &HashMap<String, String>) -> Result<String, Box<Response>> {
    match q.get("day") {
        None => Ok(day_of(now_ms())),
        Some(d) if valid_day(d) => Ok(d.clone()),
        Some(_) => Err(Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "giorno non valido (AAAA-MM-GG)" })),
            )
                .into_response(),
        )),
    }
}

async fn get_days(State(lb): State<Logbook>) -> Response {
    let days = tokio::task::spawn_blocking(move || lb.days())
        .await
        .unwrap_or_default();
    Json(json!({ "days": days, "today": day_of(now_ms()) })).into_response()
}

async fn get_day(State(lb): State<Logbook>, Query(q): Query<HashMap<String, String>>) -> Response {
    let day = match day_param(&q) {
        Ok(d) => d,
        Err(r) => return *r,
    };
    let d2 = day.clone();
    let entries = tokio::task::spawn_blocking(move || lb.read_day(&d2))
        .await
        .unwrap_or_default();
    Json(json!({ "day": day, "entries": entries })).into_response()
}

async fn post_entry(State(lb): State<Logbook>, Json(b): Json<Value>) -> Response {
    let ev = b["ev"].as_str().unwrap_or("nota").to_owned();
    if !MANUAL.contains(&ev.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "voce non prevista" })),
        )
            .into_response();
    }
    let text = b["text"].as_str().map(str::to_owned);
    if ev == "nota" && text.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "la nota è vuota" })),
        )
            .into_response();
    }
    match tokio::task::spawn_blocking(move || lb.add(&ev, text.as_deref(), false)).await {
        Ok(Ok(v)) => Json(json!({ "ok": true, "entry": v })).into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("non salvata: {e}") })),
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Ora locale hh:mm di un istante.
fn hhmm(ms: u64) -> String {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: come sopra.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

pub fn csv(entries: &[Value]) -> String {
    let cols = [
        "lat", "lon", "cog", "sog", "hdg", "twd", "tws", "depth", "baro", "airT", "waterT", "nm",
    ];
    let mut out = String::from(
        "ora;voce;latitudine;longitudine;rotta;velocità kn;prua;vento da;vento kn;fondale m;pressione hPa;aria °C;acqua °C;miglia;nota\n",
    );
    for e in entries {
        let mut row = vec![
            hhmm(e["t"].as_u64().unwrap_or(0)),
            e["ev"].as_str().unwrap_or("").to_owned(),
        ];
        for c in cols {
            row.push(
                e[c].as_f64()
                    .map(|v| v.to_string().replace('.', ","))
                    .unwrap_or_default(),
            );
        }
        let text = e["text"]
            .as_str()
            .unwrap_or("")
            .replace('"', "\"\"")
            .replace(['\n', '\r'], " ");
        row.push(format!("\"{text}\""));
        out.push_str(&row.join(";"));
        out.push('\n');
    }
    out
}

async fn get_csv(State(lb): State<Logbook>, Query(q): Query<HashMap<String, String>>) -> Response {
    let day = match day_param(&q) {
        Ok(d) => d,
        Err(r) => return *r,
    };
    let d2 = day.clone();
    let entries = tokio::task::spawn_blocking(move || lb.read_day(&d2))
        .await
        .unwrap_or_default();
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"giornale-{day}.csv\""),
            ),
        ],
        format!("\u{feff}{}", csv(&entries)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Source;

    fn tmp() -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("nc-logbook-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn day_format() {
        assert!(valid_day("2026-12-04"));
        assert!(!valid_day("2026-12-4"));
        assert!(!valid_day("../etc/pas"));
        assert_eq!(day_of(now_ms()).len(), 10);
    }

    #[test]
    fn manual_entry_has_snapshot_and_miles() {
        let dir = tmp();
        let bus = Arc::new(Bus::new(Default::default()));
        let lb = Logbook::new(Some(&dir), bus.clone());
        let gps = Source::new("gps", 1);
        bus.publish(
            &gps,
            [
                ("nav.position", json!({"lat": 45.0, "lon": 13.0})),
                ("nav.sog", json!(3.0)),
            ],
        );
        lb.tick();
        bus.publish(
            &gps,
            [("nav.position", json!({"lat": 45.003, "lon": 13.0}))],
        );
        lb.tick();
        let v = lb
            .add("nota", Some("  vento in rinforzo  "), false)
            .unwrap();
        assert_eq!(v["text"], "vento in rinforzo");
        assert_eq!(v["lat"], 45.003);
        assert!((v["sog"].as_f64().unwrap() - 5.8).abs() < 0.01);
        assert!((v["nm"].as_f64().unwrap() - 0.18).abs() < 0.011);
        let e = lb.read_day(&day_of(now_ms()));
        assert_eq!(e.len(), 1);
        assert!(csv(&e).contains("\"vento in rinforzo\""));
        // la voce seguente parte da zero miglia
        assert!(lb.add("meteo", None, false).unwrap().get("nm").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gps_jump_is_not_distance() {
        let dir = tmp();
        let bus = Arc::new(Bus::new(Default::default()));
        let lb = Logbook::new(Some(&dir), bus.clone());
        let gps = Source::new("gps", 1);
        bus.publish(&gps, [("nav.position", json!({"lat": 45.0, "lon": 13.0}))]);
        lb.tick();
        bus.publish(&gps, [("nav.position", json!({"lat": 46.0, "lon": 13.0}))]);
        lb.tick();
        assert_eq!(lb.st.lock().unwrap().meters, 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
