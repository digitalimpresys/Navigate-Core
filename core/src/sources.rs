//! Ingressi NMEA 0183: seriale/USB, UDP, TCP. Ogni sorgente si riconnette da sola.

use crate::bus::{Bus, Source, now_ms};
use crate::config::{SourceCfg, SourceKind};
use crate::lora::node::{ModemLink, Node};
use crate::nmea0183;
use crate::nmea2000;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tracing::{info, warn};

const RETRY: Duration = Duration::from_secs(3);
/// Un gateway TCP che tace così a lungo è considerato perso: si riconnette.
const TCP_IDLE: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 512;
const MODEM_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Tempo massimo per la risposta a un TX (TXOK, TXERR, BUSY, DUTY): un pacchetto pieno sta in
/// aria meno di un secondo.
const MODEM_TX_REPLY_MS: u64 = 5_000;
/// Tempo massimo per il READY dopo l'apertura della porta.
const MODEM_READY_TIMEOUT: Duration = Duration::from_secs(20);

/// Stato di una sorgente, mostrato in Impostazioni e su /api/v1/info.
#[derive(Default)]
pub struct Stats {
    connected: AtomicBool,
    sentences: AtomicU64,
    errors: AtomicU64,
    unsupported: AtomicU64,
    last_ms: AtomicU64,
    last_error: Mutex<Option<String>>,
    device_info: Mutex<Option<String>>,
    lora_packets: AtomicU64,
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
    /// Riga READY del modem Heltec (versione, id del nodo, radio).
    pub device_info: Option<String>,
    /// Pacchetti LoRa ricevuti dal modem (barche Navigate vicine).
    pub lora_packets: u64,
}

pub struct Input {
    pub source: Source,
    pub label: String,
    pub stats: Arc<Stats>,
    bus: Arc<Bus>,
    /// Solo per il modem Heltec: il nodo LoRa e il collegamento per trasmettere.
    lora: Option<(Arc<Mutex<Node>>, Arc<ModemLink>)>,
    /// Frame NMEA 2000 che arrivano da una scheda I/O (ponte CAN → Ethernet).
    n2k_asm: Mutex<nmea2000::Assembler>,
    /// Scheda I/O collegata: righe di comando da mandarle (uscite).
    io_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
    /// Scheda I/O: ultimo stato ricevuto (ingressi, uscite), "" finché non arriva.
    io_bits: Mutex<(String, String)>,
}

/// Le schede I/O configurate, per nome (es. "master" = 8DI8DO).
static IO_BOARDS: Mutex<Vec<Arc<Input>>> = Mutex::new(Vec::new());

pub fn io_board(name: &str) -> Option<Arc<Input>> {
    IO_BOARDS
        .lock()
        .unwrap()
        .iter()
        .find(|i| *i.source.name == *name)
        .cloned()
}

/// Scheda I/O comandata dal Setup (hardware.rs): la si registra una volta, anche spenta.
pub(crate) fn register_io_board(input: Arc<Input>) {
    IO_BOARDS.lock().unwrap().push(input);
}

pub fn io_boards() -> Vec<Arc<Input>> {
    IO_BOARDS.lock().unwrap().clone()
}

impl Input {
    pub fn new(bus: Arc<Bus>, source: Source, label: String) -> Arc<Self> {
        Arc::new(Self {
            source,
            label,
            stats: Arc::default(),
            bus,
            lora: None,
            n2k_asm: Mutex::default(),
            io_tx: Mutex::default(),
            io_bits: Mutex::default(),
        })
    }

