//! Ponte RTSP locale che mette utente e password al posto di ffmpeg.
//!
//! ffmpeg si collega a `rtsp://127.0.0.1:<porta>/stream2` senza credenziali, quindi la password non
//! compare negli argomenti del processo (leggibili con `ps` da ogni utente del Raspberry). Il ponte
//! apre la connessione verso la telecamera, risponde da solo alla richiesta di accesso (Digest o
//! Basic) e passa tutto il resto: i comandi RTSP e, dopo PLAY, il video interlacciato sulla stessa
//! connessione TCP (`$` canale, lunghezza, dati).
//!
//! Gli indirizzi della telecamera nelle risposte (Content-Base, SDP) diventano quelli del ponte,
//! così i SETUP successivi di ffmpeg tornano qui. Una connessione per ponte: ogni avvio di ffmpeg
//! ne apre uno nuovo.

use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 256 * 1024;

#[derive(Clone, Debug, Default)]
struct Challenge {
    digest: bool,
    realm: String,
    nonce: String,
    opaque: Option<String>,
    qop_auth: bool,
    nc: u32,
}

/// Un messaggio RTSP (richiesta o risposta): prima riga, intestazioni e corpo.
#[derive(Debug, Default)]
struct Msg {
    first: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Msg {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn headers_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn set_header(&mut self, name: &str, value: String) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value));
    }
    fn bytes(&self) -> Vec<u8> {
        let mut s = format!("{}\r\n", self.first);
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case("content-length") {
                continue;
            }
            s.push_str(&format!("{k}: {v}\r\n"));
        }
        if !self.body.is_empty() {
            s.push_str(&format!("Content-Length: {}\r\n", self.body.len()));
        }
        s.push_str("\r\n");
        let mut b = s.into_bytes();
        b.extend_from_slice(&self.body);
        b
    }
    fn status(&self) -> u16 {
        self.first
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }
    fn method(&self) -> &str {
        self.first.split_whitespace().next().unwrap_or("")
    }
}

/// Che cosa arriva dalla connessione: un messaggio RTSP o un pacchetto interlacciato (`$`).
enum Item {
    Msg(Msg),
    Frame(Vec<u8>),
}

async fn read_item<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> std::io::Result<Item> {
    let first = {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf[0]
    };
    if first == b'$' {
        let mut h = [0u8; 4];
        r.read_exact(&mut h).await?;
        let n = u16::from_be_bytes([h[2], h[3]]) as usize;
        let mut f = vec![0u8; 4 + n];
        f[..4].copy_from_slice(&h);
        r.read_exact(&mut f[4..]).await?;
        return Ok(Item::Frame(f));
    }
    let mut m = Msg::default();
    let mut total = 0usize;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        total += n;
        if total > MAX_HEAD {
            return Err(std::io::Error::other("intestazione RTSP troppo lunga"));
        }
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        if m.first.is_empty() {
            if line.is_empty() {
                continue; // righe vuote fra un messaggio e l'altro
            }
            m.first = line;
            continue;
        }
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            m.headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let len: usize = m
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err(std::io::Error::other("corpo RTSP troppo lungo"));
    }
    m.body = vec![0u8; len];
    r.read_exact(&mut m.body).await?;
    Ok(Item::Msg(m))
}

fn param(h: &str, key: &str) -> Option<String> {
    // key="valore" oppure key=valore, separati da virgole
    let lower = h.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(&format!("{key}=")) {
        let at = from + i;
        let ok_start = at == 0 || matches!(lower.as_bytes()[at - 1], b' ' | b',' | b'\t');
        let v = &h[at + key.len() + 1..];
        if ok_start {
            return Some(if let Some(rest) = v.strip_prefix('"') {
                rest.split('"').next().unwrap_or("").to_string()
            } else {
                v.split(',').next().unwrap_or("").trim().to_string()
            });
        }
        from = at + 1;
    }
    None
}

fn challenge_of(m: &Msg) -> Option<Challenge> {
    let all: Vec<&str> = m.headers_all("www-authenticate").collect();
    if let Some(d) = all
        .iter()
        .find(|h| h.trim_start().to_ascii_lowercase().starts_with("digest"))
    {
        let qop = param(d, "qop").unwrap_or_default();
        return Some(Challenge {
            digest: true,
            realm: param(d, "realm").unwrap_or_default(),
            nonce: param(d, "nonce")?,
            opaque: param(d, "opaque"),
            qop_auth: qop.split(',').any(|q| q.trim() == "auth"),
            nc: 0,
        });
    }
    all.iter()
        .find(|h| h.trim_start().to_ascii_lowercase().starts_with("basic"))
        .map(|b| Challenge {
            realm: param(b, "realm").unwrap_or_default(),
            ..Default::default()
        })
}

