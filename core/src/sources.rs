//! Ingressi NMEA 0183: seriale/USB, UDP, TCP. Ogni sorgente si riconnette da sola.

use crate::bus::{Bus, Source, now_ms};
use crate::config::{SourceCfg, SourceKind};
use crate::nmea0183;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::{TcpStream, UdpSocket};
use tracing::{info, warn};

const RETRY: Duration = Duration::from_secs(3);
/// Un gateway TCP che tace così a lungo è considerato perso: si riconnette.
const TCP_IDLE: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 512;

/// Stato di una sorgente, mostrato in Impostazioni e su /api/v1/info.
#[derive(Default)]
pub struct Stats {
    connected: AtomicBool,
    sentences: AtomicU64,
    errors: AtomicU64,
    unsupported: AtomicU64,
    last_ms: AtomicU64,
    last_error: Mutex<Option<String>>,
}

#[derive(Serialize)]
pub struct StatsView {
    pub name: String,
    pub kind: String,
    pub priority: u8,
    pub connected: bool,
    pub sentences: u64,
    pub errors: u64,
    pub unsupported: u64,
    /// Millisecondi dall'ultima frase valida (null se mai ricevuta).
    pub last_age_ms: Option<u64>,
    pub last_error: Option<String>,
}

pub struct Input {
    pub source: Source,
    pub label: String,
    pub stats: Arc<Stats>,
    bus: Arc<Bus>,
}

impl Input {
    pub fn new(bus: Arc<Bus>, source: Source, label: String) -> Arc<Self> {
        Arc::new(Self {
            source,
            label,
            stats: Arc::default(),
            bus,
        })
    }

    /// Gestisce una riga ricevuta: parsing e pubblicazione sul bus.
    pub fn line(&self, raw: &[u8]) {
        let Ok(text) = std::str::from_utf8(raw) else {
            self.stats.errors.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        match nmea0183::parse(text) {
            Ok(updates) => {
                self.stats.sentences.fetch_add(1, Ordering::Relaxed);
                self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
                if !updates.is_empty() {
                    self.bus.publish(&self.source, updates);
                }
            }
            Err(nmea0183::Error::Unsupported) => {
                self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn set_connected(&self, on: bool, error: Option<String>) {
        let was = self.stats.connected.swap(on, Ordering::Relaxed);
        let mut last = self.stats.last_error.lock().unwrap();
        if on && !was {
            info!("{}: collegato ({})", self.source.name, self.label);
        }
        if let Some(e) = &error {
            // Lo stesso errore a ogni tentativo finirebbe nel log ogni 3 secondi.
            if last.as_deref() != Some(e.as_str()) {
                warn!("{}: {e}", self.source.name);
            }
        }
        if error.is_some() || on {
            *last = error;
        }
    }

    pub fn view(&self) -> StatsView {
        let s = &self.stats;
        let last = s.last_ms.load(Ordering::Relaxed);
        StatsView {
            name: self.source.name.to_string(),
            kind: self.label.clone(),
            priority: self.source.priority,
            connected: s.connected.load(Ordering::Relaxed),
            sentences: s.sentences.load(Ordering::Relaxed),
            errors: s.errors.load(Ordering::Relaxed),
            unsupported: s.unsupported.load(Ordering::Relaxed),
            last_age_ms: (last > 0).then(|| now_ms().saturating_sub(last)),
            last_error: s.last_error.lock().unwrap().clone(),
        }
    }
}

pub fn spawn(bus: Arc<Bus>, cfg: &SourceCfg) -> Arc<Input> {
    let input = Input::new(bus, Source::new(&cfg.name, cfg.priority), cfg.kind.label());
    let task = input.clone();
    let kind = cfg.kind.clone();
    tokio::spawn(async move {
        match kind {
            SourceKind::Serial { device, baud } => run_serial(task, device, baud).await,
            SourceKind::Udp { listen } => run_udp(task, listen).await,
            SourceKind::Tcp { connect } => run_tcp(task, connect).await,
        }
    });
    input
}

async fn run_serial(input: Arc<Input>, device: String, baud: u32) {
    use tokio_serial::SerialPortBuilderExt;
    loop {
        match tokio_serial::new(&device, baud).open_native_async() {
            Ok(port) => {
                input.set_connected(true, None);
                let err = read_lines(port, &input, None).await;
                input.set_connected(false, Some(format!("{device}: {err}")));
            }
            Err(e) => input.set_connected(false, Some(format!("{device}: {e}"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn run_tcp(input: Arc<Input>, addr: String) {
    loop {
        match TcpStream::connect(&addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                input.set_connected(true, None);
                let err = read_lines(stream, &input, Some(TCP_IDLE)).await;
                input.set_connected(false, Some(format!("{addr}: {err}")));
            }
            Err(e) => input.set_connected(false, Some(format!("{addr}: {e}"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn run_udp(input: Arc<Input>, addr: String) {
    loop {
        match UdpSocket::bind(&addr).await {
            Ok(sock) => {
                let _ = sock.set_broadcast(true);
                input.set_connected(true, None);
                let mut buf = vec![0u8; 65536];
                loop {
                    match sock.recv_from(&mut buf).await {
                        Ok((n, _)) => {
                            for line in buf[..n].split(|b| *b == b'\n' || *b == b'\r') {
                                input.line(line);
                            }
                        }
                        Err(e) => {
                            input.set_connected(false, Some(format!("{addr}: {e}")));
                            break;
                        }
                    }
                }
            }
            Err(e) => input.set_connected(false, Some(format!("{addr}: {e}"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Legge righe terminate da `\n` (o `\r`) finché lo stream non si chiude o va in errore.
async fn read_lines<R: AsyncRead + Unpin>(
    mut r: R,
    input: &Input,
    idle: Option<Duration>,
) -> String {
    let mut buf = [0u8; 4096];
    let mut line: Vec<u8> = Vec::with_capacity(MAX_LINE);
    loop {
        let read = r.read(&mut buf);
        let n = match idle {
            Some(t) => match tokio::time::timeout(t, read).await {
                Ok(r) => r,
                Err(_) => return format!("nessun dato da {} s", t.as_secs()),
            },
            None => read.await,
        };
        let n = match n {
            Ok(0) => return "collegamento chiuso".into(),
            Ok(n) => n,
            Err(e) => return e.to_string(),
        };
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !line.is_empty() {
                    input.line(&line);
                    line.clear();
                }
            } else if line.len() < MAX_LINE {
                line.push(b);
            }
        }
    }
}
