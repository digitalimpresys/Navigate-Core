//! Video diretto delle telecamere: il flusso H.264 della telecamera arriva allo schermo così com'è,
//! senza ricodificarlo. ffmpeg cambia solo il contenitore (RTSP → MP4 a frammenti, `-c:v copy`),
//! quindi il Raspberry quasi non lavora e il ritardo è quello di rete (meno di un secondo).
//!
//! `GET /api/v1/cameras/{id}/video.mp4`: prima l'inizio del file (ftyp + moov), poi i frammenti
//! (moof + mdat) dal primo fotogramma chiave in poi. L'intestazione `X-Codec` dice il codec per
//! il `MediaSource` del browser (per esempio `avc1.4D0028`; `hevc` se la telecamera manda H.265,
//! che i browser in genere non mostrano: allora la pagina usa le immagini in sequenza).
//!
//! Un solo ffmpeg per telecamera, condiviso da tutti gli schermi; si ferma 15 s dopo l'ultimo.

use crate::cameras::{Cam, ffmpeg_ok, find, input_url};
use axum::body::{Body, Bytes};
use axum::extract::Path as UrlPath;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::{broadcast, watch};

#[derive(Clone, Debug)]
pub struct Frag {
    pub key: bool,
    pub data: Bytes,
}

/// Inizio del file e codec, appena ffmpeg li ha scritti.
type Init = Option<(Bytes, String)>;

struct Worker {
    cam: Cam,
    init: watch::Receiver<Init>,
    tx: broadcast::Sender<Arc<Frag>>,
    stop: Arc<AtomicBool>,
    last_error: Arc<Mutex<String>>,
}

static WORKERS: Mutex<Option<HashMap<String, Worker>>> = Mutex::new(None);

fn workers<R>(f: impl FnOnce(&mut HashMap<String, Worker>) -> R) -> R {
    let mut g = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Codec dall'inizio del file: `avc1.PPCCLL` dal box avcC, `hevc` se c'è hvcC.
pub fn codec_of(init: &[u8]) -> Option<String> {
    if let Some(i) = init.windows(4).position(|w| w == b"avcC") {
        let b = init.get(i + 5..i + 8)?;
        return Some(format!("avc1.{:02X}{:02X}{:02X}", b[0], b[1], b[2]));
    }
    if init.windows(4).any(|w| w == b"hvcC") {
        return Some("hevc".into());
    }
    None
}

/// Il frammento comincia con un fotogramma chiave? Si guardano le prime unità NAL dell'mdat
/// (lunghezza su 4 byte, come scrive ffmpeg): IDR (5) prima di un fotogramma normale (1).
pub fn starts_with_key(mdat_payload: &[u8]) -> bool {
    let mut p = 0usize;
    for _ in 0..16 {
        let Some(l) = mdat_payload.get(p..p + 4) else {
            return false;
        };
        let n = u32::from_be_bytes([l[0], l[1], l[2], l[3]]) as usize;
        let Some(&h) = mdat_payload.get(p + 4) else {
            return false;
        };
        match h & 0x1f {
            5 => return true,
            1 => return false,
            _ => {}
        }
        // H.265: tipo nei bit 1..6; 16..21 sono fotogrammi chiave
        let t265 = (h >> 1) & 0x3f;
        if (16..=21).contains(&t265) && h & 0x81 == 0 {
            return true;
        }
        p += 4 + n;
    }
    false
}

/// Divide l'uscita di ffmpeg in box MP4 interi: restituisce (tipo, box intero).
pub fn split_boxes(buf: &mut Vec<u8>) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = vec![];
    loop {
        if buf.len() < 8 {
            break;
        }
        let size = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let kind = [buf[4], buf[5], buf[6], buf[7]];
        if !(8..=32 << 20).contains(&size) {
            // flusso rovinato: si ricomincia da capo con ffmpeg
            buf.clear();
            out.push((*b"BAD!", vec![]));
            break;
        }
        if buf.len() < size {
            break;
        }
        out.push((kind, buf.drain(..size).collect()));
    }
    out
}

fn subscribe(
    c: &Cam,
) -> (
    watch::Receiver<Init>,
    broadcast::Receiver<Arc<Frag>>,
    Arc<Mutex<String>>,
) {
    workers(|w| {
        if let Some(x) = w
            .get(&c.id)
            .filter(|x| x.cam == *c && !x.stop.load(Ordering::Relaxed))
        {
            return (x.init.clone(), x.tx.subscribe(), x.last_error.clone());
        }
        if let Some(old) = w.remove(&c.id) {
            old.stop.store(true, Ordering::Relaxed);
        }
        let (init_tx, init_rx) = watch::channel(None);
        let (tx, rx) = broadcast::channel(96);
        let stop = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(String::new()));
        w.insert(
            c.id.clone(),
            Worker {
                cam: c.clone(),
                init: init_rx.clone(),
                tx: tx.clone(),
                stop: stop.clone(),
                last_error: last_error.clone(),
            },
        );
        tokio::spawn(run(c.clone(), init_tx, tx, stop, last_error.clone()));
        (init_rx, rx, last_error)
    })
}

