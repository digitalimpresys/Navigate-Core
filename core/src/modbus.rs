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
//! Con `rtu = true` nel core.toml la scheda resta in modo trasparente (protocollo "None",
//! porta 4196 di fabbrica) e si parla Modbus RTU (unità, PDU, CRC16) dentro la connessione TCP.
//!
//! I comandi arrivano dallo stesso canale delle schede I/O: righe JSON
//! `{"t":"do","ch":N,"on":true|false}` (vedi `io.rs`).

use crate::sources::Input;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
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

/// La scheda dopo un'interruzione di corrente riparte con tutti i relè aperti. Il core ricorda
/// l'ultimo stato letto in `<dati>/rele-servizi.txt` e, alla prima lettura dopo un collegamento,
/// rimette i relè che non corrispondono (come la 8DI8DO col suo firmware).
static STATE_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn init(data_dir: Option<&PathBuf>) {
    *STATE_FILE.lock().unwrap() = data_dir.map(|d| d.join("rele-servizi.txt"));
}

fn saved_bits() -> Option<String> {
    let p = STATE_FILE.lock().unwrap().clone()?;
    let s = std::fs::read_to_string(p).ok()?.trim().to_string();
    (s.len() == COILS as usize && s.chars().all(|c| c == '0' || c == '1')).then_some(s)
}

fn save_bits(bits: &str) {
    if let Some(p) = STATE_FILE.lock().unwrap().clone() {
        crate::bgwrite::write(p, bits.as_bytes().to_vec());
    }
}

/// Relè da rimettere: (canale 1…16, acceso) dove lo stato letto differisce da quello ricordato.
pub fn restore_plan(read: &str, saved: &str) -> Vec<(u16, bool)> {
    read.chars()
        .zip(saved.chars())
        .enumerate()
        .filter(|(_, (r, s))| r != s)
        .map(|(i, (_, s))| (i as u16 + 1, s == '1'))
        .collect()
}

/// Il relè va riacceso dopo un blackout della scheda? Nel Setup (Ingressi e uscite, editor
/// dell'uscita) si può scegliere "Resta spento": `panel.channels.A<n>.power = "off"`.
pub fn keeps_power(panel: &serde_json::Value, ch: u16) -> bool {
    panel["channels"][format!("A{ch}")]["power"] != "off"
}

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

/// CRC16 Modbus (polinomio 0xA001), in coda alla trama con il byte basso prima.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Richiesta Modbus RTU: unità + PDU + CRC.
pub fn rtu_frame(pdu: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(3 + pdu.len());
    f.push(UNIT);
    f.extend_from_slice(pdu);
    let c = crc16(&f);
    f.extend_from_slice(&c.to_le_bytes());
    f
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

/// Il processore dei relè della modbus16relays (firmware V1.523) a ogni accensione si ferma nel
/// menu del suo bootloader ("Main Menu … Execute the user application ---- 4") invece di avviare
/// il programma Modbus, e a ogni richiesta risponde "Invalid Number !" più il menu. Si
/// riconosce dal testo e si sceglie "4": il programma parte e i relè restano come sono.
const BOOT_START: &[u8] = b"4";
const BOOT_QUIET: Duration = Duration::from_millis(300);

/// Una risposta dal lato seriale della scheda in modo trasparente.
enum RtuRead {
    /// PDU (funzione + dati), CRC già controllato.
    Frame(Vec<u8>),
    /// Testo invece di una trama Modbus (menu del bootloader o altro).
    Text(Vec<u8>),
}

/// Testo del bootloader della scheda relè.
pub fn is_boot_menu(t: &[u8]) -> bool {
    let t = String::from_utf8_lossy(t);
    t.starts_with("Inv") || t.contains("Main Menu") || t.contains("user application")
}

/// Legge una risposta RTU: la lunghezza dipende dalla funzione. Controlla il CRC.
async fn read_rtu(s: &mut TcpStream) -> Result<RtuRead, String> {
    let mut f = vec![0u8; 1];
    s.read_exact(&mut f).await.map_err(|e| e.to_string())?;
    if f[0] != UNIT {
        // Non è una trama Modbus: si raccoglie il testo finché la scheda tace.
        let mut buf = [0u8; 512];
        while f.len() < 4096 {
            match tokio::time::timeout(BOOT_QUIET, s.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => f.extend_from_slice(&buf[..n]),
                Ok(Ok(_)) => return Err("connessione chiusa dalla scheda".into()),
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => break,
            }
        }
        return Ok(RtuRead::Text(f));
    }
    f.push(0);
    s.read_exact(&mut f[1..2])
        .await
        .map_err(|e| e.to_string())?;
    let rest = match f[1] {
        fc if fc & 0x80 != 0 => 3,
        0x01 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n).await.map_err(|e| e.to_string())?;
            f.push(n[0]);
            n[0] as usize + 2
        }
        0x05 | 0x0f => 6,
        _ => return Err("risposta Modbus RTU non valida".into()),
    };
    let start = f.len();
    f.resize(start + rest, 0);
    s.read_exact(&mut f[start..])
        .await
        .map_err(|e| e.to_string())?;
    let n = f.len() - 2;
    if crc16(&f[..n]).to_le_bytes() != [f[n], f[n + 1]] {
        return Err("CRC Modbus RTU sbagliato".into());
    }
    Ok(RtuRead::Frame(f[1..n].to_vec()))
}

