//! Meteo nel Raspberry: una previsione per la zona della barca (vento, raffiche, temporali,
//! corrente e onde, ora per ora) scaricata da Open-Meteo appena c'è internet e tenuta su disco,
//! così tutti gli schermi vedono la stessa e in mare senza rete resta l'ultima, con la sua data.
//! In più un file GRIB aperto a mano (grib.rs), mostrato al posto della previsione scaricata.
//!
//! La griglia ha il formato della pagina Meteo (ui/js/meteo.js): `lats`, `lons` crescenti, `t0`
//! (secondi), `nt` ore, `dt` passo in secondi, `cells` riga per riga (prima latitudine, poi
//! longitudine) con vettori ora per ora: `wu`/`wv` vento in nodi verso est/nord (dove va l'aria),
//! `wg` raffiche, `cu`/`cv` corrente (nodi, dove va l'acqua), `wh` onde (m), `wc` codice del
//! tempo WMO, `cape` (J/kg), `pr` pioggia (mm/h). `at` = ora dello scarico (ms).
//!
//! Sono un aiuto alla pianificazione: non sostituiscono bollettini e carte ufficiali.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::bus::Bus;

const H: i64 = 3600;
/// Punti per lato della griglia scaricata (10 × 10 = 100 punti, una sola richiesta).
const N: usize = 10;
/// Giorni di previsione.
const DAYS: u32 = 4;
/// Una previsione più vecchia si riscarica (se c'è internet).
const STALE_MS: u64 = 3 * 3600 * 1000;
/// Mezza ampiezza della zona attorno alla barca, in gradi di latitudine (circa 90 miglia).
const AUTO_HALF_DEG: f64 = 1.5;

#[derive(Default)]
struct Store {
    dir: Option<PathBuf>,
    grid: Option<Arc<Value>>,
    grib: Option<Arc<Value>>,
    /// Previsione lungo l'ultima rotta pianificata (pagina Pianifica).
    plan: Option<Arc<Value>>,
    /// Ultimo tentativo di scarico: (ora ms, errore se è andato male).
    last_try: Option<(u64, Option<String>)>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static BUS: OnceLock<Arc<Bus>> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Store::default))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_json(p: &PathBuf) -> Option<Arc<Value>> {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v["cells"].is_array())
        .map(Arc::new)
}

pub fn init(data_dir: Option<&PathBuf>, bus: Arc<Bus>) {
    let dir = data_dir.map(|d| d.join("meteo"));
    if let Some(d) = &dir {
        let _ = std::fs::create_dir_all(d);
    }
    let grid = dir
        .as_ref()
        .and_then(|d| read_json(&d.join("previsione.json")));
    let grib = dir.as_ref().and_then(|d| read_json(&d.join("grib.json")));
    let plan = dir.as_ref().and_then(|d| read_json(&d.join("piano.json")));
    with(|s| {
        s.dir = dir;
        s.grid = grid;
        s.grib = grib;
        s.plan = plan;
    });
    let _ = BUS.set(bus);
}

fn save_file(name: &str, v: &Value) {
    if let Some(d) = with(|s| s.dir.clone()) {
        crate::bgwrite::write(d.join(name), v.to_string().into_bytes());
    }
}

fn remove_file(name: &str) {
    if let Some(d) = with(|s| s.dir.clone()) {
        let _ = std::fs::remove_file(d.join(name));
    }
}

/// Imposta la griglia scaricata (anche da uno schermo che ha internet suo).
fn set_grid(v: Value) -> Arc<Value> {
    let v = Arc::new(v);
    with(|s| s.grid = Some(v.clone()));
    save_file("previsione.json", &v);
    v
}

pub fn set_grib(v: Option<Value>) {
    match v {
        Some(v) => {
            save_file("grib.json", &v);
            with(|s| s.grib = Some(Arc::new(v)));
        }
        None => {
            with(|s| s.grib = None);
            remove_file("grib.json");
        }
    }
}

// ---------------------------------------------------------------- Open-Meteo

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub s: f64,
    pub n: f64,
    pub w: f64,
    pub e: f64,
}

