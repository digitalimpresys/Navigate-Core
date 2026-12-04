//! Brandeggio delle telecamere (per esempio la Tapo di prua) con i comandi ONVIF: gira, ferma,
//! torna al centro, va a una posizione salvata, dice dove sta guardando.
//!
//! Le Tapo rispondono a ONVIF sulla porta 2020 con lo stesso "account telecamera" del video.
//! L'accesso è il WS-Security di ONVIF (impronta SHA-1 di nonce + ora + password): la password non
//! viaggia in chiaro e non finisce in nessun log. L'ora si allinea a quella della telecamera, che
//! in barca senza internet può essere sbagliata.
//!
//! - `GET  /api/v1/cameras/{id}/ptz` → `{ok, pan, tilt, bearing, presets:[{token,name}]}`
//!   (`pan` e `tilt` da −1 a 1 come li dà la telecamera; `bearing` = gradi dalla prua, stimato
//!   come installazione + pan × 180°)
//! - `POST /api/v1/cameras/{id}/ptz` con `{act:"move", x, y}` (velocità da −1 a 1, la telecamera
//!   si ferma da sola dopo 1 s se non arriva altro), `{act:"stop"}`, `{act:"home"}`,
//!   `{act:"preset", token}`, `{act:"point", bearing}`.
//! - `{act:"setcenter"}` (solo amministratore): la posizione attuale diventa "dritto avanti
//!   all'angolo di installazione, orizzonte a metà" (`bowX`, `horizonY` nel Setup). Da lì in
//!   poi "Centro" e gli allarmi usano quella invece del centro della telecamera.
//!
//! Può usarlo chiunque al timone: girare una telecamera non tocca la barca.

use crate::cameras::{Cam, find};
use crate::rtspauth::base64;
use axum::extract::Path as UrlPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug)]
struct Sess {
    /// Porta e percorso del servizio PTZ.
    ptz: (u16, String),
    profile: String,
    /// Secondi da aggiungere all'ora del Raspberry per avere quella della telecamera.
    offset: i64,
}

static SESS: Mutex<Option<HashMap<String, (Cam, Sess)>>> = Mutex::new(None);

