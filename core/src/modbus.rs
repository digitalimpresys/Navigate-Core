//! Scheda relè con Modbus TCP: la Waveshare Modbus POE ETH Relay 16CH ("modbus16relays").
//!
//! Il core è il client: ogni secondo legge le 16 bobine (funzione 01, indirizzi
//! 0x0000-0x000F = relè 1-16) e quando il pannello comanda un'uscita scrive una bobina
//! (funzione 05, FF00 = chiuso, 0000 = aperto). Sulla scheda (firmware V1.523) va scelto il
//! protocollo "Modbus TCP to RTU" con la porta 502 e "Instruction Time out" diverso da 0.
//!
//! La scheda a volte trattiene le risposte per parecchi secondi e poi le manda tutte insieme:
//! le risposte vecchie (numero di transazione diverso) si scartano, e la connessione si chiude
//! solo se la scheda tace per più di `SILENCE`.
//!
//! I comandi arrivano dallo stesso canale delle schede I/O: righe JSON
//! `{"t":"do","ch":N,"on":true|false}` (vedi `io.rs`).

use crate::sources::Input;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const COILS: u16 = 16;
const UNIT: u8 = 1;
const POLL: Duration = Duration::from_secs(1);
/// Attesa massima di una risposta prima di passare alla richiesta successiva.
const TIMEOUT: Duration = Duration::from_secs(3);
/// Senza nessuna risposta valida per tutto questo tempo la scheda si considera scollegata.
const SILENCE: Duration = Duration::from_secs(20);

/// Richiesta Modbus TCP: intestazione MBAP + PDU.
pub fn frame(tid: u16, pdu: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(7 + pdu.len());
    f.extend_from_slice(&tid.to_be_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&((pdu.len() as u16 + 1).to_be_bytes()));
    f.push(UNIT);
    f.extend_from_slice(pdu);
    f
}

pub fn read_coils_pdu() -> Vec<u8> {
    let mut p = vec![0x01];
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&COILS.to_be_bytes());
    p
}

pub fn write_coil_pdu(ch: u16, on: bool) -> Vec<u8> {
    let mut p = vec![0x05];
    p.extend_from_slice(&(ch - 1).to_be_bytes());
    p.extend_from_slice(if on { &[0xff, 0x00] } else { &[0x00, 0x00] });
    p
}

/// Bit delle bobine (risposta alla funzione 01) come stringa "0101…" di 16 caratteri.
pub fn coil_bits(data: &[u8]) -> Option<String> {
    let n = *data.first()? as usize;
    let bytes = data.get(1..1 + n)?;
    Some(
        (0..COILS as usize)
            .map(|i| {
                let on = bytes.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0);
                if on { '1' } else { '0' }
            })
            .collect(),
    )
}

enum Reply {
    Ok(Vec<u8>),
    /// Nessuna risposta in tempo: la connessione resta aperta.
    Late,
}

/// Legge una risposta intera (MBAP + PDU): (numero di transazione, PDU).
async fn read_frame(s: &mut TcpStream) -> Result<(u16, Vec<u8>), String> {
    let mut head = [0u8; 7];
    s.read_exact(&mut head).await.map_err(|e| e.to_string())?;
    let len = u16::from_be_bytes([head[4], head[5]]) as usize;
    if !(2..=260).contains(&len) {
        return Err("risposta Modbus non valida".into());
    }
    let mut body = vec![0u8; len - 1];
    s.read_exact(&mut body).await.map_err(|e| e.to_string())?;
    Ok((u16::from_be_bytes([head[0], head[1]]), body))
}

async fn transact(s: &mut TcpStream, tid: u16, pdu: &[u8]) -> Result<Reply, String> {
    s.write_all(&frame(tid, pdu))
        .await
        .map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let (rtid, body) = match tokio::time::timeout_at(deadline, read_frame(s)).await {
            Err(_) => return Ok(Reply::Late),
            Ok(r) => r?,
        };
        // Risposta a una richiesta precedente arrivata in ritardo: si scarta.
        if rtid != tid {
            continue;
        }
        if body[0] & 0x80 != 0 {
            return Err(format!(
                "eccezione Modbus {}",
                body.get(1).copied().unwrap_or(0)
            ));
        }
        return Ok(Reply::Ok(body));
    }
}

