//! Telecamere IP (per esempio le Tapo): il core legge il video RTSP con `ffmpeg` e lo manda agli
//! schermi come MJPEG (`multipart/x-mixed-replace`), che ogni browser mostra con un semplice
//! `<img>`. Niente cloud e niente app del costruttore: basta l'"account telecamera" locale.
//!
//! Le telecamere si scelgono nel Setup → Telecamere (sezione "cameras" di setup.json: id, nome,
//! indirizzo, porta, qualità). Utente e password stanno a parte in "cameraLogins", li scrive
//! solo l'amministratore e nessuna chiamata li restituisce.
//!
//! Un solo ffmpeg per telecamera, condiviso da tutti gli schermi che la guardano: parte quando
//! il primo schermo la apre e si ferma 15 s dopo che l'ultimo l'ha chiusa.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Path as UrlPath;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::watch;

/// Una telecamera come la descrive il Setup.
#[derive(Clone, Debug, PartialEq)]
pub struct Cam {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// "low" (stream2 delle Tapo, leggero) o "high" (stream1, piena risoluzione).
    pub quality: String,
    /// Percorso RTSP per telecamere non Tapo (vuoto = /stream1 o /stream2).
    pub path: String,
    /// Ha il brandeggio (comandi ONVIF, vedi `camptz`).
    pub ptz: bool,
    /// Dove guarda a brandeggio al centro, in gradi dalla prua (0 prua, 90 dritta, 180 poppa).
    pub mount: f64,
    /// Porta ONVIF (Tapo: 2020).
    pub onvif_port: u16,
    /// Riconoscimento oggetti acceso (servizio navigate-vision, vedi `camvision`).
    pub detect: bool,
    /// Riconoscimento anche a finestra chiusa ("detectAlways"). Senza, il servizio guarda la
    /// telecamera solo mentre una pagina la mostra: meno carico sul Wi-Fi e sul Raspberry.
    pub detect_always: bool,
    /// Escursione del brandeggio in gradi rispetto all'installazione (Tapo: da −180 a +180;
    /// la Prua di Gianni da −270 a +90). ONVIF x = −1 è `pan_min`, x = +1 è `pan_max`.
    pub pan_min: f64,
    pub pan_max: f64,
    /// Si gira da sola verso la direzione dell'allarme in corso (vedi `camalarm`).
    pub auto_alarm: bool,
    /// Taratura ("Questa è la prua" nel Setup): posizione ONVIF in cui la telecamera guarda
    /// nella direzione di installazione, con l'orizzonte a metà immagine.
    pub bow_x: Option<f64>,
    pub horizon_y: Option<f64>,
    /// la x ONVIF cresce verso sinistra ("panReverse")
    pub pan_reverse: bool,
}

pub(crate) type Frame = Option<Arc<Bytes>>;

struct Worker {
    cam: Cam,
    tx: watch::Sender<Frame>,
    last_error: Arc<Mutex<String>>,
    started: Instant,
    stop: Arc<AtomicBool>,
}

static WORKERS: Mutex<Option<HashMap<String, Worker>>> = Mutex::new(None);
static FFMPEG: OnceLock<bool> = OnceLock::new();