fn authorization(ch: &mut Challenge, method: &str, uri: &str, user: &str, pass: &str) -> String {
    if !ch.digest {
        return format!("Basic {}", base64(format!("{user}:{pass}").as_bytes()));
    }
    let ha1 = md5_hex(format!("{user}:{}:{pass}", ch.realm).as_bytes());
    let ha2 = md5_hex(format!("{method}:{uri}").as_bytes());
    let mut s = format!(
        "Digest username=\"{user}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\"",
        ch.realm, ch.nonce
    );
    let resp = if ch.qop_auth {
        ch.nc += 1;
        let nc = format!("{:08x}", ch.nc);
        let cnonce = format!("{:016x}", crate::bus::now_ms() ^ 0x5a5a_1234_9876);
        s.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
        md5_hex(format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", ch.nonce).as_bytes())
    } else {
        md5_hex(format!("{ha1}:{}:{ha2}", ch.nonce).as_bytes())
    };
    s.push_str(&format!(", response=\"{resp}\""));
    if let Some(o) = &ch.opaque {
        s.push_str(&format!(", opaque=\"{o}\""));
    }
    s
}

/// Sostituisce nel testo gli indirizzi della telecamera con quelli del ponte (o viceversa).
fn swap(text: &str, from: &[String], to: &str) -> String {
    let mut t = text.to_string();
    for f in from {
        t = t.replace(f.as_str(), to);
    }
    t
}

struct Ends {
    cam_prefixes: Vec<String>,
    cam: String,
    local: String,
}

impl Ends {
    fn new(host: &str, port: u16, local_port: u16) -> Self {
        let cam = format!("rtsp://{host}:{port}");
        let mut cam_prefixes = vec![cam.clone()];
        if port == 554 {
            cam_prefixes.push(format!("rtsp://{host}"));
        }
        Self {
            cam_prefixes,
            cam,
            local: format!("rtsp://127.0.0.1:{local_port}"),
        }
    }
    fn to_cam(&self, m: &mut Msg) {
        m.first = m.first.replace(&self.local, &self.cam);
    }
    fn to_local(&self, m: &mut Msg) {
        for (k, v) in m.headers.iter_mut() {
            if k.eq_ignore_ascii_case("content-base") || k.eq_ignore_ascii_case("content-location")
            {
                *v = swap(v, &self.cam_prefixes, &self.local);
            }
        }
        if let Ok(s) = std::str::from_utf8(&m.body) {
            m.body = swap(s, &self.cam_prefixes, &self.local).into_bytes();
        }
    }
}

/// Apre il ponte: restituisce la porta locale a cui collegare ffmpeg. Il ponte serve una sola
/// connessione e finisce quando una delle due parti chiude. `on_error` riceve un messaggio chiaro
/// (senza password) se la telecamera non risponde o rifiuta l'accesso.
pub async fn start(
    host: String,
    port: u16,
    user: String,
    pass: String,
    on_error: impl Fn(String) + Send + 'static,
) -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let Ok(Ok((client, _))) =
            tokio::time::timeout(Duration::from_secs(20), listener.accept()).await
        else {
            return;
        };
        drop(listener);
        let cam = match tokio::time::timeout(
            Duration::from_secs(8),
            TcpStream::connect((host.as_str(), port)),
        )
        .await
        {
            Ok(Ok(s)) => s,
            _ => {
                on_error(format!("la telecamera {host}:{port} non risponde"));
                return;
            }
        };
        let _ = client.set_nodelay(true);
        let _ = cam.set_nodelay(true);
        if let Err(e) = bridge(
            client,
            cam,
            Ends::new(&host, port, local_port),
            &user,
            &pass,
        )
        .await
            && e.kind() == std::io::ErrorKind::PermissionDenied
        {
            on_error("utente o password della telecamera non accettati".into());
        }
    });
    Ok(local_port)
}