fn cache<R>(f: impl FnOnce(&mut HashMap<String, (Cam, Sess)>) -> R) -> R {
    let mut g = SESS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

pub fn reset(id: Option<&str>) {
    cache(|m| m.retain(|k, _| id.is_some_and(|id| id != k)));
}

// ---------------------------------------------------------------- SHA-1 (per WS-Security)

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&bits.to_be_bytes());
    for block in m.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------- date

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn iso(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    let s = secs.rem_euclid(86400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- XML (quanto basta)

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_unesc(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Posizione dell'apertura di un elemento con questo nome locale (qualsiasi prefisso), da `from`.
fn open_at(xml: &str, name: &str, from: usize) -> Option<usize> {
    let mut i = from;
    while let Some(p) = xml.get(i..)?.find('<') {
        let s = i + p + 1;
        let rest = &xml[s..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        let tag = &rest[..end];
        if !tag.starts_with('/') && (tag == name || tag.rsplit(':').next() == Some(name)) {
            return Some(s - 1);
        }
        i = s;
    }
    None
}

/// Testo del primo elemento `name` dopo `from`.
fn text_of(xml: &str, name: &str, from: usize) -> Option<String> {
    let s = open_at(xml, name, from)?;
    let gt = s + xml[s..].find('>')?;
    if xml[..gt].ends_with('/') {
        return Some(String::new());
    }
    let body = &xml[gt + 1..];
    Some(xml_unesc(
        body[..body.find('<').unwrap_or(body.len())].trim(),
    ))
}

/// Attributo dell'elemento che comincia in `at`.
fn attr(xml: &str, at: usize, name: &str) -> Option<String> {
    let tag = &xml[at..at + xml[at..].find('>')?];
    let p = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    Some(xml_unesc(&tag[p..p + tag[p..].find('"')?]))
}

// ---------------------------------------------------------------- SOAP su HTTP

const NS: &str = r#"xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema""#;

fn security(user: &str, pass: &str, created: &str, nonce: &[u8]) -> String {
    let mut d = nonce.to_vec();
    d.extend_from_slice(created.as_bytes());
    d.extend_from_slice(pass.as_bytes());
    format!(
        concat!(
            r#"<wsse:Security s:mustUnderstand="1" xmlns:wsse="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd" xmlns:wsu="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">"#,
            "<wsse:UsernameToken><wsse:Username>{}</wsse:Username>",
            r#"<wsse:Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{}</wsse:Password>"#,
            r#"<wsse:Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{}</wsse:Nonce>"#,
            "<wsu:Created>{}</wsu:Created></wsse:UsernameToken></wsse:Security>"
        ),
        xml_esc(user),
        base64(&sha1(&d)),
        base64(nonce),
        created
    )
}

/// Una chiamata SOAP. `auth`: (utente, password, scarto d'ora). Ok = corpo della risposta.
async fn soap(
    host: &str,
    port: u16,
    path: &str,
    body: &str,
    auth: Option<(&str, &str, i64)>,
) -> Result<String, String> {
    let header = match auth {
        Some((u, p, off)) => {
            let mut nonce = [0u8; 16];
            let _ = getrandom::fill(&mut nonce);
            security(u, p, &iso(now() + off), &nonce)
        }
        None => String::new(),
    };
    let env = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope {NS}><s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"#
    );
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/soap+xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{env}",
        env.len()
    );
    let nores = || format!("la telecamera {host} non risponde ai comandi ONVIF (porta {port})");
    let io = async {
        let mut s = TcpStream::connect((host, port))
            .await
            .map_err(|_| nores())?;
        s.write_all(req.as_bytes()).await.map_err(|_| nores())?;
        let mut buf = vec![];
        s.read_to_end(&mut buf).await.map_err(|_| nores())?;
        Ok::<_, String>(buf)
    };
    let buf = tokio::time::timeout(Duration::from_secs(5), io)
        .await
        .map_err(|_| nores())??;
    let text = String::from_utf8_lossy(&buf);
    let (head, rest) = text.split_once("\r\n\r\n").ok_or_else(nores)?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        dechunk(rest)
    } else {
        rest.to_string()
    };
    if (200..300).contains(&status) && open_at(&body, "Fault", 0).is_none() {
        return Ok(body);
    }
    let reason = text_of(&body, "Text", 0).unwrap_or_default();
    let all = format!("{body} {reason}").to_ascii_lowercase();
    if status == 401
        || all.contains("notauthorized")
        || all.contains("not authorized")
        || all.contains("failedauthentication")
    {
        return Err("utente o password della telecamera non accettati (ONVIF)".into());
    }
    Err(if reason.is_empty() {
        format!("la telecamera ha risposto {status}")
    } else {
        format!("la telecamera rifiuta il comando: {reason}")
    })
}

fn dechunk(s: &str) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

/// "http://192.168.10.35:2020/onvif/service" → (porta, percorso). L'indirizzo resta quello del Setup.
fn xaddr(url: &str) -> Option<(u16, String)> {
    let rest = url.trim().strip_prefix("http://")?;
    let (hp, path) = rest
        .split_once('/')
        .map(|(a, b)| (a, format!("/{b}")))
        .unwrap_or((rest, "/".into()));
    let port = hp
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(80);
    Some((port, path))
}

async fn connect(c: &Cam) -> Result<Sess, String> {
    let (user, pass) = crate::setup::camera_login(&c.id)
        .filter(|(u, _)| !u.is_empty())
        .ok_or("manca utente e password della telecamera (Setup → Telecamere)")?;
    let dev = "/onvif/device_service";
    // ora della telecamera (senza accesso), per l'impronta della password
    let mut offset = 0;
    if let Ok(b) = soap(
        &c.host,
        c.onvif_port,
        dev,
        "<tds:GetSystemDateAndTime/>",
        None,
    )
    .await
        && let Some(u) = open_at(&b, "UTCDateTime", 0)
    {
        let n = |k: &str| text_of(&b, k, u).and_then(|v| v.parse::<i64>().ok());
        if let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = (
            n("Year"),
            n("Month"),
            n("Day"),
            n("Hour"),
            n("Minute"),
            n("Second"),
        ) {
            offset = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s - now();
        }
    }
    let auth = Some((user.as_str(), pass.as_str(), offset));
    let caps = soap(
        &c.host,
        c.onvif_port,
        dev,
        "<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>",
        auth,
    )
    .await?;
    let addr_of = |name: &str| {
        open_at(&caps, name, 0)
            .and_then(|p| text_of(&caps, "XAddr", p))
            .and_then(|u| xaddr(&u))
    };
    let media = addr_of("Media").unwrap_or((c.onvif_port, "/onvif/service".into()));
    let ptz = addr_of("PTZ").ok_or("la telecamera non dichiara il brandeggio (ONVIF PTZ)")?;
    let prof = soap(&c.host, media.0, &media.1, "<trt:GetProfiles/>", auth).await?;
    let profile = open_at(&prof, "Profiles", 0)
        .and_then(|p| attr(&prof, p, "token"))
        .ok_or("la telecamera non ha profili video ONVIF")?;
    Ok(Sess {
        ptz,
        profile,
        offset,
    })
}

async fn session(c: &Cam) -> Result<Sess, String> {
    if let Some(s) = cache(|m| {
        m.get(&c.id)
            .filter(|(cam, _)| cam == c)
            .map(|(_, s)| s.clone())
    }) {
        return Ok(s);
    }
    let s = connect(c).await?;
    cache(|m| m.insert(c.id.clone(), (c.clone(), s.clone())));
    Ok(s)
}

/// Un comando PTZ; se fallisce si rifà il collegamento una volta (telecamera riavviata, ora cambiata).
async fn ptz_call(c: &Cam, body: impl Fn(&str) -> String) -> Result<String, String> {
    let mut last = String::new();
    for _ in 0..2 {
        let s = session(c).await?;
        let (user, pass) = crate::setup::camera_login(&c.id).unwrap_or_default();
        match soap(
            &c.host,
            s.ptz.0,
            &s.ptz.1,
            &body(&s.profile),
            Some((&user, &pass, s.offset)),
        )
        .await
        {
            Ok(b) => return Ok(b),
            // la telecamera ha capito ma non vuole: inutile ricollegarsi
            Err(e) if e.starts_with("la telecamera rifiuta") => return Err(e),
            Err(e) => {
                reset(Some(&c.id));
                last = e;
            }
        }
    }
    Err(last)
}

fn num(v: &Value, k: &str) -> f64 {
    v[k].as_f64()
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .clamp(-1.0, 1.0)
}

fn ptz_cam(id: &str) -> Result<Cam, Box<Response>> {
    match find(id) {
        Some(c) if c.ptz => Ok(c),
        Some(_) => Err(Box::new(err(
            StatusCode::BAD_REQUEST,
            "questa telecamera non ha il brandeggio (Setup → Telecamere)",
        ))),
        None => Err(Box::new(StatusCode::NOT_FOUND.into_response())),
    }
}

fn err(code: StatusCode, e: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": e }))).into_response()
}

pub async fn status(UrlPath(id): UrlPath<String>) -> Response {
    let c = match ptz_cam(&id) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let st = match ptz_call(&c, |p| {
        format!(
            "<tptz:GetStatus><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetStatus>",
            xml_esc(p)
        )
    })
    .await
    {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_GATEWAY, &e),
    };
    let pos = open_at(&st, "Position", 0).and_then(|p| open_at(&st, "PanTilt", p));
    let xy = |k| {
        pos.and_then(|p| attr(&st, p, k))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let (pan, tilt) = (xy("x"), xy("y"));
    let presets = match ptz_call(&c, |p| {
        format!(
            "<tptz:GetPresets><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetPresets>",
            xml_esc(p)
        )
    })
    .await
    {
        Ok(b) => {
            let mut out = vec![];
            let mut i = 0;
            while let Some(p) = open_at(&b, "Preset", i) {
                if let Some(token) = attr(&b, p, "token") {
                    let name = text_of(&b, "Name", p)
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| token.clone());
                    out.push(json!({ "token": token, "name": name }));
                }
                i = p + 1;
            }
            out
        }
        Err(_) => vec![],
    };
    Json(json!({
        "ok": true, "pan": pan, "tilt": tilt, "mount": c.mount,
        "bearing": pan.map(|x| pan_to_bearing(&c, x)),
        "presets": presets,
    }))
    .into_response()
}