fn workers<R>(f: impl FnOnce(&mut HashMap<String, Worker>) -> R) -> R {
    let mut g = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

pub(crate) fn ffmpeg_ok() -> bool {
    *FFMPEG.get_or_init(|| {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// id: lettere minuscole, cifre e "-", al massimo 24.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 24
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Indirizzo: nome o IP, senza spazi né caratteri che cambierebbero l'URL.
pub fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 64
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

pub fn parse(section: &Value) -> Vec<Cam> {
    section
        .get("list")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let id = c["id"].as_str()?.to_string();
                    let host = c["host"].as_str()?.trim().to_string();
                    if !valid_id(&id) || !valid_host(&host) {
                        return None;
                    }
                    let path = c["path"].as_str().unwrap_or("").trim().to_string();
                    let path_ok = path.is_empty()
                        || (path.starts_with('/')
                            && path.len() <= 120
                            && path.bytes().all(|b| b.is_ascii_graphic() && b != b'@'));
                    Some(Cam {
                        name: c["name"].as_str().unwrap_or(&id).chars().take(30).collect(),
                        id,
                        host,
                        port: c["port"]
                            .as_u64()
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|p| *p > 0)
                            .unwrap_or(554),
                        quality: if c["quality"] == "high" {
                            "high"
                        } else {
                            "low"
                        }
                        .into(),
                        path: if path_ok { path } else { String::new() },
                        ptz: c["ptz"].as_bool().unwrap_or(false),
                        mount: c["mount"]
                            .as_f64()
                            .filter(|m| m.is_finite())
                            .map(|m| m.rem_euclid(360.0))
                            .unwrap_or(0.0),
                        onvif_port: c["onvifPort"]
                            .as_u64()
                            .and_then(|p| u16::try_from(p).ok())
                            .filter(|p| *p > 0)
                            .unwrap_or(2020),
                        detect: c["detect"].as_bool().unwrap_or(false),
                        detect_always: c["detectAlways"].as_bool().unwrap_or(false),
                        pan_min: deg(&c["panMin"], -180.0),
                        pan_max: deg(&c["panMax"], 180.0),
                        auto_alarm: c["autoAlarm"].as_bool().unwrap_or(false),
                        bow_x: c["bowX"]
                            .as_f64()
                            .filter(|x| x.is_finite() && x.abs() <= 1.0),
                        horizon_y: c["horizonY"]
                            .as_f64()
                            .filter(|y| y.is_finite() && y.abs() <= 1.0),
                        pan_reverse: c["panReverse"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn deg(v: &Value, def: f64) -> f64 {
    v.as_f64()
        .filter(|x| x.is_finite() && x.abs() <= 720.0)
        .unwrap_or(def)
}

fn cams() -> Vec<Cam> {
    // Setup → Configurazione → Telecamere "No": nessuna telecamera si apre.
    if !crate::hardware::cameras_allowed() {
        return Vec::new();
    }
    parse(&crate::setup::section("cameras"))
}

/// Caratteri permessi così come sono nella parte utente:password di un URL.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub fn rtsp_url(c: &Cam, login: Option<(String, String)>) -> String {
    let auth = login
        .filter(|(u, _)| !u.is_empty())
        .map(|(u, p)| format!("{}:{}@", enc(&u), enc(&p)))
        .unwrap_or_default();
    let path = if !c.path.is_empty() {
        c.path.clone()
    } else if c.quality == "high" {
        "/stream1".into()
    } else {
        "/stream2".into()
    };
    format!("rtsp://{auth}{}:{}{path}", c.host, c.port)
}

/// L'indirizzo da dare a ffmpeg. Con utente e password passa dal ponte locale (`rtspauth`): la
/// password non va negli argomenti del processo, leggibili con `ps` da ogni utente del Raspberry.
pub(crate) async fn input_url(c: &Cam, last_error: &Arc<Mutex<String>>) -> Result<String, String> {
    match crate::setup::camera_login(&c.id).filter(|(u, _)| !u.is_empty()) {
        Some((user, pass)) => {
            let le = last_error.clone();
            let on_err = move |e: String| *le.lock().unwrap_or_else(|p| p.into_inner()) = e;
            crate::rtspauth::start(c.host.clone(), c.port, user, pass, on_err)
                .await
                .map(|lport| {
                    rtsp_url(
                        &Cam {
                            host: "127.0.0.1".into(),
                            port: lport,
                            ..c.clone()
                        },
                        None,
                    )
                })
                .map_err(|e| format!("ponte verso la telecamera non aperto: {e}"))
        }
        None => Ok(rtsp_url(c, None)),
    }
}

/// Spezza il flusso di ffmpeg (JPEG uno dopo l'altro) in immagini intere.
pub fn split_jpegs(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(start) = buf.windows(2).position(|w| w == [0xFF, 0xD8]) else {
            buf.clear();
            break;
        };
        let Some(end) = buf[start + 2..]
            .windows(2)
            .position(|w| w == [0xFF, 0xD9])
            .map(|e| start + 2 + e + 2)
        else {
            buf.drain(..start);
            break;
        };
        out.push(buf[start..end].to_vec());
        buf.drain(..end);
    }
    // un'immagine rotta senza fine non deve far crescere il buffer senza limite
    if buf.len() > 8 << 20 {
        buf.clear();
    }
    out
}

/// Il canale delle immagini di una telecamera: avvia ffmpeg se non sta già girando.
pub(crate) fn subscribe(c: &Cam) -> watch::Receiver<Frame> {
    workers(|w| {
        if let Some(x) = w.get(&c.id).filter(|x| x.cam == *c) {
            return x.tx.subscribe();
        }
        let (tx, rx) = watch::channel(None);
        let last_error = Arc::new(Mutex::new(String::new()));
        let stop = Arc::new(AtomicBool::new(false));
        w.insert(
            c.id.clone(),
            Worker {
                cam: c.clone(),
                tx: tx.clone(),
                last_error: last_error.clone(),
                started: Instant::now(),
                stop: stop.clone(),
            },
        );
        tokio::spawn(run(c.clone(), tx, last_error, stop));
        rx
    })
}

async fn run(
    c: Cam,
    tx: watch::Sender<Frame>,
    last_error: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
) {
    let set_err = |e: &str| *last_error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
    let mut idle_since: Option<Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if !ffmpeg_ok() {
            set_err("ffmpeg non è installato sul Raspberry");
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        // Con utente e password, ffmpeg passa dal ponte locale: la password non va negli argomenti
        // del processo (leggibili con `ps` da ogni utente del Raspberry).
        let url = match input_url(&c, &last_error).await {
            Ok(u) => u,
            Err(e) => {
                set_err(&e);
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        let fps = if c.quality == "high" { "10" } else { "8" };
        let child = tokio::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(["-rtsp_transport", "tcp", "-timeout", "8000000", "-i"])
            .arg(&url)
            .args(["-an", "-vf", &format!("fps={fps}"), "-c:v", "mjpeg"])
            .args(["-q:v", "6", "-f", "image2pipe", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(ch) => ch,
            Err(e) => {
                set_err(&format!("ffmpeg non parte: {e}"));
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        if let Some(err) = child.stderr.take() {
            let le = last_error.clone();
            let hide = crate::setup::camera_login(&c.id).map(|(_, p)| p);
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    // la password non deve finire nello stato
                    let l = match &hide {
                        Some(p) if !p.is_empty() => l.replace(p.as_str(), "***"),
                        _ => l,
                    };
                    let mut cur = le.lock().unwrap_or_else(|p| p.into_inner());
                    // il messaggio chiaro del ponte (telecamera muta, password rifiutata) resta
                    if !(cur.starts_with("la telecamera") || cur.starts_with("utente o password")) {
                        *cur = l.chars().take(200).collect();
                    }
                }
            });
        }
        let mut out = child.stdout.take().expect("stdout");
        let mut buf = Vec::with_capacity(256 * 1024);
        let mut chunk = vec![0u8; 64 * 1024];
        let mut got = false;
        loop {
            let r = tokio::time::timeout(Duration::from_secs(10), out.read(&mut chunk)).await;
            match r {
                Ok(Ok(n)) if n > 0 => {
                    buf.extend_from_slice(&chunk[..n]);
                    for f in split_jpegs(&mut buf) {
                        if !got {
                            got = true;
                            set_err("");
                        }
                        let _ = tx.send(Some(Arc::new(Bytes::from(f))));
                    }
                }
                _ => break,
            }
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill().await;
                return;
            }
            // nessuno guarda più: dopo 15 s si chiude
            if tx.receiver_count() == 0 {
                let t = *idle_since.get_or_insert_with(Instant::now);
                if t.elapsed() > Duration::from_secs(15) {
                    let _ = child.kill().await;
                    workers(|w| {
                        if w.get(&c.id).is_some_and(|x| x.tx.same_channel(&tx)) {
                            w.remove(&c.id);
                        }
                    });
                    return;
                }
            } else {
                idle_since = None;
            }
        }
        let _ = child.kill().await;
        let _ = tx.send(None);
        if !got && last_error.lock().map(|e| e.is_empty()).unwrap_or(true) {
            set_err("la telecamera non manda immagini (indirizzo, utente o password?)");
        }
        if tx.receiver_count() == 0 {
            workers(|w| {
                if w.get(&c.id).is_some_and(|x| x.tx.same_channel(&tx)) {
                    w.remove(&c.id);
                }
            });
            return;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

pub fn router() -> Router {
    Router::new()
        .route("/api/v1/cameras", get(list))
        .route("/api/v1/cameras/{id}/live", get(live))
        .route("/api/v1/cameras/{id}/snapshot.jpg", get(snapshot))
        .route(
            "/api/v1/cameras/{id}/video.mp4",
            get(crate::camvideo::video),
        )
        .route(
            "/api/v1/cameras/{id}/ptz",
            get(crate::camptz::status).post(crate::camptz::command),
        )
}

/// Elenco per la pagina Telecamere e per il Setup: mai utente né password, solo se ci sono.
async fn list() -> Json<Value> {
    let now = workers(|w| {
        w.iter()
            .map(|(id, x)| {
                (
                    id.clone(),
                    (
                        x.tx.borrow().is_some(),
                        x.last_error.lock().map(|e| e.clone()).unwrap_or_default(),
                        x.started.elapsed().as_secs(),
                        x.tx.receiver_count(),
                    ),
                )
            })
            .collect::<HashMap<_, _>>()
    });
    let list: Vec<Value> = cams()
        .into_iter()
        .map(|c| {
            let (live, err, secs, viewers) = now.get(&c.id).cloned().unwrap_or_default();
            json!({ "id": c.id, "name": c.name, "host": c.host, "port": c.port, "quality": c.quality,
                    "ptz": c.ptz, "mount": c.mount, "detect": c.detect, "detectAlways": c.detect_always,
                    "panMin": c.pan_min, "panMax": c.pan_max, "autoAlarm": c.auto_alarm,
                    "bowX": c.bow_x, "horizonY": c.horizon_y, "panReverse": c.pan_reverse,
                    "recording": crate::camvision::recording_of(&c.id),
                    "login": crate::setup::camera_login(&c.id).is_some_and(|(u, _)| !u.is_empty()),
                    "state": if live { "live" } else if !err.is_empty() { "error" } else if now.contains_key(&c.id) { "starting" } else { "idle" },
                    "error": err, "since": secs, "viewers": viewers })
        })
        .collect();
    Json(json!({ "ffmpeg": ffmpeg_ok(), "cameras": list }))
}

pub(crate) fn all() -> Vec<Cam> {
    cams()
}

pub(crate) fn find(id: &str) -> Option<Cam> {
    cams().into_iter().find(|c| c.id == id)
}

/// Video dal vivo: una sequenza di JPEG che il browser mostra in un `<img>`.
async fn live(UrlPath(id): UrlPath<String>) -> Response {
    let Some(c) = find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rx = subscribe(&c);
    let stream = futures_util::stream::unfold((rx, true), |(mut rx, first)| async move {
        if !first && rx.changed().await.is_err() {
            return None;
        }
        loop {
            let f = rx.borrow_and_update().clone();
            if let Some(f) = f {
                let mut part = format!(
                    "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    f.len()
                )
                .into_bytes();
                part.extend_from_slice(&f);
                part.extend_from_slice(b"\r\n");
                return Some((Ok::<_, std::io::Error>(Bytes::from(part)), (rx, false)));
            }
            if rx.changed().await.is_err() {
                return None;
            }
        }
    });
    (
        [
            (
                header::CONTENT_TYPE,
                "multipart/x-mixed-replace; boundary=frame",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

/// Un'immagine sola (anteprima): aspetta al massimo 10 s la prima.
async fn snapshot(UrlPath(id): UrlPath<String>) -> Response {
    let id = id.trim_end_matches(".jpg").to_string();
    let Some(c) = find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut rx = subscribe(&c);
    let wait = async {
        loop {
            if let Some(f) = rx.borrow_and_update().clone() {
                return Some(f);
            }
            if rx.changed().await.is_err() {
                return None;
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(10), wait).await {
        Ok(Some(f)) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Bytes::clone(&f),
        )
            .into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// Il Setup ha cambiato le telecamere o una password: si riparte da capo.
pub fn reset(id: Option<&str>) {
    crate::camvideo::reset(id);
    crate::camptz::reset(id);
    workers(|w| {
        w.retain(|k, x| {
            let hit = id.is_none_or(|id| id == k);
            if hit {
                x.stop.store(true, Ordering::Relaxed);
            }
            !hit
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tapo_url() {
        let c =
            &parse(&json!({ "list": [{ "id": "prua", "name": "Prua", "host": "192.168.10.35" }] }))
                [0];
        assert_eq!(c.port, 554);
        assert_eq!(rtsp_url(c, None), "rtsp://192.168.10.35:554/stream2");
        assert_eq!(
            rtsp_url(c, Some(("barca".into(), "p@ss:wo rd".into()))),
            "rtsp://barca:p%40ss%3Awo%20rd@192.168.10.35:554/stream2"
        );
    }

    #[test]
    fn bad_cameras_ignored() {
        let l = parse(&json!({ "list": [
            { "id": "Prua", "host": "1.2.3.4" },
            { "id": "a", "host": "1.2.3.4/x" },
            { "id": "b", "host": "cam.local", "quality": "high", "path": "/live@x" },
        ] }));
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].quality, "high");
        assert_eq!(l[0].path, "");
    }

    #[test]
    fn jpeg_split() {
        let mut b = vec![1, 0xFF, 0xD8, 5, 6, 0xFF, 0xD9, 0xFF, 0xD8, 7];
        let f = split_jpegs(&mut b);
        assert_eq!(f, vec![vec![0xFF, 0xD8, 5, 6, 0xFF, 0xD9]]);
        assert_eq!(b, vec![0xFF, 0xD8, 7]);
    }
}