async fn bridge(
    client: TcpStream,
    cam: TcpStream,
    ends: Ends,
    user: &str,
    pass: &str,
) -> std::io::Result<()> {
    let (cr, mut cw) = client.into_split();
    let (kr, mut kw) = cam.into_split();
    let mut cr = BufReader::new(cr);
    let mut kr = BufReader::new(kr);
    let mut ch: Option<Challenge> = None;

    // Fino a PLAY: una richiesta, una risposta; qui si risponde all'accesso e si riscrivono gli indirizzi.
    loop {
        let mut req = match read_item(&mut cr).await? {
            Item::Frame(f) => {
                kw.write_all(&f).await?;
                continue;
            }
            Item::Msg(m) => m,
        };
        ends.to_cam(&mut req);
        let uri = req
            .first
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        let method = req.method().to_string();
        if let Some(c) = ch.as_mut() {
            req.set_header("Authorization", authorization(c, &method, &uri, user, pass));
        }
        kw.write_all(&req.bytes()).await?;
        let mut resp = read_response(&mut kr).await?;
        if resp.status() == 401 {
            let fresh = challenge_of(&resp);
            let retry = fresh.is_some() && !user.is_empty();
            if retry {
                let mut c = fresh.unwrap_or_default();
                req.set_header(
                    "Authorization",
                    authorization(&mut c, &method, &uri, user, pass),
                );
                ch = Some(c);
                kw.write_all(&req.bytes()).await?;
                resp = read_response(&mut kr).await?;
            }
            if resp.status() == 401 {
                ends.to_local(&mut resp);
                cw.write_all(&resp.bytes()).await?;
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
        }
        let play_ok = method == "PLAY" && resp.status() == 200;
        ends.to_local(&mut resp);
        cw.write_all(&resp.bytes()).await?;
        if play_ok {
            break;
        }
    }

    // Dopo PLAY: dalla telecamera passa tutto così com'è (video e risposte ai keep-alive);
    // dalle richieste di ffmpeg (keep-alive, TEARDOWN) si aggiorna l'indirizzo e l'accesso.
    let up = async move {
        loop {
            match read_item(&mut cr).await? {
                Item::Frame(f) => kw.write_all(&f).await?,
                Item::Msg(mut req) => {
                    ends.to_cam(&mut req);
                    let uri = req
                        .first
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_string();
                    let method = req.method().to_string();
                    if let Some(c) = ch.as_mut() {
                        req.set_header(
                            "Authorization",
                            authorization(c, &method, &uri, user, pass),
                        );
                    }
                    kw.write_all(&req.bytes()).await?;
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), std::io::Error>(())
    };
    let down = async move {
        let leftover = kr.buffer().to_vec();
        cw.write_all(&leftover).await?;
        let mut inner = kr.into_inner();
        tokio::io::copy(&mut inner, &mut cw).await?;
        Ok::<(), std::io::Error>(())
    };
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}

/// La prossima risposta della telecamera (i pacchetti interlacciati prima di essa si scartano:
/// prima di PLAY non ce ne sono).
async fn read_response<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> std::io::Result<Msg> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), read_item(r)).await {
            Ok(Ok(Item::Msg(m))) => return Ok(m),
            Ok(Ok(Item::Frame(_))) => continue,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(std::io::ErrorKind::TimedOut.into()),
        }
    }
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// MD5 (RFC 1321), solo per il Digest RTSP: le telecamere lo chiedono così.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_and_base64() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        assert_eq!(base64(b"barca:p@ss"), "YmFyY2E6cEBzcw==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn digest_rfc2617_example() {
        // RFC 2617 §3.5 (qop=auth, nc e cnonce fissi): si controlla solo il calcolo senza qop qui
        let mut c = Challenge {
            digest: true,
            realm: "r".into(),
            nonce: "n".into(),
            ..Default::default()
        };
        let a = authorization(&mut c, "DESCRIBE", "rtsp://cam/stream2", "u", "p");
        let ha1 = md5_hex(b"u:r:p");
        let ha2 = md5_hex(b"DESCRIBE:rtsp://cam/stream2");
        assert!(a.contains(&format!(
            "response=\"{}\"",
            md5_hex(format!("{ha1}:n:{ha2}").as_bytes())
        )));
    }

    /// Telecamera finta: chiede il Digest, risponde a DESCRIBE con un SDP che punta a sé stessa,
    /// poi a SETUP e PLAY, e manda un pacchetto interlacciato.
    async fn fake_camera(l: TcpListener, user: &'static str, pass: &'static str) -> Vec<String> {
        let (s, _) = l.accept().await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (r, mut w) = s.into_split();
        let mut r = BufReader::new(r);
        let mut seen = vec![];
        loop {
            let Ok(Item::Msg(m)) = read_item(&mut r).await else {
                break;
            };
            let cseq = m.header("cseq").unwrap_or("0").to_string();
            let uri = m.first.split_whitespace().nth(1).unwrap().to_string();
            seen.push(m.first.clone());
            let ok_auth = m.header("authorization").is_some_and(|a| {
                let ha1 = md5_hex(format!("{user}:cam:{pass}").as_bytes());
                let ha2 = md5_hex(format!("{}:{uri}", m.method()).as_bytes());
                a.contains(&md5_hex(format!("{ha1}:abc:{ha2}").as_bytes()))
            });
            if !ok_auth && m.method() != "OPTIONS" {
                w.write_all(format!("RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\nWWW-Authenticate: Basic realm=\"cam\"\r\n\r\n").as_bytes()).await.unwrap();
                continue;
            }
            let reply = match m.method() {
                "DESCRIBE" => {
                    let sdp = format!(
                        "v=0\r\nm=video 0 RTP/AVP 96\r\na=control:rtsp://127.0.0.1:{port}/stream2/track1\r\n"
                    );
                    format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Base: rtsp://127.0.0.1:{port}/stream2/\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",
                        sdp.len()
                    )
                }
                "PLAY" => format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n$\x00\x00\x03abc"),
                _ => format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n"),
            };
            w.write_all(reply.as_bytes()).await.unwrap();
        }
        seen
    }

    async fn client_session(port: u16) -> (String, Vec<u8>) {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r, mut w) = s.into_split();
        let mut r = BufReader::new(r);
        let base = format!("rtsp://127.0.0.1:{port}/stream2");
        let mut sdp = String::new();
        for (i, (m, u)) in [
            ("OPTIONS", base.clone()),
            ("DESCRIBE", base.clone()),
            ("SETUP", String::new()),
            ("PLAY", base.clone()),
        ]
        .into_iter()
        .enumerate()
        {
            let u = if m == "SETUP" {
                sdp.lines()
                    .find_map(|l| l.strip_prefix("a=control:"))
                    .unwrap()
                    .trim()
                    .to_string()
            } else {
                u
            };
            w.write_all(format!("{m} {u} RTSP/1.0\r\nCSeq: {i}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let Item::Msg(resp) = read_item(&mut r).await.unwrap() else {
                panic!()
            };
            if resp.status() != 200 {
                return (format!("{} {}", m, resp.status()), vec![]);
            }
            if m == "DESCRIBE" {
                sdp = String::from_utf8(resp.body.clone()).unwrap();
            }
        }
        let Item::Frame(f) = read_item(&mut r).await.unwrap() else {
            panic!()
        };
        (sdp, f)
    }

    #[tokio::test]
    async fn bridge_answers_digest_and_rewrites_addresses() {
        let cam = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cport = cam.local_addr().unwrap().port();
        let camera = tokio::spawn(fake_camera(cam, "barca", "p@ss"));
        let lport = start(
            "127.0.0.1".into(),
            cport,
            "barca".into(),
            "p@ss".into(),
            |_| {},
        )
        .await
        .unwrap();
        let (sdp, frame) = client_session(lport).await;
        // ffmpeg vede solo l'indirizzo del ponte
        assert!(
            sdp.contains(&format!("rtsp://127.0.0.1:{lport}/stream2/track1")),
            "{sdp}"
        );
        assert_eq!(frame, b"$\x00\x00\x03abc");
        drop(camera);
    }

    #[tokio::test]
    async fn wrong_password_is_reported() {
        let cam = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cport = cam.local_addr().unwrap().port();
        let _camera = tokio::spawn(fake_camera(cam, "barca", "giusta"));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let lport = start(
            "127.0.0.1".into(),
            cport,
            "barca".into(),
            "sbagliata".into(),
            move |e| {
                let _ = tx.send(e);
            },
        )
        .await
        .unwrap();
        let (r, _) = client_session(lport).await;
        assert_eq!(r, "DESCRIBE 401");
        let e = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(e.contains("non accettati"));
        assert!(!e.contains("sbagliata"));
    }
}