pub async fn command(
    headers: axum::http::HeaderMap,
    UrlPath(id): UrlPath<String>,
    Json(b): Json<Value>,
) -> Response {
    let c = match ptz_cam(&id) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let tok = |p: &str| format!("<tptz:ProfileToken>{}</tptz:ProfileToken>", xml_esc(p));
    let act = b["act"].as_str().unwrap_or("");
    if act != "point" && act != "setcenter" {
        mark_manual(&c.id);
    }
    let r = match act {
        // gradi dalla prua (0 prua, 90 dritta)
        "point" => {
            let Some(x) = b["bearing"].as_f64().filter(|v| v.is_finite()).and_then(|bb| bearing_to_pan(&c, bb)) else {
                return err(StatusCode::BAD_REQUEST, "direzione fuori dall'escursione della telecamera");
            };
            let y = match c.horizon_y {
                Some(y) => y,
                None => position(&c).await.map(|p| p.1).unwrap_or(0.0),
            };
            goto_xy(&c, x, y).await.map(|_| String::new())
        }
        "move" => {
            let (x, y) = (num(&b, "x"), num(&b, "y"));
            ptz_call(&c, |p| {
                format!(r#"<tptz:ContinuousMove>{}<tptz:Velocity><tt:PanTilt x="{x:.2}" y="{y:.2}"/></tptz:Velocity><tptz:Timeout>PT1S</tptz:Timeout></tptz:ContinuousMove>"#, tok(p))
            })
            .await
        }
        "stop" => ptz_call(&c, |p| format!("<tptz:Stop>{}<tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom></tptz:Stop>", tok(p))).await,
        "home" if c.bow_x.is_some() => goto_xy(&c, c.bow_x.unwrap_or(0.0), c.horizon_y.unwrap_or(0.0)).await.map(|_| String::new()),
        "home" => match ptz_call(&c, |p| format!("<tptz:GotoHomePosition>{}</tptz:GotoHomePosition>", tok(p))).await {
            Ok(b) => Ok(b),
            // niente posizione "casa": al centro
            Err(_) => ptz_call(&c, |p| format!(r#"<tptz:AbsoluteMove>{}<tptz:Position><tt:PanTilt x="0" y="0"/></tptz:Position></tptz:AbsoluteMove>"#, tok(p))).await,
        },
        "preset" => {
            let t = b["token"].as_str().unwrap_or("");
            if t.is_empty() || t.len() > 64 {
                return err(StatusCode::BAD_REQUEST, "posizione non valida");
            }
            ptz_call(&c, |p| format!("<tptz:GotoPreset>{}<tptz:PresetToken>{}</tptz:PresetToken></tptz:GotoPreset>", tok(p), xml_esc(t))).await
        }
        // "Questa è la prua": la posizione di adesso diventa dritto avanti e orizzonte (amministratore)
        "setcenter" => {
            if !crate::setup::admin(&headers) {
                return crate::setup::denied();
            }
            return match position(&c).await {
                Ok((x, y)) => {
                    let ok = crate::setup::set_camera_fields(&c.id, &[("bowX", json!(x)), ("horizonY", json!(y))]);
                    reset(Some(&c.id));
                    if ok {
                        Json(json!({ "ok": true, "bowX": x, "horizonY": y })).into_response()
                    } else {
                        err(StatusCode::CONFLICT, "prima salva la telecamera nel Setup")
                    }
                }
                Err(e) => err(StatusCode::BAD_GATEWAY, &e),
            };
        }
        _ => return err(StatusCode::BAD_REQUEST, "comando sconosciuto"),
    };
    match r {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, &e),
    }
}

// ---------------------------------------------------------------- direzione e puntamento

/// Escursione valida (da, a) in gradi rispetto all'installazione.
fn span(c: &Cam) -> (f64, f64) {
    if c.pan_max - c.pan_min >= 10.0 && c.pan_max - c.pan_min <= 720.0 {
        (c.pan_min, c.pan_max)
    } else {
        (-180.0, 180.0)
    }
}

/// Posizione ONVIF del brandeggio (−1..1) → gradi dalla prua (0..360). Con la taratura
/// ("Questa è la prua") lo zero è la posizione salvata; senza, si suppone x = −1 a inizio escursione.
pub fn pan_to_bearing(c: &Cam, x: f64) -> f64 {
    let (a, b) = span(c);
    let x = x.clamp(-1.0, 1.0);
    let s = sign(c);
    match c.bow_x {
        Some(bx) => (c.mount + s * (x - bx) * (b - a) / 2.0).rem_euclid(360.0),
        None => (c.mount + a + (s * x + 1.0) / 2.0 * (b - a)).rem_euclid(360.0),
    }
}

/// +1 se la x ONVIF cresce verso dritta, −1 se la telecamera la conta al contrario
/// (Setup: "Gira al contrario"; capita con le Tapo).
fn sign(c: &Cam) -> f64 {
    if c.pan_reverse { -1.0 } else { 1.0 }
}

/// Gradi dalla prua → posizione ONVIF, se la telecamera ci arriva.
pub fn bearing_to_pan(c: &Cam, bearing: f64) -> Option<f64> {
    let (a, b) = span(c);
    let s = sign(c);
    let d = (bearing - c.mount).rem_euclid(360.0);
    if let Some(bx) = c.bow_x {
        let k = (b - a) / 2.0;
        // la più vicina tra le posizioni che guardano lì
        return [d - 360.0, d, d + 360.0]
            .into_iter()
            .map(|v| bx + s * v / k)
            .filter(|x| (-1.0005..=1.0005).contains(x))
            .min_by(|p, q| (p - bx).abs().total_cmp(&(q - bx).abs()))
            .map(|x| x.clamp(-1.0, 1.0));
    }
    [d - 720.0, d - 360.0, d, d + 360.0]
        .into_iter()
        .find(|v| (a - 0.5..=b + 0.5).contains(v))
        .map(|v| (s * ((v - a) / (b - a) * 2.0 - 1.0)).clamp(-1.0, 1.0))
}

/// Ultimo comando a mano per telecamera: il puntamento automatico non lo scavalca.
static MANUAL: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);

pub fn manual_since(id: &str) -> Option<Duration> {
    MANUAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(id))
        .map(|t| t.elapsed())
}