impl Area {
    fn valid(&self) -> bool {
        self.s.is_finite()
            && self.n.is_finite()
            && self.w.is_finite()
            && self.e.is_finite()
            && self.s >= -85.0
            && self.n <= 85.0
            && self.s < self.n
            && self.w < self.e
            && self.w >= -540.0
            && self.e <= 540.0
            && self.n - self.s <= 30.0
            && self.e - self.w <= 40.0
    }
    fn around(lat: f64, lon: f64) -> Area {
        let k = lat.to_radians().cos().max(0.2);
        Area {
            s: lat - AUTO_HALF_DEG,
            n: lat + AUTO_HALF_DEG,
            w: lon - AUTO_HALF_DEG / k,
            e: lon + AUTO_HALF_DEG / k,
        }
    }
    /// Allargata per comprendere un punto (la barca), se non diventa troppo grande.
    fn with_point(self, lat: f64, lon: f64) -> Area {
        let m = 0.3;
        let a = Area {
            s: self.s.min(lat - m),
            n: self.n.max(lat + m),
            w: self.w.min(lon - m),
            e: self.e.max(lon + m),
        };
        if a.valid() && a.n - a.s <= 12.0 && a.e - a.w <= 16.0 {
            a
        } else {
            self
        }
    }
}

/// La griglia copre l'area (con le sue latitudini e longitudini).
fn covers(g: &Value, a: &Area) -> bool {
    let f = |k: &str, first: bool| {
        g[k].as_array()
            .and_then(|x| if first { x.first() } else { x.last() })
            .and_then(Value::as_f64)
    };
    match (
        f("lats", true),
        f("lats", false),
        f("lons", true),
        f("lons", false),
    ) {
        (Some(s), Some(n), Some(w), Some(e)) => s <= a.s && n >= a.n && w <= a.w && e >= a.e,
        _ => false,
    }
}

