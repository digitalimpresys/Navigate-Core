//! Riconoscimento oggetti delle telecamere e registrazioni per addestrare un modello nostro.
//!
//! Il riconoscimento lo fa un servizio a parte, `navigate-vision` (in Python, con l'acceleratore
//! Hailo: `vision/`), così il core non dipende dal software dell'Hailo e il riconoscimento può
//! stare anche su un'altra macchina. Il servizio:
//! - chiede al core le telecamere da guardare: `GET /api/v1/vision/cameras`;
//! - legge le loro immagini dal core (`/api/v1/cameras/{id}/live`), senza password;
//! - rimanda gli oggetti trovati: `POST /api/v1/cameras/{id}/objects` e il suo stato con
//!   `POST /api/v1/vision/status`. Queste due chiamate si accettano solo dal Raspberry stesso.
//!
//! La pagina legge `GET /api/v1/cameras/{id}/objects` e disegna i riquadri sopra il video.
//! È un aiuto a vedere, non un sistema di sicurezza.
//!
//! Registrazioni: `POST /api/v1/cameras/{id}/record {on}` salva un fotogramma al secondo in
//! `<dati>/recordings/<telecamera>-<data>-<ora>/` (al massimo un'ora, e si ferma se restano meno
//! di 500 MB). `GET /api/v1/recordings`, `GET /api/v1/recordings/{nome}.zip` (i JPEG così come sono,
//! da etichettare: vedi `training/README.md`), `DELETE /api/v1/recordings/{nome}`.

use crate::cameras::{Cam, all, find, subscribe};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path as UrlPath};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const REC_EVERY: Duration = Duration::from_secs(1);
const REC_MAX_FRAMES: u32 = 3600;
const REC_MIN_FREE: u64 = 500 << 20;
/// Oltre questo tempo senza notizie il servizio di riconoscimento si considera fermo.
const VISION_STALE: Duration = Duration::from_secs(15);
/// Senza "anche a finestra chiusa" il riconoscimento resta acceso fino a questo tempo dopo
/// l'ultima volta che una pagina ha chiesto i riquadri della telecamera.
const VIEW_HOLD: Duration = Duration::from_secs(20);

static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

pub fn init(data_dir: Option<&PathBuf>) {
    let _ = DIR.set(data_dir.map(|d| d.join("recordings")));
}

fn rec_dir() -> Option<PathBuf> {
    DIR.get().cloned().flatten()
}

#[derive(Default)]
struct St {
    /// Per telecamera: (quando, oggetti e dati del servizio).
    objects: HashMap<String, (Instant, Value)>,
    /// Ultimo stato del servizio di riconoscimento.
    vision: Option<(Instant, Value)>,
    /// Registrazioni in corso, per telecamera.
    rec: HashMap<String, Rec>,
    /// Ultima volta che una pagina ha chiesto i riquadri, per telecamera.
    viewed: HashMap<String, Instant>,
}

#[derive(Clone)]
struct Rec {
    name: String,
    frames: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

static ST: Mutex<Option<St>> = Mutex::new(None);

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    let mut g = ST.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(St::default))
}

fn local_from_loopback(addr: &SocketAddr) -> bool {
    let ip = addr.ip();
    ip.is_loopback()
        || matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()))
}

fn err(code: StatusCode, e: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": e }))).into_response()
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/vision/cameras", get(vision_cameras))
        .route("/api/v1/vision/status", post(vision_status))
        .route(
            "/api/v1/cameras/{id}/objects",
            get(objects_get).post(objects_post),
        )
        .route("/api/v1/cameras/{id}/record", post(record))
        .route("/api/v1/recordings", get(recordings))
        .route("/api/v1/recordings/{name}", get(download).delete(remove))
}

// ---------------------------------------------------------------- riconoscimento

/// Telecamere da guardare: con il riconoscimento acceso e, se non va "anche a finestra
/// chiusa", solo se una pagina le sta mostrando.
fn wanted(c: &Cam, viewed: &HashMap<String, Instant>) -> bool {
    crate::hardware::vision_allowed()
        && c.detect
        && (c.detect_always || viewed.get(&c.id).is_some_and(|t| t.elapsed() < VIEW_HOLD))
}

async fn vision_cameras() -> Json<Value> {
    let viewed = st(|s| s.viewed.clone());
    let l: Vec<Value> = all()
        .into_iter()
        .filter(|c| wanted(c, &viewed))
        .map(|c| json!({ "id": c.id, "name": c.name }))
        .collect();
    Json(json!({ "cameras": l }))
}

