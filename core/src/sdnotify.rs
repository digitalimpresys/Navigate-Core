//! Avvisi a systemd (fase 7, kiosk di produzione): "sono pronto" quando il server ascolta, e il
//! "cane da guardia" (watchdog). Se il core si blocca e non risponde più, systemd smette di
//! ricevere il segnale e lo riavvia. Il segnale parte solo se il server web risponde davvero a
//! una richiesta: un core vivo ma sordo conta come bloccato.
//! Fuori da systemd (NOTIFY_SOCKET assente) non fa niente.

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::warn;

/// Manda un messaggio a systemd (es. "READY=1"). Restituisce false se non c'è systemd.
pub fn notify(msg: &str) -> bool {
    match std::env::var("NOTIFY_SOCKET") {
        Ok(path) => notify_to(&path, msg),
        Err(_) => false,
    }
}

fn notify_to(path: &str, msg: &str) -> bool {
    let sock = match std::os::unix::net::UnixDatagram::unbound() {
        Ok(s) => s,
        Err(_) => return false,
    };
    let r = if let Some(abs) = path.strip_prefix('@') {
        // socket "astratto" di Linux
        use std::os::linux::net::SocketAddrExt;
        match std::os::unix::net::SocketAddr::from_abstract_name(abs.as_bytes()) {
            Ok(a) => sock.send_to_addr(msg.as_bytes(), &a),
            Err(e) => Err(e),
        }
    } else {
        sock.send_to(msg.as_bytes(), path)
    };
    r.is_ok()
}

/// Ogni quanto mandare il segnale: metà del tempo chiesto da systemd (WATCHDOG_USEC).
fn interval() -> Option<Duration> {
    let usec: u64 = std::env::var("WATCHDOG_USEC").ok()?.parse().ok()?;
    if let Ok(pid) = std::env::var("WATCHDOG_PID")
        && pid.parse::<u32>().ok()? != std::process::id()
    {
        return None;
    }
    Some(Duration::from_micros(usec / 2).max(Duration::from_secs(1)))
}

/// Indirizzo da usare per chiamare se stessi (0.0.0.0 → 127.0.0.1).
fn self_addr(listen: &str) -> String {
    match listen.rsplit_once(':') {
        Some((h, p)) if h == "0.0.0.0" || h == "[::]" || h.is_empty() => format!("127.0.0.1:{p}"),
        _ => listen.to_string(),
    }
}

/// Il server web risponde? Una richiesta leggera a /api/v1/info, con tempo massimo.
async fn alive(addr: &str, timeout: Duration) -> bool {
    let probe = async {
        let mut s = tokio::net::TcpStream::connect(addr).await.ok()?;
        s.write_all(b"GET /api/v1/info HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .ok()?;
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).await.ok()?;
        Some(buf.starts_with(b"HTTP/1.") && &buf[9..12] == b"200")
    };
    matches!(tokio::time::timeout(timeout, probe).await, Ok(Some(true)))
}

/// Da chiamare quando il server è in ascolto: dice "pronto" e, se systemd lo chiede, avvia il
/// cane da guardia.
pub fn ready(listen: &str) {
    if !notify("READY=1") {
        return;
    }
    let Some(every) = interval() else { return };
    let addr = self_addr(listen);
    tokio::spawn(async move {
        let mut fails = 0u32;
        loop {
            tokio::time::sleep(every).await;
            if alive(&addr, every.min(Duration::from_secs(5))).await {
                fails = 0;
                notify("WATCHDOG=1");
            } else {
                fails += 1;
                if fails == 1 {
                    warn!("cane da guardia: il server web non risponde, niente segnale a systemd");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirizzo_per_chiamarsi() {
        assert_eq!(self_addr("0.0.0.0:8080"), "127.0.0.1:8080");
        assert_eq!(self_addr("192.168.1.5:80"), "192.168.1.5:80");
    }

    #[test]
    fn avviso_arriva_al_socket() {
        let dir = std::env::temp_dir().join(format!("sdn-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("notify");
        let _ = std::fs::remove_file(&p);
        let rx = std::os::unix::net::UnixDatagram::bind(&p).unwrap();
        assert!(notify_to(p.to_str().unwrap(), "READY=1"));
        let mut b = [0u8; 16];
        let n = rx.recv(&mut b).unwrap();
        assert_eq!(&b[..n], b"READY=1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
