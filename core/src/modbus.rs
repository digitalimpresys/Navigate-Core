//! Scheda relè con Modbus TCP: la Waveshare Modbus POE ETH Relay 16CH ("modbus16relays").
//!
//! Il core è il client: ogni mezzo secondo legge le 16 bobine (funzione 01, indirizzi
//! 0x0000-0x000F = relè 1-16) e quando il pannello comanda un'uscita scrive una bobina
//! (funzione 05, FF00 = chiuso, 0000 = aperto). Sulla scheda va scelto il protocollo
//! "Modbus TCP" (porta 502) nelle impostazioni avanzate (VirCom o pagina web).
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
const POLL: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(3);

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

async fn transact(s: &mut TcpStream, tid: u16, pdu: &[u8]) -> Result<Vec<u8>, String> {
    s.write_all(&frame(tid, pdu))
        .await
        .map_err(|e| e.to_string())?;
    let mut head = [0u8; 7];
    tokio::time::timeout(TIMEOUT, s.read_exact(&mut head))
        .await
        .map_err(|_| "nessuna risposta".to_string())?
        .map_err(|e| e.to_string())?;
    let len = u16::from_be_bytes([head[4], head[5]]) as usize;
    if !(2..=260).contains(&len) {
        return Err("risposta Modbus non valida".into());
    }
    let mut body = vec![0u8; len - 1];
    tokio::time::timeout(TIMEOUT, s.read_exact(&mut body))
        .await
        .map_err(|_| "risposta incompleta".to_string())?
        .map_err(|e| e.to_string())?;
    if u16::from_be_bytes([head[0], head[1]]) != tid {
        return Err("risposta Modbus fuori sequenza".into());
    }
    if body[0] & 0x80 != 0 {
        return Err(format!(
            "eccezione Modbus {}",
            body.get(1).copied().unwrap_or(0)
        ));
    }
    Ok(body)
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
    loop {
        tid = tid.wrapping_add(1);
        match transact(&mut s, tid, &read_coils_pdu()).await {
            Ok(body) if body[0] == 0x01 => match coil_bits(&body[1..]) {
                Some(bits) => input.io_state("", &bits),
                None => return "risposta alle bobine non valida".into(),
            },
            Ok(_) => return "risposta Modbus inattesa".into(),
            Err(e) => return e,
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
            if let Err(e) = transact(&mut s, tid, &write_coil_pdu(ch, on)).await {
                return e;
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
}