async fn vision_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(b): Json<Value>,
) -> Response {
    if !local_from_loopback(&addr) {
        return err(StatusCode::FORBIDDEN, "solo dal Raspberry");
    }
    st(|s| s.vision = Some((Instant::now(), b)));
    Json(json!({ "ok": true })).into_response()
}

async fn objects_post(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Response {
    if !local_from_loopback(&addr) {
        return err(StatusCode::FORBIDDEN, "solo dal Raspberry");
    }
    if find(&id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // solo quello che serve alla pagina, e non troppo
    let objs: Vec<Value> = b["objects"]
        .as_array()
        .map(|a| {
            a.iter()
                .take(50)
                .filter_map(|o| {
                    let bx: Vec<f64> = o["box"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_f64)
                        .collect();
                    (bx.len() == 4 && bx.iter().all(|v| v.is_finite())).then(|| {
                        let s = |k: &str| {
                            o[k].as_str()
                                .unwrap_or("")
                                .chars()
                                .take(30)
                                .collect::<String>()
                        };
                        json!({
                            "label": s("label"), "name": s("name"),
                            "score": o["score"].as_f64().unwrap_or(0.0),
                            "important": o["important"].as_bool().unwrap_or(false),
                            "box": bx.iter().map(|v| v.clamp(0.0, 1.0)).collect::<Vec<_>>(),
                        })
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let v = json!({
        "objects": objs,
        "fps": b["fps"].as_f64(),
        "model": b["model"].as_str().unwrap_or("").chars().take(60).collect::<String>(),
    });
    st(|s| s.objects.insert(id, (Instant::now(), v)));
    Json(json!({ "ok": true })).into_response()
}

async fn objects_get(UrlPath(id): UrlPath<String>) -> Response {
    let Some(c) = find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (vision, last) = st(|s| {
        s.viewed.insert(id.clone(), Instant::now());
        (
            s.vision
                .as_ref()
                .filter(|(t, _)| t.elapsed() < VISION_STALE)
                .map(|(_, v)| v.clone()),
            s.objects.get(&id).map(|(t, v)| (t.elapsed(), v.clone())),
        )
    });
    // riquadri vecchi di più di 2 s non si mostrano: l'oggetto può essersi spostato
    let fresh = last
        .as_ref()
        .filter(|(age, _)| *age < Duration::from_secs(2));
    Json(json!({
        "ok": true,
        "detect": c.detect,
        "vision": vision.is_some(),
        "hailo": vision.as_ref().map(|v| v["hailo"].as_bool().unwrap_or(false)),
        "error": vision.as_ref().and_then(|v| v["error"].as_str().map(String::from)),
        "model": fresh.map(|(_, v)| v["model"].clone()),
        "fps": fresh.map(|(_, v)| v["fps"].clone()),
        "age_ms": last.as_ref().map(|(a, _)| a.as_millis() as u64),
        "objects": fresh.map(|(_, v)| v["objects"].clone()).unwrap_or(json!([])),
    }))
    .into_response()
}

// ---------------------------------------------------------------- registrazioni

/// Ultimo stato mandato dal servizio di riconoscimento e da quanti secondi (per Stato del sistema).
pub fn vision_report() -> Option<(u64, Value)> {
    st(|s| {
        s.vision
            .as_ref()
            .map(|(t, v)| (t.elapsed().as_secs(), v.clone()))
    })
}

pub fn recording_of(id: &str) -> Option<Value> {
    st(|s| {
        s.rec
            .get(id)
            .map(|r| json!({ "name": r.name, "frames": r.frames.load(Ordering::Relaxed) }))
    })
}

/// "20261204-161500" con l'ora del Raspberry.
fn stamp() -> String {
    let t = (crate::bus::now_ms() / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r scrive solo in `tm`, che è nostro.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return format!("{t}");
    }
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn free_bytes(p: &Path) -> u64 {
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) else {
        return u64::MAX;
    };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: statvfs scrive solo in `s`, che è nostro; il percorso è una stringa C valida.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return u64::MAX;
    }
    s.f_bavail as u64 * s.f_frsize as u64
}

async fn record(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Response {
    let Some(c) = find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let on = b["on"].as_bool().unwrap_or(false);
    if !on {
        if let Some(r) = st(|s| s.rec.remove(&id)) {
            r.stop.store(true, Ordering::Relaxed);
        }
        return Json(json!({ "ok": true, "recording": null })).into_response();
    }
    if let Some(r) = recording_of(&id) {
        return Json(json!({ "ok": true, "recording": r })).into_response();
    }
    let Some(dir) = rec_dir() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "nessuna cartella dati: le registrazioni non si possono salvare",
        );
    };
    let name = format!("{}-{}", c.id, stamp());
    let folder = dir.join(&name);
    if let Err(e) = std::fs::create_dir_all(&folder) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("cartella non creata: {e}"),
        );
    }
    if free_bytes(&dir) < REC_MIN_FREE {
        let _ = std::fs::remove_dir(&folder);
        return err(
            StatusCode::INSUFFICIENT_STORAGE,
            "meno di 500 MB liberi sul Raspberry",
        );
    }
    let r = Rec {
        name: name.clone(),
        frames: Arc::new(AtomicU32::new(0)),
        stop: Arc::new(AtomicBool::new(false)),
    };
    st(|s| s.rec.insert(id.clone(), r.clone()));
    tokio::spawn(rec_task(c, folder, r));
    Json(json!({ "ok": true, "recording": { "name": name, "frames": 0 } })).into_response()
}

async fn rec_task(c: Cam, folder: PathBuf, r: Rec) {
    let mut rx = subscribe(&c);
    let mut tick = tokio::time::interval(REC_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: Option<Arc<Bytes>> = None;
    while !r.stop.load(Ordering::Relaxed) {
        tick.tick().await;
        // il fotogramma più nuovo; uguale al precedente (video fermo) non si salva
        let f = rx.borrow_and_update().clone();
        let Some(f) = f.filter(|f| last.as_ref().is_none_or(|l| !Arc::ptr_eq(l, f))) else {
            continue;
        };
        let n = r.frames.load(Ordering::Relaxed) + 1;
        if n > REC_MAX_FRAMES || free_bytes(&folder) < REC_MIN_FREE {
            break;
        }
        let path = folder.join(format!("{}-{n:05}.jpg", r.name));
        let data = f.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || std::fs::write(path, &data[..])).await,
            Ok(Ok(()))
        ) {
            break;
        }
        r.frames.store(n, Ordering::Relaxed);
        last = Some(f);
    }
    st(|s| {
        if s.rec.get(&c.id).is_some_and(|x| x.name == r.name) {
            s.rec.remove(&c.id);
        }
    });
    tracing::info!(
        "registrazione {} chiusa: {} fotogrammi",
        r.name,
        r.frames.load(Ordering::Relaxed)
    );
}

/// Nome di una registrazione: solo quelli che facciamo noi (id telecamera, cifre, "-").
fn rec_path(name: &str) -> Option<PathBuf> {
    let ok = !name.is_empty()
        && name.len() <= 60
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let p = rec_dir()?.join(name);
    (ok && p.is_dir()).then_some(p)
}

fn jpgs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

async fn recordings() -> Json<Value> {
    let active: Vec<String> = st(|s| s.rec.values().map(|r| r.name.clone()).collect());
    let list = tokio::task::spawn_blocking(move || {
        let Some(dir) = rec_dir() else { return vec![] };
        let mut out: Vec<Value> = std::fs::read_dir(&dir)
            .map(|r| {
                r.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| {
                        let name = e.file_name().to_string_lossy().to_string();
                        let files = jpgs(&e.path());
                        let size: u64 = files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
                        json!({ "name": name, "frames": files.len(), "mb": (size as f64 / 1e5).round() / 10.0,
                                "recording": active.contains(&name) })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| b["name"].as_str().cmp(&a["name"].as_str()));
        out
    })
    .await
    .unwrap_or_default();
    Json(
        json!({ "recordings": list, "free_mb": rec_dir().map(|d| free_bytes(d.parent().unwrap_or(&d)) >> 20) }),
    )
}

async fn remove(UrlPath(name): UrlPath<String>) -> Response {
    let Some(p) = rec_path(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if st(|s| s.rec.values().any(|r| r.name == name)) {
        return err(StatusCode::CONFLICT, "prima ferma la registrazione");
    }
    match tokio::task::spawn_blocking(move || std::fs::remove_dir_all(p)).await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        _ => err(StatusCode::INTERNAL_SERVER_ERROR, "non cancellata"),
    }
}

// ---------------------------------------------------------------- zip (file JPEG così come sono)

fn le16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn le32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Intestazione locale di un file "stored" (senza compressione: i JPEG lo sono già).
pub fn zip_local(name: &str, crc: u32, size: u32) -> Vec<u8> {
    let mut h = vec![];
    le32(&mut h, 0x04034b50);
    for x in [20u16, 0x0800, 0, 0, 0x21] {
        le16(&mut h, x); // versione, UTF-8, stored, ora 00:00, data 1980-01-01
    }
    le32(&mut h, crc);
    le32(&mut h, size);
    le32(&mut h, size);
    le16(&mut h, name.len() as u16);
    le16(&mut h, 0);
    h.extend_from_slice(name.as_bytes());
    h
}

/// Indice finale: (nome, crc, dimensione, posizione dell'intestazione locale).
pub fn zip_end(entries: &[(String, u32, u32, u32)], at: u32) -> Vec<u8> {
    let mut c = vec![];
    for (name, crc, size, off) in entries {
        le32(&mut c, 0x02014b50);
        for x in [20u16, 20, 0x0800, 0, 0, 0x21] {
            le16(&mut c, x);
        }
        le32(&mut c, *crc);
        le32(&mut c, *size);
        le32(&mut c, *size);
        le16(&mut c, name.len() as u16);
        for x in [0u16, 0, 0, 0] {
            le16(&mut c, x);
        }
        le32(&mut c, 0);
        le32(&mut c, *off);
        c.extend_from_slice(name.as_bytes());
    }
    let len = c.len() as u32;
    le32(&mut c, 0x06054b50);
    for x in [0u16, 0, entries.len() as u16, entries.len() as u16] {
        le16(&mut c, x);
    }
    le32(&mut c, len);
    le32(&mut c, at);
    le16(&mut c, 0);
    c
}

async fn download(UrlPath(name): UrlPath<String>) -> Response {
    let Some(base) = name.strip_suffix(".zip").map(String::from) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(dir) = rec_path(&base) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let b2 = base.clone();
    // scritto mentre si manda: una registrazione di un'ora non sta in memoria
    tokio::task::spawn_blocking(move || {
        let (mut at, mut entries) = (0u32, vec![]);
        for f in jpgs(&dir).into_iter().take(65000) {
            let Ok(data) = std::fs::read(&f) else {
                continue;
            };
            let fname = format!(
                "{b2}/{}",
                f.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            );
            let mut crc = flate2::Crc::new();
            crc.update(&data);
            let mut part = zip_local(&fname, crc.sum(), data.len() as u32);
            let hl = part.len() as u32;
            part.extend_from_slice(&data);
            entries.push((fname, crc.sum(), data.len() as u32, at));
            at = at.saturating_add(hl + data.len() as u32);
            if tx.blocking_send(Ok(Bytes::from(part))).is_err() {
                return;
            }
        }
        let _ = tx.blocking_send(Ok(Bytes::from(zip_end(&entries, at))));
    });
    (
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"navigate-{base}.zip\""),
            ),
        ],
        Body::from_stream(tokio_stream_from(rx)),
    )
        .into_response()
}

fn tokio_stream_from(
    rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn zip_readable() {
        // uno zip di due file, letto da un lettore vero (quello di flate2 non c'è: lo controlla
        // `unzip -t` se presente, altrimenti si guarda la struttura)
        let files = [
            ("r/a.jpg", b"ciao".to_vec()),
            ("r/b.jpg", vec![0xFF, 0xD8, 1, 2, 0xFF, 0xD9]),
        ];
        let (mut out, mut entries) = (vec![], vec![]);
        for (n, d) in &files {
            let mut c = flate2::Crc::new();
            c.update(d);
            entries.push((n.to_string(), c.sum(), d.len() as u32, out.len() as u32));
            out.extend(zip_local(n, c.sum(), d.len() as u32));
            out.extend_from_slice(d);
        }
        let at = out.len() as u32;
        out.extend(zip_end(&entries, at));
        assert_eq!(&out[..4], b"PK\x03\x04");
        assert_eq!(
            u32::from_le_bytes(out[out.len() - 6..out.len() - 2].try_into().unwrap()),
            at
        );
        let p = std::env::temp_dir().join(format!("navigate-zip-{}.zip", std::process::id()));
        std::fs::write(&p, &out).unwrap();
        if let Ok(o) = std::process::Command::new("unzip")
            .arg("-t")
            .arg(&p)
            .output()
        {
            let mut s = String::new();
            o.stdout.as_slice().read_to_string(&mut s).unwrap();
            assert!(o.status.success(), "{s}");
            assert!(s.contains("No errors"), "{s}");
        }
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn names() {
        let _ = DIR.set(Some(std::env::temp_dir().join("navigate-rec-test")));
        assert!(rec_path("../etc").is_none());
        assert!(rec_path("prua-20261204-160000/../x").is_none());
        assert_eq!(stamp().len(), 15);
    }
}