pub fn reset(id: Option<&str>) {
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

async fn run(
    c: Cam,
    init_tx: watch::Sender<Init>,
    tx: broadcast::Sender<Arc<Frag>>,
    stop: Arc<AtomicBool>,
    last_error: Arc<Mutex<String>>,
) {
    let set_err = |e: &str| *last_error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
    let mut idle_since: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if !ffmpeg_ok() {
            set_err("ffmpeg non è installato sul Raspberry");
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        let url = match input_url(&c, &last_error).await {
            Ok(u) => u,
            Err(e) => {
                set_err(&e);
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        let child = tokio::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args([
                "-rtsp_transport",
                "tcp",
                "-timeout",
                "8000000",
                "-fflags",
                "nobuffer",
                "-i",
            ])
            .arg(&url)
            .args(["-an", "-c:v", "copy", "-f", "mp4"])
            .args([
                "-movflags",
                "empty_moov+default_base_moof+frag_keyframe",
                "-frag_duration",
                "250000",
                "-",
            ])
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
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let mut cur = le.lock().unwrap_or_else(|p| p.into_inner());
                    if !(cur.starts_with("la telecamera") || cur.starts_with("utente o password")) {
                        *cur = l.chars().take(200).collect();
                    }
                }
            });
        }
        let mut out = child.stdout.take().expect("stdout");
        let (mut buf, mut chunk) = (Vec::with_capacity(512 * 1024), vec![0u8; 64 * 1024]);
        let mut init: Vec<u8> = vec![];
        let mut moof: Option<Vec<u8>> = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(10), out.read(&mut chunk)).await {
                Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => break,
            }
            let mut bad = false;
            for (kind, b) in split_boxes(&mut buf) {
                match &kind {
                    b"BAD!" => bad = true,
                    b"ftyp" => init = b,
                    b"moov" => {
                        init.extend_from_slice(&b);
                        let codec = codec_of(&init).unwrap_or_else(|| "sconosciuto".into());
                        let _ = init_tx.send(Some((Bytes::from(std::mem::take(&mut init)), codec)));
                        set_err("");
                    }
                    b"moof" => moof = Some(b),
                    b"mdat" => {
                        if let Some(mut m) = moof.take() {
                            let key = starts_with_key(&b[8..]);
                            m.extend_from_slice(&b);
                            let _ = tx.send(Arc::new(Frag {
                                key,
                                data: Bytes::from(m),
                            }));
                        }
                    }
                    _ => {}
                }
            }
            if bad || stop.load(Ordering::Relaxed) {
                break;
            }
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
        let _ = init_tx.send(None);
        if stop.load(Ordering::Relaxed) || tx.receiver_count() == 0 {
            workers(|w| {
                if w.get(&c.id).is_some_and(|x| x.tx.same_channel(&tx)) {
                    w.remove(&c.id);
                }
            });
            return;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

pub async fn video(UrlPath(id): UrlPath<String>) -> Response {
    let id = id.trim_end_matches(".mp4").to_string();
    let Some(c) = find(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (mut init_rx, rx, last_error) = subscribe(&c);
    let wait = async {
        loop {
            if let Some(i) = init_rx.borrow_and_update().clone() {
                return Some(i);
            }
            if init_rx.changed().await.is_err() {
                return None;
            }
        }
    };
    let Ok(Some((init, codec))) = tokio::time::timeout(Duration::from_secs(12), wait).await else {
        let e = last_error.lock().map(|e| e.clone()).unwrap_or_default();
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            if e.is_empty() {
                "la telecamera non manda video".to_string()
            } else {
                e
            },
        )
            .into_response();
    };
    // prima l'inizio del file, poi i frammenti dal primo fotogramma chiave; chi resta indietro
    // salta al fotogramma chiave seguente
    let stream = futures_util::stream::unfold(
        (rx, Some(init), false),
        |(mut rx, init, mut synced)| async move {
            if let Some(i) = init {
                return Some((Ok::<_, std::io::Error>(i), (rx, None, synced)));
            }
            loop {
                match rx.recv().await {
                    Ok(f) => {
                        if !synced && !f.key {
                            continue;
                        }
                        synced = true;
                        return Some((Ok(f.data.clone()), (rx, None, synced)));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => synced = false,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    (
        [
            (header::CONTENT_TYPE, "video/mp4".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::HeaderName::from_static("x-codec"), codec),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_and_keys() {
        let mut b = vec![];
        b.extend_from_slice(&[0, 0, 0, 8]);
        b.extend_from_slice(b"ftyp");
        b.extend_from_slice(&[0, 0, 0, 16]);
        b.extend_from_slice(b"mdat");
        // NAL: AUD (9) poi IDR (5)
        b.extend_from_slice(&[0, 0, 0, 2, 0x09, 0xf0]);
        b.extend_from_slice(&[0, 0]); // incompleto: resta nel buffer
        let mut buf = b.clone();
        buf.truncate(8 + 12);
        let got = split_boxes(&mut buf);
        assert_eq!(got.len(), 1);
        assert_eq!(&got[0].0, b"ftyp");
        assert_eq!(buf.len(), 12);
        assert!(starts_with_key(&[0, 0, 0, 2, 0x09, 0xf0, 0, 0, 0, 1, 0x65]));
        assert!(!starts_with_key(&[0, 0, 0, 1, 0x41]));
    }

    #[test]
    fn codec_from_avcc() {
        let mut init = b"....moov....avcC".to_vec();
        init.extend_from_slice(&[1, 0x4d, 0x00, 0x28, 0xff]);
        assert_eq!(codec_of(&init).as_deref(), Some("avc1.4D0028"));
        assert_eq!(codec_of(b"..hvcC..").as_deref(), Some("hevc"));
    }
}