async fn curl_json(url: &str) -> Result<Value, String> {
    let out = tokio::process::Command::new("curl")
        .args([
            "-sS",
            "--fail-with-body",
            "--max-time",
            "40",
            "-A",
            "Navigate-Core",
            "--",
            url,
        ])
        .output()
        .await
        .map_err(|e| format!("curl: {e}"))?;
    let body: Option<Value> = serde_json::from_slice(&out.stdout).ok();
    if out.status.success() {
        return body.ok_or_else(|| "risposta non valida".to_string());
    }
    if let Some(r) = body.as_ref().and_then(|b| b["reason"].as_str()) {
        return Err(format!("Open-Meteo: {r}"));
    }
    Err(format!(
        "niente internet sul Raspberry ({})",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

fn to_kn(unit: Option<&str>, default: f64) -> f64 {
    match unit {
        Some("kn") => 1.0,
        Some("km/h") => 1.0 / 1.852,
        Some("m/s") => 1.0 / 0.514444,
        Some("mph") => 0.868976,
        _ => default,
    }
}

fn r(x: f64, k: f64) -> Value {
    json!((x * k).round() / k)
}

fn as_list(v: Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a,
        o => vec![o],
    }
}

/// Coordinate con tre decimali per l'URL di Open-Meteo.
fn ll(pts: &[(f64, f64)], days: u32) -> String {
    let lat: Vec<String> = pts.iter().map(|p| format!("{:.3}", p.0)).collect();
    let lon: Vec<String> = pts
        .iter()
        .map(|p| format!("{:.3}", wrap_lon(p.1)))
        .collect();
    format!(
        "?latitude={}&longitude={}&timeformat=unixtime&forecast_days={days}",
        lat.join(","),
        lon.join(",")
    )
}

fn wrap_lon(x: f64) -> f64 {
    (x + 540.0).rem_euclid(360.0) - 180.0
}

/// Converte le risposte di Open-Meteo (vento e mare) nelle celle della griglia.
pub fn cells_from(
    wind: &[Value],
    sea: &[Option<Value>],
) -> Result<(i64, usize, Vec<Value>), String> {
    let t0 = wind
        .first()
        .and_then(|w| w["hourly"]["time"][0].as_i64())
        .ok_or("previsione vuota")?;
    let nt = wind[0]["hourly"]["time"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let mut cells = Vec::with_capacity(wind.len());
    for (i, w) in wind.iter().enumerate() {
        let h = &w["hourly"];
        let wk = to_kn(w["hourly_units"]["wind_speed_10m"].as_str(), 1.0);
        let at = |k: &str, j: usize| h[k].get(j).and_then(Value::as_f64);
        let (mut wu, mut wv, mut wg, mut wc, mut cape, mut pr) =
            (vec![], vec![], vec![], vec![], vec![], vec![]);
        for k in 0..nt {
            match (at("wind_speed_10m", k), at("wind_direction_10m", k)) {
                (Some(sp), Some(d)) => {
                    // la direzione del vento è da dove viene: il vettore va dall'altra parte
                    wu.push(r(-sp * wk * d.to_radians().sin(), 10.0));
                    wv.push(r(-sp * wk * d.to_radians().cos(), 10.0));
                }
                _ => {
                    wu.push(Value::Null);
                    wv.push(Value::Null);
                }
            }
            wg.push(at("wind_gusts_10m", k).map_or(Value::Null, |g| r(g * wk, 10.0)));
            wc.push(at("weather_code", k).map_or(Value::Null, |c| json!(c.round() as i64)));
            cape.push(at("cape", k).map_or(Value::Null, |c| json!(c.round() as i64)));
            pr.push(at("precipitation", k).map_or(Value::Null, |p| r(p, 10.0)));
        }
        let mut c = json!({ "wu": wu, "wv": wv, "wg": wg, "cu": null, "cv": null, "wh": null, "wc": wc, "cape": cape, "pr": pr });
        if let Some(Some(m)) = sea.get(i) {
            let mh = &m["hourly"];
            if let Some(mt0) = mh["time"][0].as_i64() {
                let ck = to_kn(
                    m["hourly_units"]["ocean_current_velocity"].as_str(),
                    1.0 / 1.852,
                );
                let off = ((mt0 - t0) as f64 / H as f64).round() as i64;
                let mat = |k: &str, j: i64| {
                    if j < 0 {
                        None
                    } else {
                        mh[k].get(j as usize).and_then(Value::as_f64)
                    }
                };
                let (mut cu, mut cv, mut wh) = (vec![], vec![], vec![]);
                for k in 0..nt as i64 {
                    let j = k - off;
                    match (
                        mat("ocean_current_velocity", j),
                        mat("ocean_current_direction", j),
                    ) {
                        // la direzione della corrente è dove va
                        (Some(sp), Some(d)) => {
                            cu.push(r(sp * ck * d.to_radians().sin(), 100.0));
                            cv.push(r(sp * ck * d.to_radians().cos(), 100.0));
                        }
                        _ => {
                            cu.push(Value::Null);
                            cv.push(Value::Null);
                        }
                    }
                    wh.push(mat("wave_height", j).map_or(Value::Null, |x| r(x, 10.0)));
                }
                c["cu"] = json!(cu);
                c["cv"] = json!(cv);
                c["wh"] = json!(wh);
            }
        }
        cells.push(c);
    }
    Ok((t0, nt, cells))
}

/// Scarica la previsione per una griglia N × N sull'area.
async fn download(a: Area) -> Result<Value, String> {
    let lats: Vec<f64> = (0..N)
        .map(|i| a.s + (a.n - a.s) * i as f64 / (N - 1) as f64)
        .collect();
    let lons: Vec<f64> = (0..N)
        .map(|i| a.w + (a.e - a.w) * i as f64 / (N - 1) as f64)
        .collect();
    let pts: Vec<(f64, f64)> = lats
        .iter()
        .flat_map(|la| lons.iter().map(move |lo| (*la, *lo)))
        .collect();
    let (t0, nt, cells) = download_pts(&pts, DAYS).await?;
    let k = 1000.0;
    Ok(json!({
        "lats": lats.iter().map(|x| (x * k).round() / k).collect::<Vec<_>>(),
        "lons": lons.iter().map(|x| (x * k).round() / k).collect::<Vec<_>>(),
        "t0": t0, "nt": nt, "dt": H, "cells": cells, "at": now_ms(),
        "src": "open-meteo",
    }))
}

/// Previsione ora per ora per una lista di punti (vento e, a gruppi di 40, mare).
async fn download_pts(pts: &[(f64, f64)], days: u32) -> Result<(i64, usize, Vec<Value>), String> {
    let wind_url = format!(
        "https://api.open-meteo.com/v1/forecast{}&hourly=wind_speed_10m,wind_direction_10m,wind_gusts_10m,weather_code,cape,precipitation&wind_speed_unit=kn",
        ll(pts, days)
    );
    let wind = as_list(curl_json(&wind_url).await?);
    if wind.len() != pts.len() {
        return Err("previsione incompleta".into());
    }
    // Il mare a gruppi di 40 punti, ognuno provato due volte: un errore lascia senza
    // corrente solo quel gruppo.
    let mut sea: Vec<Option<Value>> = Vec::with_capacity(pts.len());
    for group in pts.chunks(40) {
        let url = format!(
            "https://marine-api.open-meteo.com/v1/marine{}&hourly=ocean_current_velocity,ocean_current_direction,wave_height",
            ll(group, days)
        );
        let got = match curl_json(&url).await {
            Ok(v) => Ok(v),
            Err(_) => curl_json(&url).await,
        };
        match got {
            Ok(v) => {
                let list = as_list(v);
                for k in 0..group.len() {
                    sea.push(list.get(k).cloned().filter(|x| x["hourly"].is_object()));
                }
            }
            Err(_) => sea.extend(std::iter::repeat_n(None, group.len())),
        }
    }
    cells_from(&wind, &sea)
}

/// Posizione vera della barca (non quella del simulatore).
fn boat_position() -> Option<(f64, f64)> {
    let e = BUS.get()?.get("nav.position")?;
    if now_ms().saturating_sub(e.ts) > 60_000
        || &*e.src == crate::sim::SOURCE_NAME
        || &*e.src == crate::routesim::SOURCE_NAME
    {
        return None;
    }
    let (lat, lon) = (e.value["lat"].as_f64()?, e.value["lon"].as_f64()?);
    (lat.abs() <= 85.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

async fn fetch_area(a: Area) -> Result<Arc<Value>, String> {
    let _g = BUSY.lock().await;
    let res = download(a).await;
    let now = now_ms();
    match res {
        Ok(v) => {
            with(|s| s.last_try = Some((now, None)));
            Ok(set_grid(v))
        }
        Err(e) => {
            with(|s| s.last_try = Some((now, Some(e.clone()))));
            Err(e)
        }
    }
}

/// Ogni 10 minuti: se la barca è fuori dalla previsione o questa ha più di 3 ore, la
/// riscarica (dopo un errore riprova fra 15 minuti).
pub fn spawn() {
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        loop {
            if let Some((lat, lon)) = boat_position() {
                let (grid, last) = with(|s| (s.grid.clone(), s.last_try.clone()));
                let now = now_ms();
                let here = Area {
                    s: lat - 0.2,
                    n: lat + 0.2,
                    w: lon - 0.2,
                    e: lon + 0.2,
                };
                let need = match &grid {
                    None => true,
                    Some(g) => {
                        let at = g["at"].as_u64().unwrap_or(0);
                        now.saturating_sub(at) > STALE_MS || !covers(g, &here)
                    }
                };
                let wait =
                    matches!(last, Some((t, Some(_))) if now.saturating_sub(t) < 15 * 60_000);
                if need && !wait {
                    // una zona chiesta da uno schermo che comprende ancora la barca si tiene
                    let area = grid
                        .as_ref()
                        .filter(|g| covers(g, &here))
                        .and_then(|g| area_of(g))
                        .unwrap_or_else(|| Area::around(lat, lon));
                    match fetch_area(area).await {
                        Ok(_) => tracing::info!("meteo: previsione scaricata"),
                        Err(e) => tracing::info!("meteo: {e}"),
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}

fn area_of(g: &Value) -> Option<Area> {
    let f = |k: &str, first: bool| {
        g[k].as_array()
            .and_then(|x| if first { x.first() } else { x.last() })
            .and_then(Value::as_f64)
    };
    Some(Area {
        s: f("lats", true)?,
        n: f("lats", false)?,
        w: f("lons", true)?,
        e: f("lons", false)?,
    })
}

// ---------------------------------------------------------------- API

fn grid_response(v: &Value) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        v.to_string(),
    )
        .into_response()
}

fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

fn summary(g: &Value) -> Value {
    let mut m = Map::new();
    for k in ["at", "t0", "nt", "dt", "src", "name", "model", "params"] {
        if !g[k].is_null() {
            m.insert(k.into(), g[k].clone());
        }
    }
    if let Some(a) = area_of(g) {
        m.insert(
            "area".into(),
            json!({ "s": a.s, "n": a.n, "w": a.w, "e": a.e }),
        );
    }
    Value::Object(m)
}

/// Stato: quale previsione c'è, di quando, e com'è andato l'ultimo scarico.
async fn status() -> Json<Value> {
    let (grid, grib, last) = with(|s| (s.grid.clone(), s.grib.clone(), s.last_try.clone()));
    Json(json!({
        "ok": true,
        "grid": grid.as_deref().map(summary),
        "grib": grib.as_deref().map(summary),
        "lastTry": last.map(|(t, e)| json!({ "at": t, "error": e })),
        "boat": boat_position().map(|(lat, lon)| json!({ "lat": lat, "lon": lon })),
    }))
}

/// La griglia: `?src=grib` quella del file GRIB, altrimenti quella scaricata.
async fn get_grid(Query(q): Query<HashMap<String, String>>) -> Response {
    let g = with(|s| {
        if q.get("src").map(String::as_str) == Some("grib") {
            s.grib.clone()
        } else {
            s.grid.clone()
        }
    });
    match g {
        Some(v) => grid_response(&v),
        None => err(StatusCode::NOT_FOUND, "nessuna previsione"),
    }
}

/// Uno schermo chiede la previsione per l'area della carta: se quella che c'è la copre ed è
/// fresca si dà quella, altrimenti si scarica (allargata per comprendere la barca).
async fn post_area(Json(b): Json<Value>) -> Response {
    let a = Area {
        s: b["s"].as_f64().unwrap_or(f64::NAN),
        n: b["n"].as_f64().unwrap_or(f64::NAN),
        w: b["w"].as_f64().unwrap_or(f64::NAN),
        e: b["e"].as_f64().unwrap_or(f64::NAN),
    };
    if !a.valid() {
        return err(StatusCode::BAD_REQUEST, "area non valida");
    }
    let force = b["force"].as_bool().unwrap_or(false);
    if !force
        && let Some(g) = with(|s| s.grid.clone())
        && covers(&g, &a)
        && now_ms().saturating_sub(g["at"].as_u64().unwrap_or(0)) < STALE_MS
    {
        return grid_response(&g);
    }
    let a = match boat_position() {
        Some((lat, lon)) => a.with_point(lat, lon),
        None => a,
    };
    match fetch_area(a).await {
        Ok(g) => grid_response(&g),
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

/// Uno schermo che ha internet suo (il Raspberry no) lascia al core la previsione scaricata.
async fn put_grid(Json(v): Json<Value>) -> Response {
    let ok = v["cells"]
        .as_array()
        .is_some_and(|c| !c.is_empty() && c.len() <= 4000)
        && v["lats"].is_array()
        && v["lons"].is_array()
        && v["t0"].is_i64()
        && v["nt"].is_u64();
    if !ok {
        return err(StatusCode::BAD_REQUEST, "previsione non valida");
    }
    let newer = with(|s| s.grid.as_ref().map_or(0, |g| g["at"].as_u64().unwrap_or(0)));
    if v["at"].as_u64().unwrap_or(0) <= newer {
        return Json(json!({ "ok": true, "kept": "la previsione del Raspberry è più recente" }))
            .into_response();
    }
    let mut v = v;
    v["src"] = json!("open-meteo");
    v["dt"] = json!(v["dt"].as_i64().unwrap_or(H));
    set_grid(v);
    Json(json!({ "ok": true })).into_response()
}

async fn post_grib(Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let name: String = q
        .get("name")
        .map(|n| n.chars().filter(|c| !c.is_control()).take(80).collect())
        .unwrap_or_else(|| "file GRIB".into());
    let res = tokio::task::spawn_blocking(move || crate::grib::to_grid(&body)).await;
    match res {
        Ok(Ok(mut g)) => {
            g["name"] = json!(name);
            g["at"] = json!(now_ms());
            let s = summary(&g);
            set_grib(Some(g));
            Json(json!({ "ok": true, "grib": s })).into_response()
        }
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, e),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "errore nella lettura del GRIB",
        ),
    }
}

/// Previsione lungo una rotta (pagina Pianifica): i punti attorno alla rotta, scaricati dal
/// Raspberry e tenuti per tutti gli schermi. Si può anche lasciare quella scaricata da uno schermo.
async fn post_points(Json(b): Json<Value>) -> Response {
    let key: String = b["key"].as_str().unwrap_or("").chars().take(4000).collect();
    let Some(list) = b["pts"]
        .as_array()
        .filter(|l| !l.is_empty() && l.len() <= 600)
    else {
        return err(StatusCode::BAD_REQUEST, "punti non validi");
    };
    let samples: Vec<Value> = list
        .iter()
        .filter_map(|p| {
            let (lat, lon) = (p["lat"].as_f64()?, p["lon"].as_f64()?);
            (lat.abs() <= 85.0 && lon.abs() <= 540.0)
                .then(|| json!({ "lat": lat, "lon": lon, "leg": p["leg"] }))
        })
        .collect();
    if samples.len() != list.len() {
        return err(StatusCode::BAD_REQUEST, "punti non validi");
    }
    let days = b["days"].as_u64().unwrap_or(7).clamp(1, 16) as u32;
    let pts: Vec<(f64, f64)> = samples
        .iter()
        .map(|p| {
            (
                p["lat"].as_f64().unwrap_or(0.0),
                p["lon"].as_f64().unwrap_or(0.0),
            )
        })
        .collect();
    let res = {
        let _g = BUSY.lock().await;
        download_pts(&pts, days).await
    };
    match res {
        Ok((t0, nt, cells)) => {
            let v = json!({
                "key": key, "samples": samples, "t0": t0, "nt": nt, "dt": H,
                "cells": cells, "at": now_ms(), "src": "open-meteo",
            });
            save_file("piano.json", &v);
            let r = grid_response(&v);
            with(|s| s.plan = Some(Arc::new(v)));
            r
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

async fn get_points() -> Response {
    match with(|s| s.plan.clone()) {
        Some(v) => grid_response(&v),
        None => err(StatusCode::NOT_FOUND, "nessuna previsione lungo una rotta"),
    }
}

async fn put_points(Json(v): Json<Value>) -> Response {
    let ok = v["cells"]
        .as_array()
        .is_some_and(|c| !c.is_empty() && c.len() <= 600)
        && v["samples"].as_array().map(Vec::len) == v["cells"].as_array().map(Vec::len)
        && v["t0"].is_i64()
        && v["key"].is_string();
    if !ok {
        return err(StatusCode::BAD_REQUEST, "previsione non valida");
    }
    save_file("piano.json", &v);
    with(|s| s.plan = Some(Arc::new(v)));
    Json(json!({ "ok": true })).into_response()
}

async fn delete_grib() -> Json<Value> {
    set_grib(None);
    Json(json!({ "ok": true }))
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/meteo", routing::get(status))
        .route("/api/v1/meteo/grid", routing::get(get_grid).put(put_grid))
        .route("/api/v1/meteo/area", routing::post(post_area))
        .route(
            "/api/v1/meteo/points",
            routing::get(get_points).post(post_points).put(put_points),
        )
        .route(
            "/api/v1/meteo/grib",
            routing::post(post_grib).delete(delete_grib),
        )
        .layer(DefaultBodyLimit::max(40 * 1024 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_from_open_meteo() {
        let wind = vec![json!({
            "hourly_units": { "wind_speed_10m": "kn" },
            "hourly": { "time": [1000 * 3600, 1001 * 3600],
                "wind_speed_10m": [10.0, null], "wind_direction_10m": [90.0, 0.0],
                "wind_gusts_10m": [15.0, 16.0], "weather_code": [95, 1], "cape": [10.4, 0], "precipitation": [0.25, 0] }
        })];
        let sea = vec![Some(json!({
            "hourly_units": { "ocean_current_velocity": "km/h" },
            "hourly": { "time": [1001 * 3600], "ocean_current_velocity": [1.852], "ocean_current_direction": [0.0], "wave_height": [0.84] }
        }))];
        let (t0, nt, cells) = cells_from(&wind, &sea).unwrap();
        assert_eq!((t0, nt), (1000 * 3600, 2));
        let c = &cells[0];
        // vento da est: l'aria va verso ovest
        assert_eq!(c["wu"][0], json!(-10.0));
        assert_eq!(c["wv"][0], json!(-0.0));
        assert!(c["wu"][1].is_null());
        assert_eq!(c["wc"][0], json!(95));
        // il mare parte un'ora dopo: la prima ora manca
        assert!(c["cu"][0].is_null());
        assert_eq!(c["cv"][1], json!(1.0));
        assert_eq!(c["wh"][1], json!(0.8));
    }

    #[test]
    fn areas() {
        let a = Area::around(43.0, 10.0);
        assert!(a.valid());
        let g = json!({ "lats": [a.s, a.n], "lons": [a.w, a.e], "cells": [] });
        assert!(covers(
            &g,
            &Area {
                s: 42.9,
                n: 43.1,
                w: 9.9,
                e: 10.1
            }
        ));
        assert!(!covers(
            &g,
            &Area {
                s: 44.9,
                n: 45.1,
                w: 9.9,
                e: 10.1
            }
        ));
        let b = Area {
            s: 42.0,
            n: 43.0,
            w: 9.0,
            e: 10.0,
        }
        .with_point(44.0, 11.0);
        assert!(b.n > 44.0 && b.e > 11.0);
        // troppo lontana: resta l'area chiesta
        let c = Area {
            s: 42.0,
            n: 43.0,
            w: 9.0,
            e: 10.0,
        }
        .with_point(60.0, 11.0);
        assert_eq!(c.n, 43.0);
        assert_eq!(wrap_lon(190.0), -170.0);
    }
}