fn mark_manual(id: &str) {
    MANUAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(id.to_string(), std::time::Instant::now());
}

/// Posizione attuale (x, y) da −1 a 1.
pub async fn position(c: &Cam) -> Result<(f64, f64), String> {
    let st = ptz_call(c, |p| {
        format!(
            "<tptz:GetStatus><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetStatus>",
            xml_esc(p)
        )
    })
    .await?;
    let pos = open_at(&st, "Position", 0).and_then(|p| open_at(&st, "PanTilt", p));
    let xy = |k| {
        pos.and_then(|p| attr(&st, p, k))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    match (xy("x"), xy("y")) {
        (Some(x), Some(y)) => Ok((x, y)),
        _ => Err("la telecamera non dice dove sta guardando".into()),
    }
}

/// Porta il brandeggio a (x, y). Prima AbsoluteMove; se la telecamera non lo accetta, a piccoli
/// passi guardando dove arriva (al massimo 20 s).
pub async fn goto_xy(c: &Cam, x: f64, y: f64) -> Result<(), String> {
    let (x, y) = (x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0));
    let tok = |p: &str| format!("<tptz:ProfileToken>{}</tptz:ProfileToken>", xml_esc(p));
    let abs = ptz_call(c, |p| {
        format!(r#"<tptz:AbsoluteMove>{}<tptz:Position><tt:PanTilt x="{x:.4}" y="{y:.4}"/></tptz:Position></tptz:AbsoluteMove>"#, tok(p))
    })
    .await;
    if abs.is_ok() {
        return Ok(());
    }
    // Passo a passo con le velocità. Alcune telecamere (una Tapo montata capovolta con
    // "capovolgi immagine") girano le velocità ma non le posizioni: se un asse si allontana
    // dal bersaglio, per quell'asse si inverte il verso.
    let t0 = std::time::Instant::now();
    let (mut dx, mut dy) = (1.0f64, 1.0f64);
    let mut last: Option<(f64, f64, f64, f64)> = None; // errori e velocità del passo prima
    while t0.elapsed() < Duration::from_secs(20) {
        let (cx, cy) = position(c).await?;
        let (ex, ey) = (x - cx, y - cy);
        if ex.abs() < 0.02 && ey.abs() < 0.04 {
            break;
        }
        if let Some((px, py, pvx, pvy)) = last {
            if pvx != 0.0 && ex.abs() > px.abs() + 0.005 {
                dx = -dx;
            }
            if pvy != 0.0 && ey.abs() > py.abs() + 0.005 {
                dy = -dy;
            }
        }
        let v = |e: f64, tol: f64| {
            if e.abs() < tol {
                0.0
            } else {
                e.signum() * (e.abs() * 2.0 + 0.15).min(1.0)
            }
        };
        let (vx, vy) = (dx * v(ex, 0.02), dy * v(ey, 0.04));
        last = Some((ex, ey, vx, vy));
        ptz_call(c, |p| {
            format!(r#"<tptz:ContinuousMove>{}<tptz:Velocity><tt:PanTilt x="{vx:.2}" y="{vy:.2}"/></tptz:Velocity><tptz:Timeout>PT1S</tptz:Timeout></tptz:ContinuousMove>"#, tok(p))
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let _ = ptz_call(c, |p| {
        format!(
            "<tptz:Stop>{}<tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom></tptz:Stop>",
            tok(p)
        )
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_known() {
        let h = |s: &str| {
            sha1(s.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        assert_eq!(h("abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(h(""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            h(&"a".repeat(1000)),
            "291e9a6c66994949b57ba5e650361e98fc36b1ba"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1796374800), "2026-12-04T09:00:00Z");
        assert_eq!(days_from_civil(2026, 12, 4) * 86400 + 9 * 3600, 1796374800);
    }

    #[test]
    fn digest_like_onvif_example() {
        // esempio noto: nonce "LKqI6G/AikKCQrN0zqZFlg==", ora 2010-09-16T07:50:45Z, password "userpassword"
        let s = security(
            "user",
            "userpassword",
            "2010-09-16T07:50:45Z",
            &[
                0x2c, 0xaa, 0x88, 0xe8, 0x6f, 0xc0, 0x8a, 0x42, 0x82, 0x42, 0xb3, 0x74, 0xce, 0xa6,
                0x45, 0x96,
            ],
        );
        assert!(s.contains(">tuOSpGlFlIXsozq4HFNeeGeFLEI=<"), "{s}");
        assert!(s.contains(">LKqI6G/AikKCQrN0zqZFlg==<"));
    }

    #[test]
    fn xml_bits() {
        let x = r#"<env:Body><tptz:GetPresetsResponse><tptz:Preset token="1"><tt:Name>Pozzetto &amp; ancora</tt:Name></tptz:Preset><tptz:Preset token="2"/></tptz:GetPresetsResponse><tt:Position><tt:PanTilt space="x" x="-0.25" y="0.5"/></tt:Position>"#;
        let p = open_at(x, "Preset", 0).unwrap();
        assert_eq!(attr(x, p, "token").as_deref(), Some("1"));
        assert_eq!(text_of(x, "Name", p).as_deref(), Some("Pozzetto & ancora"));
        let q = open_at(x, "Preset", p + 1).unwrap();
        assert_eq!(attr(x, q, "token").as_deref(), Some("2"));
        assert!(open_at(x, "PresetToken", 0).is_none());
        let pt = open_at(x, "PanTilt", open_at(x, "Position", 0).unwrap()).unwrap();
        assert_eq!(attr(x, pt, "x").as_deref(), Some("-0.25"));
        assert_eq!(
            xaddr("http://192.168.10.35:2020/onvif/service"),
            Some((2020, "/onvif/service".into()))
        );
        assert_eq!(dechunk("5\r\nhello\r\n3\r\n wo\r\n0\r\n\r\n"), "hello wo");
    }

    #[test]
    fn pan_mapping() {
        // la Prua di Gianni: installata guardando a prua, gira da −270 a +90
        let mut c = crate::cameras::parse(&json!({ "list": [{ "id": "prua", "host": "1.2.3.4",
            "ptz": true, "mount": 0, "panMin": -270, "panMax": 90 }] }))[0]
            .clone();
        assert!((pan_to_bearing(&c, 0.5) - 0.0).abs() < 1e-9); // x = 0,5 guarda a prua
        assert!((pan_to_bearing(&c, 1.0) - 90.0).abs() < 1e-9);
        assert!((pan_to_bearing(&c, -1.0) - 90.0).abs() < 1e-9); // −270 = 90
        assert!((bearing_to_pan(&c, 0.0).unwrap() - 0.5).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 45.0).unwrap() - 0.75).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 270.0).unwrap() - 0.0).abs() < 1e-9); // sinistra = −90
        assert!((bearing_to_pan(&c, 180.0).unwrap() + 0.5).abs() < 1e-9);
        // escursione stretta: fuori campo
        c.pan_min = -90.0;
        c.pan_max = 90.0;
        assert!(bearing_to_pan(&c, 180.0).is_none());
        assert!((bearing_to_pan(&c, 350.0).unwrap() + 1.0 / 9.0).abs() < 1e-9);
        // tarata: dritto avanti a x = 0,1; 180° per unità
        c.pan_min = -270.0;
        c.pan_max = 90.0;
        c.bow_x = Some(0.1);
        assert!((pan_to_bearing(&c, 0.1) - 0.0).abs() < 1e-9);
        assert!((pan_to_bearing(&c, 0.6) - 90.0).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 90.0).unwrap() - 0.6).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 270.0).unwrap() + 0.4).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 180.0).unwrap() + 0.9).abs() < 1e-9); // da sinistra, l'altra parte non ci arriva
        // al contrario (Tapo di Gianni): x che cresce va a sinistra
        c.pan_reverse = true;
        assert!((pan_to_bearing(&c, -0.4) - 90.0).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 90.0).unwrap() + 0.4).abs() < 1e-9);
        assert!((bearing_to_pan(&c, 330.0).unwrap() - (0.1 + 30.0 / 180.0)).abs() < 1e-9);
        for b in [0.0, 30.0, 100.0, 300.0] {
            assert!((pan_to_bearing(&c, bearing_to_pan(&c, b).unwrap()) - b).abs() < 1e-9);
        }
        c.bow_x = None;
        assert!((bearing_to_pan(&c, 0.0).unwrap() + 0.5).abs() < 1e-9);
        assert!((pan_to_bearing(&c, -0.75) - 45.0).abs() < 1e-9);
    }
}