    /// Manda una riga alla scheda I/O; false se la scheda non è collegata.
    pub fn io_send(&self, line: String) -> bool {
        self.io_tx
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| tx.send(line).is_ok())
    }

    /// Apre il canale dei comandi verso la scheda (chiamato a ogni nuovo collegamento).
    pub(crate) fn open_commands(&self) -> mpsc::UnboundedReceiver<String> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.io_tx.lock().unwrap() = Some(tx);
        rx
    }

    /// Scheda persa: niente comandi e stato sconosciuto.
    pub(crate) fn close_commands(&self) {
        *self.io_tx.lock().unwrap() = None;
        *self.io_bits.lock().unwrap() = Default::default();
    }

    /// Stato letto da una scheda (ingressi, uscite): lo ricorda e lo pubblica sul bus.
    pub(crate) fn io_state(&self, di: &str, dout: &str) {
        *self.io_bits.lock().unwrap() = (di.to_string(), dout.to_string());
        let base = format!("io.{}", self.source.name);
        let mut updates: Vec<(String, serde_json::Value)> = Vec::new();
        for (key, bits) in [("di", di), ("do", dout)] {
            for (i, c) in bits.chars().take(16).enumerate() {
                updates.push((format!("{base}.{key}{}", i + 1), (c == '1').into()));
            }
        }
        self.stats.sentences.fetch_add(1, Ordering::Relaxed);
        self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
        self.bus.publish(&self.source, updates);
    }

    /// Ultimo stato della scheda I/O: (ingressi, uscite) come stringhe di 0 e 1.
    pub fn io_bits(&self) -> (String, String) {
        self.io_bits.lock().unwrap().clone()
    }

    /// Riga dal modem Heltec (Navplotter-Linux docs/PROTOCOL.md §10): `GPS <frase>` e
    /// `IMU <frase>` sono NMEA; `READY` identifica la scheda; `RX`/`TX...` sono la radio LoRa.
    pub fn modem_line(&self, raw: &[u8]) {
        let Ok(text) = std::str::from_utf8(raw) else {
            return;
        };
        let text = text.trim();
        let lora = self.lora.as_ref();
        if let Some(nmea) = text.strip_prefix("GPS ") {
            self.line(nmea.as_bytes());
        } else if let Some(nmea) = text.strip_prefix("IMU ") {
            // giroscopio Esp-Now: corretto secondo il montaggio. Con il giroscopio via cavo
            // scelto nel Setup quello senza fili non conta (due sensori darebbero due prue).
            if crate::hardware::gyro_is_ethernet() {
                self.count_only();
                return;
            }
            self.parse_and_publish(nmea.as_bytes(), true);
        } else if let Some(nmea) = text.strip_prefix("N2K ") {
            self.bridge_line(nmea);
        } else if text.starts_with("# n2k ") {
            crate::n2kbridge::on_line(text);
        } else if text.starts_with("# imu ") {
            if !cfg!(test) {
                crate::imupair::on_line(text);
            }
        } else if text.starts_with("READY") {
            info!("{}: {text}", self.source.name);
            *self.stats.device_info.lock().unwrap() = Some(text.to_string());
            // (nei test lo stato del giroscopio è dei test suoi)
            if !cfg!(test) {
                crate::imupair::on_ready(text);
                crate::n2kbridge::on_ready(text);
            }
            if let Some((node, link)) = lora {
                let id = text
                    .split_whitespace()
                    .nth(2)
                    .and_then(|h| u32::from_str_radix(h, 16).ok());
                *link.info.lock().unwrap() = text.to_string();
                link.tx_waiting_ms.store(0, Ordering::Relaxed);
                let mut n = node.lock().unwrap();
                // La scheda si è riavviata da sola: la risposta a un TX non arriverà più.
                n.on_tx_done(false);
                n.on_modem_ready(id);
                link.ready.store(true, Ordering::Relaxed);
            }
        } else if let Some(rest) = text.strip_prefix("RX ") {
            self.stats.lora_packets.fetch_add(1, Ordering::Relaxed);
            let mut parts = rest.split_whitespace();
            let data = parts.next().and_then(hex_bytes);
            let rssi = parts
                .next()
                .and_then(|r| r.parse::<f64>().ok())
                .unwrap_or(0.0);
            if self.demo_muted() {
                return;
            }
            if let (Some(data), Some((node, _))) = (data, lora) {
                node.lock()
                    .unwrap()
                    .on_packet(&data, rssi, crate::lora::mono());
            }
        } else if text == "TXOK" {
            if let Some((node, link)) = lora {
                link.tx_waiting_ms.store(0, Ordering::Relaxed);
                node.lock().unwrap().on_tx_done(true);
            }
        } else if text.starts_with("TXERR") || text.starts_with("BUSY") || text.starts_with("DUTY")
        {
            info!("{}: {text}", self.source.name);
            if let Some((node, link)) = lora {
                link.tx_waiting_ms.store(0, Ordering::Relaxed);
                node.lock().unwrap().on_tx_done(false);
            }
        } else if text.starts_with("# hub: Heltec lost") {
            // Heltec senza fili: la 8DI8DO non la sente più. Si torna a chiedere INFO; quando
            // ricompare manda READY e la radio del nodo riparte.
            info!("{}: {text}", self.source.name);
            if let Some((node, link)) = lora {
                link.ready.store(false, Ordering::Relaxed);
                link.tx_waiting_ms.store(0, Ordering::Relaxed);
                node.lock().unwrap().on_tx_done(false);
            }
        }
    }

    /// Modalità dimostrazione accesa e questo non è il simulatore: i dati dei sensori veri
    /// (GPS, giroscopio, NMEA 2000, AIS, barche LoRa) non vanno sugli schermi, altrimenti la
    /// barca resterebbe dov'è invece di girare nel Golfo di Trieste. Si contano soltanto, così
    /// il Setup mostra lo stesso la sorgente collegata.
    fn demo_muted(&self) -> bool {
        muted_in_demo(crate::demo::active(), &self.source.name)
    }

    fn count_only(&self) {
        self.stats.sentences.fetch_add(1, Ordering::Relaxed);
        self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
    }

    /// Gestisce una riga NMEA ricevuta: parsing e pubblicazione sul bus.
    pub fn line(&self, raw: &[u8]) {
        self.parse_and_publish(raw, false);
    }

    /// Frase del ponte NMEA 2000 passata dalla Heltec (n2kbridge.rs): strumenti e navi AIS.
    fn bridge_line(&self, nmea: &str) {
        self.count_only();
        // Il segnale del ponte non è un dato: dice solo che il ponte è acceso.
        if crate::n2kbridge::on_hello(nmea) || !crate::hardware::n2k_from("heltec") {
            return;
        }
        crate::hardware::n2k_seen();
        if self.demo_muted() || !crate::hardware::n2k_allowed() {
            return;
        }
        if nmea.starts_with('!') {
            if crate::hardware::ais_allowed() {
                crate::ais::feed_0183(nmea);
            }
            return;
        }
        match nmea0183::parse(nmea) {
            // Il ponte manda anche la frase di taratura del giroscopio, ma non è un giroscopio.
            Ok(mut updates) => {
                updates.retain(|(p, _)| *p != "sys.imu.calibration");
                if !updates.is_empty() {
                    let source = Source::new(
                        crate::n2kbridge::SOURCE_NAME,
                        self.source.priority.saturating_add(1),
                    );
                    self.bus.publish(&source, updates);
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

    /// Riga del giroscopio via cavo (ESP32-S3-ETH, `firmware/gyro-eth`): le stesse frasi del
    /// giroscopio Esp-Now, corrette secondo il montaggio; `$PNVETH` identifica la scheda.
    pub(crate) fn imu_line(&self, raw: &[u8]) {
        if let Ok(t) = std::str::from_utf8(raw)
            && let Some(rest) = t.trim().strip_prefix("$PNVETH,")
        {
            let f: Vec<&str> = rest.split(['*', ',']).collect();
            if f.len() >= 4 {
                let sensor = if f[3] == "1" {
                    "BNO08x ok"
                } else {
                    "BNO08x non trovato"
                };
                self.set_device_info(Some(format!(
                    "ESP32-S3-ETH fw {} · {} · {} · {sensor}",
                    f[0], f[1], f[2]
                )));
            }
            return;
        }
        self.parse_and_publish(raw, true);
    }

    fn parse_and_publish(&self, raw: &[u8], imu: bool) {
        let Ok(text) = std::str::from_utf8(raw) else {
            self.stats.errors.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        // "Guida col giroscopio": in dimostrazione passa solo la prua del giroscopio vero.
        if self.demo_muted() && !(imu && crate::demo::gyro_steer()) {
            self.count_only();
            return;
        }
        // Setup → Configurazione → AIS "No": le navi vere non si usano (la demo sì).
        if text.starts_with('!')
            && !crate::hardware::ais_allowed()
            && &*self.source.name != crate::sim::SOURCE_NAME
        {
            self.count_only();
            return;
        }
        if text.starts_with('!') && crate::ais::feed_0183(text) {
            self.stats.sentences.fetch_add(1, Ordering::Relaxed);
            self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
            return;
        }
        match nmea0183::parse(text) {
            Ok(mut updates) => {
                if imu {
                    crate::imu::correct(&mut updates);
                    if !cfg!(test) {
                        crate::imupair::on_valid(text);
                    }
                    // Durante il cambio di giroscopio i suoi dati non vanno sugli schermi.
                    if crate::imupair::hold() {
                        return;
                    }
                    // Setup → Configurazione → Giroscopio "No": i suoi dati non si usano.
                    if !crate::hardware::gyro_allowed() {
                        return;
                    }
                }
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

    /// Riga JSON da una scheda I/O (firmware `firmware/io-8di8do`): `hello` la identifica,
    /// `state` porta ingressi e uscite come stringhe di 8 caratteri '0'/'1' (primo = canale 1).
    pub fn io_line(&self, raw: &[u8]) {
        // `C <id> <dati>`: un frame CAN della rete NMEA 2000, ricevuto dalla scheda.
        if let Some(rest) = raw.strip_prefix(b"C ") {
            let text = std::str::from_utf8(rest).unwrap_or("");
            let mut parts = text.split_whitespace();
            let id = parts.next().and_then(|h| u32::from_str_radix(h, 16).ok());
            let data = parts.next().map_or(Some(Vec::new()), hex_bytes);
            match (id, data) {
                (Some(id), Some(data)) if data.len() <= 8 => {
                    let done = self.n2k_asm.lock().unwrap().push(id, &data, now_ms());
                    if let Some((pgn, _src, msg)) = done {
                        self.n2k_message(pgn, &msg);
                    }
                }
                _ => {
                    self.stats.errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            return;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(raw) else {
            self.stats.errors.fetch_add(1, Ordering::Relaxed);
            return;
        };
        match v["t"].as_str() {
            Some("hello") => {
                let info = format!(
                    "{} fw {} mac {}",
                    v["board"].as_str().unwrap_or("?"),
                    v["fw"].as_str().unwrap_or("?"),
                    v["mac"].as_str().unwrap_or("?")
                );
                info!("{}: {info}", self.source.name);
                *self.stats.device_info.lock().unwrap() = Some(info);
            }
            Some("state") => {
                let base = format!("io.{}", self.source.name);
                let mut updates: Vec<(String, serde_json::Value)> = Vec::new();
                for key in ["di", "do"] {
                    let Some(bits) = v[key].as_str() else {
                        continue;
                    };
                    for (i, c) in bits.chars().take(16).enumerate() {
                        updates.push((format!("{base}.{key}{}", i + 1), (c == '1').into()));
                    }
                }
                if updates.is_empty() {
                    self.stats.errors.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                *self.io_bits.lock().unwrap() = (
                    v["di"].as_str().unwrap_or("").to_string(),
                    v["do"].as_str().unwrap_or("").to_string(),
                );
                if v["expander"] == serde_json::Value::Bool(false) {
                    self.set_connected(true, Some("uscite: l'expander I2C non risponde".into()));
                }
                if let Some(can) = v["can"].as_str() {
                    updates.push((format!("{base}.can"), can.into()));
                }
                self.stats.sentences.fetch_add(1, Ordering::Relaxed);
                self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
                self.bus.publish(&self.source, updates);
            }
            Some("err") => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                let msg = v["msg"].as_str().unwrap_or("errore").to_string();
                self.set_connected(true, Some(msg));
            }
            _ => {
                self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Messaggio NMEA 2000 completo: decodifica e pubblicazione sul bus.
    pub fn n2k_message(&self, pgn: u32, data: &[u8]) {
        // Setup → Configurazione → NMEA 2000: scelto il ponte attraverso la Heltec.
        if !crate::hardware::n2k_from("board8") {
            self.count_only();
            return;
        }
        crate::hardware::n2k_seen();
        if self.demo_muted() {
            self.count_only();
            return;
        }
        // Setup → Configurazione → NMEA 2000 "No": la rete della barca non si usa.
        if !crate::hardware::n2k_allowed() {
            self.count_only();
            return;
        }
        // Un simulatore sulla rete si dichiara ogni pochi secondi: gli schermi lo scrivono.
        if nmea2000::is_simulator(pgn, data) {
            self.bus.publish(
                &self.source,
                [("sys.n2k.simulator", serde_json::json!(now_ms()))],
            );
            return;
        }
        if !crate::hardware::ais_allowed() && crate::ais::is_ais_pgn(pgn) {
            self.count_only();
            return;
        }
        if crate::ais::feed_n2k(pgn, data) {
            self.stats.sentences.fetch_add(1, Ordering::Relaxed);
            self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
            return;
        }
        match nmea2000::decode(pgn, data) {
            Some(updates) => {
                self.stats.sentences.fetch_add(1, Ordering::Relaxed);
                self.stats.last_ms.store(now_ms(), Ordering::Relaxed);
                if !updates.is_empty() {
                    self.bus.publish(&self.source, updates);
                }
            }
            None => {
                self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn set_device_info(&self, info: Option<String>) {
        *self.stats.device_info.lock().unwrap() = info;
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
            device_info: s.device_info.lock().unwrap().clone(),
            lora_packets: s.lora_packets.load(Ordering::Relaxed),
        }
    }
}

pub fn spawn(bus: Arc<Bus>, cfg: &SourceCfg, node: &Arc<Mutex<Node>>) -> Arc<Input> {
    // La priorità 0 è riservata alla prova di rotta al tavolo (deve vincere su tutto).
    if cfg.priority == 0 {
        tracing::warn!("sorgente {}: priorità 0 riservata, uso 1", cfg.name);
    }
    let source = Source::new(&cfg.name, cfg.priority.max(1));
    if let SourceKind::Modem { device } = &cfg.kind {
        // Un solo modem guida la radio del nodo.
        let (link, tx_queue) = ModemLink::new();
        node.lock().unwrap().modem = Some(link.clone());
        let input = Arc::new(Input {
            source,
            label: cfg.kind.label(),
            stats: Arc::default(),
            bus,
            lora: Some((node.clone(), link)),
            n2k_asm: Mutex::default(),
            io_tx: Mutex::default(),
            io_bits: Mutex::default(),
        });
        let task = input.clone();
        let device = device.clone();
        tokio::spawn(async move {
            let mut q = tx_queue;
            run_modem(task, device, &mut q).await
        });
        return input;
    }
    let input = Input::new(bus, source, cfg.kind.label());
    if matches!(cfg.kind, SourceKind::Io { .. } | SourceKind::Modbus { .. }) {
        IO_BOARDS.lock().unwrap().push(input.clone());
    }
    if matches!(cfg.kind, SourceKind::Seatalk { .. }) {
        crate::autopilot::set_link(input.clone());
    }
    let task = input.clone();
    let kind = cfg.kind.clone();
    tokio::spawn(async move {
        match kind {
            SourceKind::Serial { device, baud } => run_serial(task, device, baud).await,
            SourceKind::Udp { listen } => run_udp(task, listen).await,
            SourceKind::Tcp { connect } => run_tcp(task, connect).await,
            SourceKind::Can { interface } => run_can(task, interface).await,
            SourceKind::Io { connect } => run_io(task, connect).await,
            SourceKind::Modbus { connect, rtu } => crate::modbus::run(task, connect, rtu).await,
            SourceKind::Seatalk { device, baud } => run_seatalk(task, device, baud).await,
            SourceKind::Modem { .. } => unreachable!(),
        }
    });
    input
}

/// In modalità dimostrazione si ascolta solo il simulatore.
fn muted_in_demo(demo: bool, source: &str) -> bool {
    demo && source != crate::sim::SOURCE_NAME
}

fn hex_bytes(h: &str) -> Option<Vec<u8>> {
    if !h.len().is_multiple_of(2) || h.len() > 512 {
        return None;
    }
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok())
        .collect()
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

/// Interfaccia SeaTalk 1: righe `$STALK` al pilota (e i tasti verso di lui), il resto NMEA.
async fn run_seatalk(input: Arc<Input>, device: String, baud: u32) {
    use tokio_serial::SerialPortBuilderExt;
    loop {
        match tokio_serial::new(&device, baud).open_native_async() {
            Ok(port) => {
                input.set_connected(true, None);
                let (rd, mut wr) = tokio::io::split(port);
                let mut rx = input.open_commands();
                let writer = tokio::spawn(async move {
                    while let Some(line) = rx.recv().await {
                        let out = format!("{line}\r\n");
                        let w = wr.write_all(out.as_bytes());
                        match tokio::time::timeout(Duration::from_secs(2), w).await {
                            Ok(Ok(())) => {}
                            _ => break,
                        }
                    }
                });
                let err = read_lines_with(rd, None, |l| {
                    if !crate::autopilot::on_line(&input, l) {
                        input.line(l);
                    }
                })
                .await;
                input.close_commands();
                writer.abort();
                input.set_connected(false, Some(format!("{device}: {err}")));
            }
            Err(e) => input.set_connected(false, Some(format!("{device}: {e}"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Schede Heltec viste da Linux: V4 (USB dell'ESP32-S3) e V2 (CP2102).
pub(crate) const MODEM_IDS: [&str; 2] = ["Espressif", "CP210"];

fn find_modem() -> Option<String> {
    let mut found: Vec<String> = std::fs::read_dir("/dev/serial/by-id")
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().to_string_lossy().into_owned())
        .filter(|p| MODEM_IDS.iter().any(|id| p.contains(id)))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// "8di8do" (Setup: "ESP-NOW tramite la 8DI8DO") o "tcp://host:porta": la Heltec arriva dalla
/// rete. La 8DI8DO riceve la Heltec e il giroscopio via ESP-NOW e passa le stesse righe del cavo
/// USB sulla porta 4211 (firmware/io-8di8do, include/hub_espnow.h).
pub(crate) fn modem_net_addr(device: &str) -> Option<String> {
    if let Some(a) = device.strip_prefix("tcp://") {
        return Some(a.trim().to_string());
    }
    if device == "8di8do" {
        let hw = crate::setup::section("hardware");
        let ip = hw["board8"]["ip"].as_str().map(str::trim).unwrap_or("");
        let host = ip.split(':').next().filter(|h| !h.is_empty()).unwrap_or("192.168.50.10");
        return Some(format!("{host}:{MODEM_HUB_PORT}"));
    }
    None
}

/// Porta della 8DI8DO per la Heltec senza fili.
pub(crate) const MODEM_HUB_PORT: u16 = 4211;

pub(crate) async fn run_modem(
    input: Arc<Input>,
    device: String,
    tx_queue: &mut mpsc::UnboundedReceiver<Vec<u8>>,
) {
    use tokio_serial::{SerialPort, SerialPortBuilderExt};
    let link = input
        .lora
        .as_ref()
        .map(|(_, l)| l.clone())
        .expect("modem senza nodo");
    loop {
        if let Some(addr) = modem_net_addr(&device) {
            let place = format!("8DI8DO {addr}");
            match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    let (reader, writer) = stream.into_split();
                    let err = modem_session(&input, &link, reader, writer, tx_queue, false).await;
                    warn!("{}: {place}: {err}", input.source.name);
                    input.set_connected(false, Some(format!("{place}: {err}")));
                }
                Ok(Err(e)) => input.set_connected(false, Some(format!("{place}: {e}"))),
                Err(_) => input.set_connected(false, Some(format!("{place}: non risponde"))),
            }
            tokio::time::sleep(RETRY).await;
            continue;
        }
        let path = if device == "auto" {
            find_modem()
        } else {
            Some(device.clone())
        };
        let Some(path) = path else {
            input.set_connected(false, Some("Heltec non trovata sulle porte USB".into()));
            tokio::time::sleep(RETRY).await;
            continue;
        };
        // La porta si apre in esclusiva: se la usa un altro programma (es. navplotter) lo dice.
        match tokio_serial::new(&path, 115_200).open_native_async() {
            Ok(mut port) => {
                // DTR e RTS bassi: sulla V4 riavvierebbero l'ESP32-S3 (o lo fermerebbero nel bootloader).
                let _ = port.write_data_terminal_ready(false);
                let _ = port.write_request_to_send(false);
                // Una seconda maniglia della porta per svuotarla prima di chiuderla: con dati non
                // consegnati la chiusura aspetterebbe fino a 30 s.
                let flusher = port.try_clone().ok();
                let (reader, writer) = tokio::io::split(port);
                let err = modem_session(&input, &link, reader, writer, tx_queue, true).await;
                warn!("{}: {path}: {err}", input.source.name);
                input.set_connected(false, Some(format!("{path}: {err}")));
                // Si buttano i comandi non consegnati, poi la porta si chiude subito.
                if let Some(f) = &flusher {
                    let _ = f.clear(tokio_serial::ClearBuffer::Output);
                }
            }
            Err(e) => input.set_connected(false, Some(format!("{path}: {e}"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Una sessione con la Heltec, su qualsiasi collegamento (USB, o la rete tramite la 8DI8DO):
/// legge le sue righe, le manda i comandi del giroscopio e i pacchetti da trasmettere. Torna con
/// il motivo della fine. `wait_ready`: sulla USB senza READY entro il tempo massimo la porta si
/// chiude e si riapre; in rete la 8DI8DO resta collegata (porta anche il giroscopio) e si continua
/// a chiedere INFO finché la Heltec non si fa sentire via ESP-NOW.
async fn modem_session<R, W>(
    input: &Arc<Input>,
    link: &Arc<ModemLink>,
    reader: R,
    mut writer: W,
    tx_queue: &mut mpsc::UnboundedReceiver<Vec<u8>>,
    wait_ready: bool,
) -> String
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    // Pacchetti rimasti in coda da un collegamento precedente: ormai vecchi, non si mandano.
    while tx_queue.try_recv().is_ok() {}
    link.tx_waiting_ms.store(0, Ordering::Relaxed);
    input.set_connected(true, None);
    // Comandi del giroscopio (IMU?, IMU PAIR, IMU MAC): stessa porta, coda a parte.
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<String>();
    crate::imupair::set_link(Some(cmd_tx));
    let read = read_lines_with(reader, None, |l| input.modem_line(l));
    let write = async {
        let opened = tokio::time::Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut n = 0u32;
        let mut waiting_said = false;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    n += 1;
                    if !link.ready.load(Ordering::Relaxed) {
                        if opened.elapsed() > MODEM_READY_TIMEOUT {
                            if wait_ready {
                                return "la Heltec non risponde (nessun READY)".to_string();
                            }
                            if !waiting_said {
                                waiting_said = true;
                                input.set_connected(true, Some("8DI8DO collegata, ma la Heltec non si sente via ESP-NOW".into()));
                            }
                        }
                        // Finché non arriva READY si chiede alla scheda di presentarsi.
                        if n % 3 == 1 && let Err(e) = write_modem(&mut writer, b"INFO\n").await {
                            return e;
                        }
                    } else if waiting_said {
                        waiting_said = false;
                        input.set_connected(true, None);
                    }
                    let sent = link.tx_waiting_ms.load(Ordering::Relaxed);
                    if sent != 0 && mono_ms().saturating_sub(sent) > MODEM_TX_REPLY_MS {
                        return "la Heltec non risponde ai comandi (TX senza risposta)".to_string();
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    if let Err(e) = write_modem(&mut writer, cmd.as_bytes()).await {
                        return e;
                    }
                }
                pkt = tx_queue.recv() => {
                    let Some(pkt) = pkt else { return "coda chiusa".to_string() };
                    let line = format!("TX {}\n", pkt.iter().map(|b| format!("{b:02X}")).collect::<String>());
                    // Conta dal primo TX ancora senza risposta: i successivi non azzerano l'attesa.
                    let _ = link.tx_waiting_ms.compare_exchange(0, mono_ms().max(1), Ordering::Relaxed, Ordering::Relaxed);
                    if let Err(e) = write_modem(&mut writer, line.as_bytes()).await {
                        return e;
                    }
                }
            }
        }
    };
    tokio::pin!(read, write);
    let err = tokio::select! { e = &mut read => e, e = &mut write => e };
    crate::imupair::set_link(None);
    link.ready.store(false, Ordering::Relaxed);
    link.tx_waiting_ms.store(0, Ordering::Relaxed);
    if let Some((node, _)) = input.lora.as_ref() {
        // La risposta all'eventuale TX in corso non arriverà più.
        node.lock().unwrap().on_tx_done(false);
    }
    err
}

/// Heltec accesa dal Setup (Setup → Configurazione), quando core.toml non ne ha una: la
/// sorgente esiste sempre, ma apre la porta e guida la radio del nodo solo se accesa.
pub(crate) fn modem_input(
    bus: Arc<Bus>,
    node: &Arc<Mutex<Node>>,
    name: &str,
    priority: u8,
) -> (Arc<Input>, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (link, tx_queue) = ModemLink::new();
    let input = Arc::new(Input {
        source: Source::new(name, priority),
        label: "Heltec (modem)".into(),
        stats: Arc::default(),
        bus,
        lora: Some((node.clone(), link)),
        n2k_asm: Mutex::default(),
        io_tx: Mutex::default(),
        io_bits: Mutex::default(),
    });
    (input, tx_queue)
}

/// Collega o stacca la radio del nodo dalla Heltec di questa sorgente (Heltec dal Setup).
pub(crate) fn modem_attach(input: &Input, on: bool) {
    let Some((node, link)) = input.lora.as_ref() else {
        return;
    };
    if on {
        node.lock().unwrap().modem = Some(link.clone());
    } else {
        node.lock().unwrap().modem = None;
        crate::imupair::set_link(None);
        link.ready.store(false, Ordering::Relaxed);
        link.tx_waiting_ms.store(0, Ordering::Relaxed);
        node.lock().unwrap().on_tx_done(false);
    }
}

/// Millisecondi da un orologio che non salta quando si regola l'ora di sistema.
fn mono_ms() -> u64 {
    (crate::lora::mono() * 1000.0) as u64
}

/// Una riga verso la Heltec, con un tempo massimo: una scheda che non accetta più comandi
/// non deve fermare la coda di trasmissione (la porta viene chiusa e riaperta).
async fn write_modem<W: AsyncWrite + Unpin>(writer: &mut W, data: &[u8]) -> Result<(), String> {
    match tokio::time::timeout(MODEM_WRITE_TIMEOUT, writer.write_all(data)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("scrittura sulla porta non riuscita: {e}")),
        Err(_) => Err("la Heltec non accetta comandi (scrittura bloccata)".to_string()),
    }
}

/// Messo a vero quando il core si ferma: i thread di lettura bloccanti escono entro un secondo,
/// altrimenti il runtime li aspetta all'infinito e systemd deve chiudere il core a forza.
pub static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Rete NMEA 2000 da un'interfaccia SocketCAN. La lettura è bloccante, quindi sta in un thread
/// suo; il core non scrive mai sulla rete.
async fn run_can(input: Arc<Input>, interface: String) {
    loop {
        let task = input.clone();
        let name = interface.clone();
        let res = tokio::task::spawn_blocking(move || can::read_loop(&task, &name)).await;
        let err = match res {
            Ok(Err(e)) => e,
            Ok(Ok(())) => "interfaccia chiusa".into(),
            Err(e) => format!("lettura interrotta: {e}"),
        };
        input.set_connected(false, Some(err));
        tokio::time::sleep(RETRY).await;
    }
}

#[cfg(target_os = "linux")]
mod can {
    use super::{Input, STOPPING, nmea2000};
    use crate::bus::now_ms;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::atomic::Ordering;

    fn last_err(what: &str, interface: &str) -> String {
        format!("{what} {interface}: {}", std::io::Error::last_os_error())
    }

    pub fn read_loop(input: &Input, interface: &str) -> Result<(), String> {
        let name = std::ffi::CString::new(interface).map_err(|_| "nome non valido".to_string())?;
        // SAFETY: chiamate di sistema con argomenti validi; il descrittore passa a OwnedFd,
        // che lo chiude all'uscita.
        let fd = unsafe {
            let index = libc::if_nametoindex(name.as_ptr());
            if index == 0 {
                return Err(format!(
                    "interfaccia {interface} non trovata (modulo CAN non attivato?)"
                ));
            }
            let raw = libc::socket(libc::PF_CAN, libc::SOCK_RAW, libc::CAN_RAW);
            if raw < 0 {
                return Err(last_err("socket CAN", interface));
            }
            let fd = OwnedFd::from_raw_fd(raw);
            let mut addr: libc::sockaddr_can = std::mem::zeroed();
            addr.can_family = libc::AF_CAN as libc::sa_family_t;
            addr.can_ifindex = index as libc::c_int;
            if libc::bind(
                fd.as_raw_fd(),
                (&raw const addr).cast(),
                std::mem::size_of::<libc::sockaddr_can>() as libc::socklen_t,
            ) < 0
            {
                return Err(last_err("bind", interface));
            }
            // Un secondo di attesa al massimo, per accorgersi se la rete tace.
            let tv = libc::timeval {
                tv_sec: 1,
                tv_usec: 0,
            };
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const tv).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
            fd
        };
        input.set_connected(true, None);
        let mut asm = nmea2000::Assembler::default();
        loop {
            if STOPPING.load(Ordering::Relaxed) {
                return Ok(());
            }
            // SAFETY: il buffer è un can_frame intero e read ne scrive al massimo la dimensione.
            let mut frame: libc::can_frame = unsafe { std::mem::zeroed() };
            let n = unsafe {
                libc::read(
                    fd.as_raw_fd(),
                    (&raw mut frame).cast(),
                    std::mem::size_of::<libc::can_frame>(),
                )
            };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                match e.kind() {
                    std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::Interrupted => continue,
                    _ => return Err(format!("lettura {interface}: {e}")),
                }
            }
            if n as usize != std::mem::size_of::<libc::can_frame>() {
                continue;
            }
            // NMEA 2000 usa solo identificatori estesi; frame di errore e RTR non servono.
            if frame.can_id & libc::CAN_EFF_FLAG == 0
                || frame.can_id & (libc::CAN_ERR_FLAG | libc::CAN_RTR_FLAG) != 0
            {
                continue;
            }
            let len = (frame.can_dlc as usize).min(8);
            let id = frame.can_id & libc::CAN_EFF_MASK;
            if let Some((pgn, _src, data)) = asm.push(id, &frame.data[..len], now_ms()) {
                input.n2k_message(pgn, &data);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod can {
    pub fn read_loop(_input: &super::Input, _interface: &str) -> Result<(), String> {
        Err("NMEA 2000 via SocketCAN funziona solo su Linux".into())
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

/// Giroscopio via cavo: il core si collega alla scheda (porta 10110) e legge le sue frasi.
/// La scheda ne manda 40 al secondo: 5 s senza nulla vuol dire che è caduta.
pub(crate) async fn run_gyro_eth(input: Arc<Input>, addr: String) {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                input.set_connected(true, None);
                let err =
                    read_lines_with(stream, Some(Duration::from_secs(5)), |l| input.imu_line(l))
                        .await;
                input.set_connected(false, Some(format!("{addr}: {err}")));
            }
            Ok(Err(e)) => input.set_connected(false, Some(format!("{addr}: {e}"))),
            Err(_) => input.set_connected(false, Some(format!("{addr}: nessuna risposta"))),
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Scheda I/O via TCP. Per ora solo lettura: il core non comanda ancora le uscite.
pub(crate) async fn run_io(input: Arc<Input>, addr: String) {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                input.set_connected(true, None);
                let (rd, mut wr) = stream.into_split();
                // Comandi verso la scheda (uscite): una riga alla volta.
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                *input.io_tx.lock().unwrap() = Some(tx);
                let writer = tokio::spawn(async move {
                    while let Some(line) = rx.recv().await {
                        if wr.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
                // La scheda manda lo stato ogni secondo: 5 s di silenzio vuol dire scheda persa.
                let err =
                    read_lines_with(rd, Some(Duration::from_secs(5)), |l| input.io_line(l)).await;
                *input.io_tx.lock().unwrap() = None;
                *input.io_bits.lock().unwrap() = Default::default();
                writer.abort();
                input.set_connected(false, Some(format!("{addr}: {err}")));
            }
            Ok(Err(e)) => input.set_connected(false, Some(format!("{addr}: {e}"))),
            Err(_) => input.set_connected(false, Some(format!("{addr}: nessuna risposta"))),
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
pub(crate) async fn read_lines<R: AsyncRead + Unpin>(
    r: R,
    input: &Input,
    idle: Option<Duration>,
) -> String {
    read_lines_with(r, idle, |l| input.line(l)).await
}

async fn read_lines_with<R: AsyncRead + Unpin>(
    mut r: R,
    idle: Option<Duration>,
    mut on_line: impl FnMut(&[u8]),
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
                    on_line(&line);
                    line.clear();
                }
            } else if line.len() < MAX_LINE {
                line.push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_mutes_real_sources() {
        assert!(!muted_in_demo(false, "gps"));
        assert!(muted_in_demo(true, "gps"));
        assert!(muted_in_demo(true, "heltec"));
        assert!(muted_in_demo(true, "master"));
        assert!(!muted_in_demo(true, crate::sim::SOURCE_NAME));
    }

    #[test]
    fn io_lines() {
        let bus = Arc::new(Bus::new(Default::default()));
        let input = Input::new(bus.clone(), Source::new("master", 3), "io".into());
        input.io_line(br#"{"t":"hello","board":"8di8do","fw":"0.1.0","mac":"aa:bb","ip":"x"}"#);
        input.io_line(br#"{"t":"state","di":"10000001","do":"01000000","up":5}"#);
        input.io_line(b"non json");
        // vento apparente 130306, come nel test di nmea2000.rs
        input.io_line(b"C 09FD0223 018A02FCE002FFFF");
        let v = input.view();
        assert_eq!(v.sentences, 2);
        assert_eq!(v.errors, 1);
        assert!(v.device_info.unwrap().contains("8di8do"));
        let wind = bus.snapshot(|p| p.starts_with("wind."));
        assert!(wind.contains_key("wind.aws"), "{wind:?}");
        let snap = bus.snapshot(|p| p.starts_with("io.master."));
        assert_eq!(snap.len(), 16);
        assert_eq!(snap["io.master.di1"], serde_json::json!(true));
        assert_eq!(snap["io.master.di2"], serde_json::json!(false));
        assert_eq!(snap["io.master.di8"], serde_json::json!(true));
        assert_eq!(snap["io.master.do2"], serde_json::json!(true));
    }

    #[test]
    fn gyro_eth_lines() {
        // (prua e montaggio dipendono da stato globale toccato da altri test: qui solo le righe)
        let bus = Arc::new(Bus::new(Default::default()));
        let input = Input::new(bus.clone(), Source::new("giroscopio", 4), "gyro".into());
        input.imu_line(b"$PNVETH,0.1.0,7e:0c:5f:55:97:f0,192.168.50.12,0*0D");
        input.imu_line(b"$HCHDM,0.0,M*29");
        let v = input.view();
        assert_eq!(v.errors, 0);
        assert_eq!(v.unsupported, 0);
        let info = v.device_info.unwrap();
        assert!(
            info.contains("fw 0.1.0")
                && info.contains("192.168.50.12")
                && info.contains("non trovato"),
            "{info}"
        );
    }

    #[test]
    fn modem_lines() {
        let bus = Arc::new(Bus::new(Default::default()));
        let input = Input::new(bus.clone(), Source::new("heltec", 1), "modem".into());
        input.modem_line(b"READY 0.2.0 A7C94F1B 869.525 9 22");
        input.modem_line(
            b"GPS $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A",
        );
        input.modem_line(b"RX 4e50010204 -97 6.5");
        input.modem_line(b"# diagnostica");
        let v = input.view();
        assert_eq!(v.sentences, 1);
        assert_eq!(v.lora_packets, 1);
        assert_eq!(v.errors, 0);
        assert!(v.device_info.unwrap().contains("A7C94F1B"));
        assert!(
            bus.snapshot(|p| p == "nav.position")
                .contains_key("nav.position")
        );
    }

    #[test]
    fn n2k_bridge_lines() {
        // Le frasi come le compone il ponte (ponte_n2k.ino), con il checksum
        fn n2k(body: &str) -> Vec<u8> {
            let ck = body.bytes().fold(0u8, |a, b| a ^ b);
            format!("N2K ${body}*{ck:02X}").into_bytes()
        }
        let bus = Arc::new(Bus::new(Default::default()));
        let input = Input::new(bus.clone(), Source::new("heltec", 6), "modem".into());
        for l in [
            "IIDPT,12.3,0.4",
            "IIVHW,,T,,M,5.2,N,9.6,K",
            "IIMWV,42.0,R,14.2,N,A",
            "IIMWV,61.0,T,10.1,N,A",
            "IIMWD,301.0,T,,M,10.1,N,5.2,M",
            "IIMTW,17.5,C",
            "IIXDR,C,21.0,C,AIRTEMP,P,1.0132,B,BARO,U,12.60,V,BATTERY",
            "HCHDM,231.4,M",
            "PNVN2K,123,45",
            "PNVIMU,7,3",
        ] {
            input.modem_line(&n2k(l));
        }
        let v = input.view();
        assert_eq!((v.errors, v.unsupported), (0, 0));
        let all = bus.snapshot(|_| true);
        let num = |p: &str| all.get(p).and_then(|v| v["value"].as_f64().or(v.as_f64()));
        for (path, want) in [
            ("nav.depthBelowTransducer", 12.3),
            ("nav.depthTransducerOffset", 0.4),
            ("nav.stw", 5.2 * 1852.0 / 3600.0),
            ("wind.awa", 42f64.to_radians()),
            ("wind.twa", 61f64.to_radians()),
            ("env.waterTemp", 17.5),
            ("env.airTemp", 21.0),
            ("env.pressure", 101_320.0),
            ("elec.battery.house.voltage", 12.6),
            ("nav.headingMagnetic", 231.4f64.to_radians()),
        ] {
            let got = num(path).unwrap_or_else(|| panic!("manca {path}: {all:?}"));
            assert!((got - want).abs() < 1e-6, "{path}: {got}");
        }
        assert!(!all.contains_key("sys.imu.calibration"));

        // Il giroscopio (sorgente della Heltec) passa davanti alla prua del ponte, e ci resta
        bus.publish(
            &input.source,
            [("nav.headingMagnetic", serde_json::json!(1.0))],
        );
        input.modem_line(&n2k("HCHDM,90.0,M"));
        let h = bus.snapshot(|p| p == "nav.headingMagnetic");
        let h = &h["nav.headingMagnetic"];
        assert_eq!(h["value"].as_f64().or(h.as_f64()), Some(1.0));

        // Checksum sbagliato: conta come errore
        input.modem_line(b"N2K $IIMTW,17.5,C*00");
        assert_eq!(input.view().errors, 1);
    }

    #[test]
    fn modem_over_network() {
        assert_eq!(modem_net_addr("tcp://10.0.0.7:4211").as_deref(), Some("10.0.0.7:4211"));
        assert!(modem_net_addr("8di8do").unwrap().ends_with(":4211"));
        assert_eq!(modem_net_addr("auto"), None);
        assert_eq!(modem_net_addr("/dev/serial/by-id/usb-Espressif"), None);
        // Righe della 8DI8DO: diagnostica e Heltec persa non sono errori
        let bus = Arc::new(Bus::new(Default::default()));
        let input = Input::new(bus, Source::new("heltec", 1), "modem".into());
        input.modem_line(b"# hub 8di8do espnow on heltec none down gyro none");
        input.modem_line(b"# hub: Heltec lost");
        input.modem_line(b"TXERR link");
        assert_eq!(input.view().errors, 0);
    }
}