fn drain(s: &mut TcpStream) -> Result<(), String> {
    let mut junk = [0u8; 256];
    while let Ok(n) = s.try_read(&mut junk) {
        if n == 0 {
            return Err("connessione chiusa dalla scheda".into());
        }
    }
    Ok(())
}

async fn transact_rtu(s: &mut TcpStream, pdu: &[u8]) -> Result<Reply, String> {
    // Byte rimasti da una risposta arrivata in ritardo: si buttano prima di chiedere di nuovo.
    drain(s)?;
    s.write_all(&rtu_frame(pdu))
        .await
        .map_err(|e| e.to_string())?;
    let body = match tokio::time::timeout(TIMEOUT, read_rtu(s)).await {
        Err(_) => return Ok(Reply::Late),
        Ok(Ok(RtuRead::Frame(b))) => b,
        Ok(Ok(RtuRead::Text(t))) => {
            if is_boot_menu(&t) {
                tracing::warn!("modbus: scheda relè ferma nel bootloader, avvio il programma (4)");
                s.write_all(BOOT_START).await.map_err(|e| e.to_string())?;
                tokio::time::sleep(Duration::from_millis(1500)).await;
                drain(s)?;
            }
            return Ok(Reply::Late);
        }
        Ok(Err(e)) => return Err(e),
    };
    if body[0] & 0x80 != 0 {
        return Err(format!(
            "eccezione Modbus {}",
            body.get(1).copied().unwrap_or(0)
        ));
    }
    Ok(Reply::Ok(body))
}