/// `{"t":"do","ch":N,"on":true}` → (N, on)
fn parse_cmd(line: &str) -> Option<(u16, bool)> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v["t"] != "do" {
        return None;
    }
    let ch = v["ch"].as_u64()? as u16;
    (1..=COILS)
        .contains(&ch)
        .then_some((ch, v["on"].as_bool()?))
}

async fn session(input: &Arc<Input>, mut s: TcpStream) -> String {
    let mut rx = input.open_commands();
    let mut tid: u16 = 0;
    let mut tick = tokio::time::interval(POLL);
    let mut last_ok = tokio::time::Instant::now();
    loop {
        tid = tid.wrapping_add(1);
        match transact(&mut s, tid, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) if body[0] == 0x01 => match coil_bits(&body[1..]) {
                Some(bits) => {
                    last_ok = tokio::time::Instant::now();
                    input.io_state("", &bits);
                }
                None => return "risposta alle bobine non valida".into(),
            },
            Ok(Reply::Ok(_)) => return "risposta Modbus inattesa".into(),
            Ok(Reply::Late) => {}
            Err(e) => return e,
        }
        if last_ok.elapsed() > SILENCE {
            return "nessuna risposta".into();
        }
        // Si aspetta il prossimo giro di lettura oppure un comando del pannello.
        let line = tokio::select! {
            _ = tick.tick() => continue,
            l = rx.recv() => l,
        };
        let Some(line) = line else {
            return "canale dei comandi chiuso".into();
        };
        if let Some((ch, on)) = parse_cmd(&line) {
            tid = tid.wrapping_add(1);
            match transact(&mut s, tid, &write_coil_pdu(ch, on)).await {
                Ok(Reply::Ok(_)) => last_ok = tokio::time::Instant::now(),
                // In ritardo: la scheda di solito lo esegue lo stesso, la lettura dopo lo mostra.
                Ok(Reply::Late) => tracing::warn!("modbus: comando relè {ch} senza risposta in tempo"),
                Err(e) => return e,
            }
        }
    }
}

pub async fn run(input: Arc<Input>, addr: String) {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                input.set_connected(true, None);
                let err = session(&input, s).await;
                input.close_commands();
                input.set_connected(false, Some(format!("{addr}: {err}")));
            }
            Ok(Err(e)) => input.set_connected(false, Some(format!("{addr}: {e}"))),
            Err(_) => input.set_connected(false, Some(format!("{addr}: nessuna risposta"))),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames() {
        assert_eq!(
            frame(7, &read_coils_pdu()),
            [0, 7, 0, 0, 0, 6, 1, 1, 0, 0, 0, 16]
        );
        assert_eq!(write_coil_pdu(3, true), [5, 0, 2, 0xff, 0]);
        assert_eq!(write_coil_pdu(16, false), [5, 0, 15, 0, 0]);
        assert_eq!(
            coil_bits(&[2, 0b0000_0101, 0b1000_0000]).unwrap(),
            "1010000000000001"
        );
        assert_eq!(
            parse_cmd(r#"{"t":"do","ch":16,"on":true}"#),
            Some((16, true))
        );
        assert_eq!(parse_cmd(r#"{"t":"do","ch":17,"on":true}"#), None);
    }

    /// Scheda lenta: risponde alla prima richiesta solo dopo la seconda, poi a entrambe
    /// insieme (come la modbus16relays vera). La risposta vecchia va scartata.
    #[tokio::test]
    async fn late_replies_are_skipped() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 12];
            c.read_exact(&mut buf).await.unwrap();
            let t1 = [buf[0], buf[1]];
            c.read_exact(&mut buf).await.unwrap();
            let t2 = [buf[0], buf[1]];
            for (t, b) in [(t1, 0x00u8), (t2, 0x05)] {
                c.write_all(&[t[0], t[1], 0, 0, 0, 5, 1, 1, 2, b, 0]).await.unwrap();
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let mut s = TcpStream::connect(addr).await.unwrap();
        assert!(matches!(transact(&mut s, 1, &read_coils_pdu()).await, Ok(Reply::Late)));
        match transact(&mut s, 2, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) => {
                assert_eq!(coil_bits(&body[1..]).unwrap(), "1010000000000000")
            }
            _ => panic!("attesa la risposta 2"),
        }
    }
}