async fn transact(s: &mut TcpStream, rtu: bool, tid: u16, pdu: &[u8]) -> Result<Reply, String> {
    if rtu {
        return transact_rtu(s, pdu).await;
    }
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

async fn session(input: &Arc<Input>, mut s: TcpStream, rtu: bool) -> String {
    let mut rx = input.open_commands();
    let mut tid: u16 = 0;
    let mut tick = tokio::time::interval(POLL);
    let mut last_ok = tokio::time::Instant::now();
    let mut restored = false;
    let mut last_saved = saved_bits();
    loop {
        tid = tid.wrapping_add(1);
        match transact(&mut s, rtu, tid, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) if body[0] == 0x01 => match coil_bits(&body[1..]) {
                Some(bits) => {
                    last_ok = tokio::time::Instant::now();
                    if !restored {
                        restored = true;
                        let panel = crate::setup::section("panel");
                        let plan: Vec<_> = last_saved
                            .as_deref()
                            .map(|saved| restore_plan(&bits, saved))
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|&(ch, on)| !on || keeps_power(&panel, ch))
                            .collect();
                        if !plan.is_empty() {
                            tracing::info!(
                                "modbus: la scheda relè è ripartita diversa da prima, rimetto {} relè",
                                plan.len()
                            );
                            for (ch, on) in plan {
                                tid = tid.wrapping_add(1);
                                if let Err(e) =
                                    transact(&mut s, rtu, tid, &write_coil_pdu(ch, on)).await
                                {
                                    return e;
                                }
                            }
                            // La lettura dopo mostra lo stato vero.
                            continue;
                        }
                    }
                    input.io_state("", &bits);
                    if last_saved.as_deref() != Some(bits.as_str()) {
                        save_bits(&bits);
                        last_saved = Some(bits);
                    }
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
            match transact(&mut s, rtu, tid, &write_coil_pdu(ch, on)).await {
                Ok(Reply::Ok(_)) => last_ok = tokio::time::Instant::now(),
                // In ritardo: la scheda di solito lo esegue lo stesso, la lettura dopo lo mostra.
                Ok(Reply::Late) => {
                    tracing::warn!("modbus: comando relè {ch} senza risposta in tempo")
                }
                Err(e) => return e,
            }
        }
    }
}

/// `rtu`: Modbus RTU dentro TCP (scheda in modo trasparente). Vale anche per ogni porta che non
/// sia la 502 del "Modbus TCP to RTU": la 4196 di fabbrica è il modo trasparente.
pub async fn run(input: Arc<Input>, addr: String, rtu: bool) {
    let rtu = rtu || !addr.ends_with(":502");
    loop {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                input.set_connected(true, None);
                let err = session(&input, s, rtu).await;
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
                c.write_all(&[t[0], t[1], 0, 0, 0, 5, 1, 1, 2, b, 0])
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let mut s = TcpStream::connect(addr).await.unwrap();
        assert!(matches!(
            transact(&mut s, false, 1, &read_coils_pdu()).await,
            Ok(Reply::Late)
        ));
        match transact(&mut s, false, 2, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) => {
                assert_eq!(coil_bits(&body[1..]).unwrap(), "1010000000000000")
            }
            _ => panic!("attesa la risposta 2"),
        }
    }

    #[test]
    fn rtu_frames() {
        // Esempio della wiki Waveshare: tutti i relè accesi = 01 05 00 FF FF 00 BC 0A
        assert_eq!(
            rtu_frame(&[0x05, 0x00, 0xff, 0xff, 0x00]),
            [0x01, 0x05, 0x00, 0xff, 0xff, 0x00, 0xbc, 0x0a]
        );
    }

    #[tokio::test]
    async fn rtu_read_coils() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 8];
            c.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf.to_vec(), rtu_frame(&read_coils_pdu()));
            let mut r = vec![1u8, 1, 2, 0x01, 0x80];
            let crc = crc16(&r);
            r.extend_from_slice(&crc.to_le_bytes());
            c.write_all(&r).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let mut s = TcpStream::connect(addr).await.unwrap();
        match transact(&mut s, true, 0, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) => {
                assert_eq!(coil_bits(&body[1..]).unwrap(), "1000000000000001")
            }
            _ => panic!("attesa la risposta RTU"),
        }
    }

    /// Scheda ferma nel bootloader: alla richiesta risponde col menu, il core manda "4", poi la
    /// lettura successiva va.
    #[tokio::test]
    async fn rtu_boot_menu_starts_program() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 8];
            c.read_exact(&mut buf).await.unwrap();
            c.write_all(b"Invalid Number ! ==> The number should be either 1, 2, 3 or 4\r\n=== Main Menu ===\r\n")
                .await
                .unwrap();
            let mut k = [0u8; 1];
            c.read_exact(&mut k).await.unwrap();
            assert_eq!(&k, b"4");
            c.write_all(b"Start program execution......\r\n")
                .await
                .unwrap();
            c.read_exact(&mut buf).await.unwrap();
            let mut r = vec![1u8, 1, 2, 0, 0];
            let crc = crc16(&r);
            r.extend_from_slice(&crc.to_le_bytes());
            c.write_all(&r).await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let mut s = TcpStream::connect(addr).await.unwrap();
        assert!(matches!(
            transact(&mut s, true, 0, &read_coils_pdu()).await,
            Ok(Reply::Late)
        ));
        match transact(&mut s, true, 0, &read_coils_pdu()).await {
            Ok(Reply::Ok(body)) => assert_eq!(coil_bits(&body[1..]).unwrap(), "0".repeat(16)),
            _ => panic!("attesa la lettura dopo l'avvio"),
        }
    }

    #[test]
    fn restore() {
        assert_eq!(
            restore_plan("0000000000000000", "1000000000000001"),
            vec![(1, true), (16, true)]
        );
        assert_eq!(
            restore_plan("0100000000000000", "0000000000000000"),
            vec![(2, false)]
        );
        assert!(restore_plan("1010000000000000", "1010000000000000").is_empty());
    }

    #[test]
    fn power_off_channels() {
        let p = serde_json::json!({"channels": {"A3": {"power": "off"}, "A4": {"name": "x"}}});
        assert!(!keeps_power(&p, 3));
        assert!(keeps_power(&p, 4));
        assert!(keeps_power(&serde_json::json!({}), 1));
    }
}
