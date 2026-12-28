//! Hardware scelto dal Setup (Setup → Configurazione, sezione `hardware` di setup.json), senza
//! toccare /etc/navigate/core.toml. Per ora: il GPS USB e la Heltec (LoRa + GPS).
//!
//! GPS USB scelto dal Setup (Setup → Configurazione, sezione `hardware.gps` di setup.json),
//! senza toccare /etc/navigate/core.toml: è il livello 1 delle configurazioni, il minimo per
//! navigare offline con un Raspberry o un computer e un GPS USB qualsiasi che parli NMEA 0183
//! (GPS "a mouse", chiavette u-blox…).
//!
//! `{ "gps": { "enabled": true, "device": "auto" | "/dev/serial/by-id/…", "baud": 0 | 4800 … } }`
//! Con `device = "auto"` il core prova le porte seriali USB libere (non quelle già in core.toml,
//! non le schede Heltec) e con `baud = 0` le velocità più comuni, finché sente frasi `$G…`
//! con il checksum giusto. La sorgente si chiama `gps-usb` e lascia il passo alle sorgenti di
//! core.toml con priorità più alta.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Query;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::bus::{Bus, Source};
use crate::config::{Config, SourceKind};
use crate::lora::node::Node;
use crate::sources::{Input, MODEM_IDS, modem_attach, modem_input, read_lines, run_modem};

pub const NAME: &str = "gps-usb";
const PRIORITY: u8 = 5;
/// Velocità provate in automatico: 4800 è lo standard NMEA 0183 (GPS a mouse), 9600 u-blox.
const BAUDS: [u32; 4] = [4800, 9600, 38400, 115200];
/// Quanto ascoltare una porta a una velocità prima di passare alla prossima.
const PROBE: Duration = Duration::from_millis(2500);
/// Senza frasi per tanto tempo la porta si richiude e si cerca di nuovo.
const IDLE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
struct Want {
    enabled: bool,
    device: String,
    baud: u32,
}

impl Want {
    fn from(hw: &Value) -> Want {
        let g = &hw["gps"];
        let device = g["device"].as_str().unwrap_or("auto").trim();
        // La Heltec V4 ha il suo GPS: con lei accesa il GPS USB non serve e resta spento.
        let heltec_gps = heltec_has_gps(hw);
        Want {
            enabled: g["enabled"].as_bool() == Some(true) && !heltec_gps,
            device: if device.is_empty() {
                "auto".into()
            } else {
                device.into()
            },
            baud: g["baud"]
                .as_u64()
                .filter(|b| BAUDS.contains(&(*b as u32)))
                .unwrap_or(0) as u32,
        }
    }
    fn now() -> Want {
        Want::from(&crate::setup::section("hardware"))
    }
}

/// La Heltec accesa (dal Setup o, senza scelta, da core.toml) è una V4 col suo GPS.
fn heltec_has_gps(hw: &Value) -> bool {
    let toml = HELTEC_TOML.lock().unwrap().as_ref().map(|(d, _)| d.clone());
    HWant::from(hw, toml.as_deref()).enabled && hw["heltec"]["gps"].as_bool() != Some(false)
}

/// Cosa sta facendo il GPS USB, per la pagina del Setup.
#[derive(Clone, Default)]
struct Phase {
    /// off | searching | notfound | connected
    state: &'static str,
    port: Option<String>,
    baud: u32,
}

static PHASE: Mutex<Option<Phase>> = Mutex::new(None);
static HELTEC: Mutex<Option<Arc<Input>>> = Mutex::new(None);
/// Heltec scritta in core.toml (porta, priorità): vale finché il Setup non dice la sua.
static HELTEC_TOML: Mutex<Option<(String, u8)>> = Mutex::new(None);
pub const HELTEC_NAME: &str = "heltec";
/// Dopo il GPS USB (che però con la Heltec V4 resta spento: la posizione è la sua).
const HELTEC_PRIORITY: u8 = 6;

/// `{ "heltec": { "enabled": true, "device": "auto" | "/dev/serial/by-id/…" } }`
#[derive(Clone, Debug, PartialEq)]
struct HWant {
    enabled: bool,
    device: String,
}

impl HWant {
    fn from(hw: &Value, toml: Option<&str>) -> HWant {
        let h = &hw["heltec"];
        // Senza scelta nel Setup vale core.toml (installazioni di prima della Configurazione).
        if h["enabled"].is_null()
            && let Some(dev) = toml
        {
            return HWant {
                enabled: true,
                device: dev.to_string(),
            };
        }
        let device = h["device"].as_str().unwrap_or("auto").trim();
        HWant {
            enabled: h["enabled"].as_bool() == Some(true),
            device: if device.is_empty() {
                "auto".into()
            } else {
                device.into()
            },
        }
    }
    fn now() -> HWant {
        let toml = HELTEC_TOML.lock().unwrap().as_ref().map(|(d, _)| d.clone());
        HWant::from(&crate::setup::section("hardware"), toml.as_deref())
    }
}

/// Giroscopio: i suoi dati si usano, salvo un "No" esplicito nel Setup.
pub fn gyro_allowed() -> bool {
    crate::setup::section("hardware")["gyro"]["enabled"].as_bool() != Some(false)
}

// ---------- Giroscopio via cavo (ESP32-S3-ETH, firmware/gyro-eth) ----------

pub const GYRO_ETH_NAME: &str = "giroscopio";
const GYRO_ETH_IP: &str = "192.168.50.12";
const GYRO_ETH_PORT: u16 = 10110;
static GYRO_ETH: Mutex<Option<Arc<Input>>> = Mutex::new(None);

/// Nel Setup il giroscopio scelto è quello via cavo (ESP32-S3-ETH).
pub fn gyro_is_ethernet() -> bool {
    crate::setup::section("hardware")["gyro"]["kind"].as_str() == Some("ethernet")
}

/// `{ "gyro": { "enabled": true, "kind": "ethernet", "ip": "192.168.50.12" } }`: acceso solo
/// con "via cavo" scelto e senza un "No" esplicito.
fn gyro_eth_want(hw: &Value) -> BWant {
    let g = &hw["gyro"];
    let ip = g["ip"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(GYRO_ETH_IP);
    BWant {
        enabled: g["kind"].as_str() == Some("ethernet") && g["enabled"].as_bool() != Some(false),
        addr: if ip.contains(':') {
            ip.to_string()
        } else {
            format!("{ip}:{GYRO_ETH_PORT}")
        },
    }
}

fn gyro_eth_now() -> BWant {
    gyro_eth_want(&crate::setup::section("hardware"))
}

/// Giroscopio via cavo comandato dal Setup: il core si collega alla scheda finché è scelto.
pub fn spawn_gyro_eth(bus: Arc<Bus>) -> Arc<Input> {
    let input = Input::new(
        bus,
        Source::new(GYRO_ETH_NAME, 4),
        "giroscopio via cavo".into(),
    );
    *GYRO_ETH.lock().unwrap() = Some(input.clone());
    let task = input.clone();
    tokio::spawn(async move {
        loop {
            let want = gyro_eth_now();
            let changed = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if gyro_eth_now() != want {
                        return;
                    }
                }
            };
            if !want.enabled {
                task.set_connected(false, None);
                task.set_device_info(None);
                changed.await;
                continue;
            }
            task.set_device_info(None);
            tokio::select! {
                _ = crate::sources::run_gyro_eth(task.clone(), want.addr.clone()) => {}
                _ = changed => {}
            }
            task.set_connected(false, None);
        }
    });
    input
}

fn gyro_status() -> Value {
    let w = gyro_eth_now();
    let mut v = json!({
        "kind": if gyro_is_ethernet() { "ethernet" } else { "wireless" },
        "enabled": w.enabled,
        "addr": w.addr,
        "ip": w.addr.split(':').next(),
    });
    if let Some(s) = GYRO_ETH.lock().unwrap().as_ref().map(|i| i.view()) {
        v["connected"] = s.connected.into();
        v["sentences"] = s.sentences.into();
        v["lastAgeMs"] = json!(s.last_age_ms);
        v["error"] = json!(s.last_error);
        v["info"] = json!(s.device_info);
    }
    v
}

/// La sorgente è la Heltec del Setup.
pub fn is_setup_heltec(i: &Arc<Input>) -> bool {
    HELTEC
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|h| Arc::ptr_eq(h, i))
}

// ---------- Schede via cavo di rete: 8DI8DO (master) e modbus16relays (servizi) ----------

/// Una scheda via Ethernet comandata dal Setup. Il nome è quello che pannello e uscite cercano.
struct Board {
    key: &'static str,
    name: &'static str,
    modbus: bool,
    port: u16,
    ip: &'static str,
}

const BOARDS: [Board; 2] = [
    Board {
        key: "board8",
        name: "master",
        modbus: false,
        port: 4210,
        ip: "192.168.50.10",
    },
    Board {
        key: "relays16",
        name: "servizi",
        modbus: true,
        // Modo trasparente di fabbrica (Modbus RTU dentro TCP): il core sa sbloccare il
        // bootloader della parte relè solo così. Con ":502" si usa il "Modbus TCP to RTU".
        port: 4196,
        ip: "192.168.50.11",
    },
];

/// Schede scritte in core.toml (indirizzo completo): valgono finché il Setup non sceglie.
static BOARDS_TOML: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
static BOARD_INPUTS: Mutex<Vec<(&'static str, Arc<Input>)>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq)]
struct BWant {
    enabled: bool,
    addr: String,
}

fn board_want(hw: &Value, b: &Board, toml: Option<&str>) -> BWant {
    let h = &hw[b.key];
    if h["enabled"].is_null()
        && let Some(a) = toml
    {
        return BWant {
            enabled: true,
            addr: a.to_string(),
        };
    }
    let ip = h["ip"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(b.ip);
    let addr = if ip.contains(':') {
        ip.to_string()
    } else {
        format!("{ip}:{}", b.port)
    };
    BWant {
        enabled: h["enabled"].as_bool() == Some(true),
        addr,
    }
}

fn board_now(b: &Board) -> BWant {
    let toml = BOARDS_TOML
        .lock()
        .unwrap()
        .iter()
        .find(|(k, _)| *k == b.key)
        .map(|(_, a)| a.clone());
    board_want(&crate::setup::section("hardware"), b, toml.as_deref())
}

/// Gli indirizzi delle schede via cavo in uso, per riconoscere la loro rete.
fn boards_ips() -> Vec<std::net::Ipv4Addr> {
    BOARDS
        .iter()
        .map(board_now)
        .chain([gyro_eth_now()])
        .filter(|w| w.enabled)
        .filter_map(|w| w.addr.split(':').next()?.parse().ok())
        .collect()
}

/// La sorgente di core.toml è una delle schede che guida il Setup (allora non parte da sé).
pub fn is_setup_board(s: &crate::config::SourceCfg) -> bool {
    BOARDS.iter().any(|b| {
        b.name == s.name
            && match &s.kind {
                SourceKind::Io { .. } => !b.modbus,
                SourceKind::Modbus { .. } => b.modbus,
                _ => false,
            }
    })
}

pub fn spawn_boards(bus: Arc<Bus>, cfg: &Config) -> Vec<Arc<Input>> {
    SEATALK.store(
        cfg.sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Seatalk { .. })),
        std::sync::atomic::Ordering::Relaxed,
    );
    let mut out = Vec::new();
    for b in BOARDS.iter() {
        let mut priority = 3;
        if let Some(s) = cfg
            .sources
            .iter()
            .find(|s| s.name == b.name && is_setup_board(s))
        {
            if let SourceKind::Io { connect } | SourceKind::Modbus { connect, .. } = &s.kind {
                BOARDS_TOML.lock().unwrap().push((b.key, connect.clone()));
            }
            priority = s.priority.max(1);
        }
        let label = if b.modbus {
            "scheda I/O Modbus"
        } else {
            "scheda I/O"
        };
        let input = Input::new(bus.clone(), Source::new(b.name, priority), label.into());
        crate::sources::register_io_board(input.clone());
        BOARD_INPUTS.lock().unwrap().push((b.key, input.clone()));
        let task = input.clone();
        let (key, modbus) = (b.key, b.modbus);
        tokio::spawn(async move {
            let b = BOARDS.iter().find(|x| x.key == key).unwrap();
            loop {
                let want = board_now(b);
                let changed = async {
                    loop {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        if board_now(b) != want {
                            return;
                        }
                    }
                };
                if !want.enabled {
                    task.set_connected(false, None);
                    changed.await;
                    continue;
                }
                task.set_device_info(Some(want.addr.clone()));
                if modbus {
                    tokio::select! {
                        _ = crate::modbus::run(task.clone(), want.addr.clone(), false) => {}
                        _ = changed => {}
                    }
                } else {
                    tokio::select! {
                        _ = crate::sources::run_io(task.clone(), want.addr.clone()) => {}
                        _ = changed => {}
                    }
                }
                task.set_connected(false, None);
            }
        });
        out.push(input);
    }
    out
}

/// Nell'elenco delle sorgenti una scheda del Setup compare solo se c'è a bordo.
pub fn board_shown(i: &Arc<Input>) -> bool {
    let key = BOARD_INPUTS
        .lock()
        .unwrap()
        .iter()
        .find(|(_, x)| Arc::ptr_eq(x, i))
        .map(|(k, _)| *k);
    match key {
        Some(k) => BOARDS
            .iter()
            .find(|b| b.key == k)
            .is_some_and(|b| board_now(b).enabled),
        None => match GYRO_ETH.lock().unwrap().as_ref() {
            Some(g) if Arc::ptr_eq(g, i) => gyro_eth_now().enabled,
            _ => true,
        },
    }
}

fn board_status(b: &Board) -> Value {
    let w = board_now(b);
    let mut v = json!({ "enabled": w.enabled, "addr": w.addr, "ip": w.addr.split(':').next() });
    let input = BOARD_INPUTS
        .lock()
        .unwrap()
        .iter()
        .find(|(k, _)| *k == b.key)
        .map(|(_, i)| i.clone());
    if let Some(i) = input {
        let s = i.view();
        v["connected"] = s.connected.into();
        v["lastAgeMs"] = json!(s.last_age_ms);
        v["error"] = json!(s.last_error);
    }
    v
}

// ---------- NMEA 2000 ----------

static N2K_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Un messaggio NMEA 2000 è arrivato (anche se poi non si usa).
pub fn n2k_seen() {
    N2K_LAST.store(crate::bus::now_ms(), std::sync::atomic::Ordering::Relaxed);
}

/// La rete NMEA 2000 si usa, salvo un "No" esplicito nel Setup.
pub fn n2k_allowed() -> bool {
    crate::setup::section("hardware")["n2k"]["enabled"].as_bool() != Some(false)
}

/// Da dove si prende l'NMEA 2000: "board8" (8DI8DO o HAT CAN, via cavo) o "heltec" (ponte ESP32
/// via ESP-NOW). Senza una scelta nel Setup valgono tutti e due.
pub fn n2k_from(source: &str) -> bool {
    n2k_picked(&crate::setup::section("hardware"), source)
}

fn n2k_picked(hw: &Value, source: &str) -> bool {
    match hw["n2k"]["source"].as_str() {
        Some(s @ ("board8" | "heltec")) => s == source,
        _ => true,
    }
}

// ---------- Batterie, telecamere, riconoscimento: si usano salvo un "No" nel Setup ----------

fn allowed(key: &str) -> bool {
    crate::setup::section("hardware")[key]["enabled"].as_bool() != Some(false)
}

pub fn power_allowed() -> bool {
    allowed("power")
}

pub fn cameras_allowed() -> bool {
    allowed("cameras")
}

pub fn vision_allowed() -> bool {
    cameras_allowed() && allowed("vision")
}

pub fn ais_allowed() -> bool {
    allowed("ais")
}

pub fn pilot_allowed() -> bool {
    allowed("pilot")
}

/// Il giroscopio via cavo è scelto e acceso.
pub fn gyro_eth_enabled() -> bool {
    gyro_eth_now().enabled
}

/// Almeno una scheda di uscite (8DI8DO o Modbus 16 relè) è accesa.
pub fn any_board_enabled() -> bool {
    BOARDS.iter().any(|b| board_now(b).enabled)
}

/// Dalla rete NMEA 2000 è arrivato almeno un messaggio da quando il core è partito.
pub fn n2k_ever_seen() -> bool {
    N2K_LAST.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// Batterie e caricabatterie impostati per la lettura Bluetooth.
pub fn power_configured() -> usize {
    crate::setup::ble_targets().len() + crate::setup::victron_keys().len()
}

pub fn cameras_configured() -> usize {
    crate::cameras::parse(&crate::setup::section("cameras")).len()
}

pub fn heltec_enabled() -> bool {
    HWant::now().enabled
}

async fn heltec_changed(want: &HWant) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if HWant::now() != *want {
            return;
        }
    }
}

/// Heltec comandata dal Setup. Una Heltec scritta in core.toml non parte da sé: diventa la
/// scelta di partenza di questa (porta e priorità), così il Setup può sempre accenderla o spegnerla.
pub fn spawn_heltec(bus: Arc<Bus>, node: &Arc<Mutex<Node>>, cfg: &Config) -> Arc<Input> {
    let mut priority = HELTEC_PRIORITY;
    if let Some(s) = cfg
        .sources
        .iter()
        .find(|s| matches!(s.kind, SourceKind::Modem { .. }))
    {
        if let SourceKind::Modem { device } = &s.kind {
            *HELTEC_TOML.lock().unwrap() = Some((device.clone(), s.priority));
        }
        priority = s.priority.max(1);
    }
    let (input, mut queue) = modem_input(bus, node, HELTEC_NAME, priority);
    *HELTEC.lock().unwrap() = Some(input.clone());
    let task = input.clone();
    tokio::spawn(async move {
        loop {
            let want = HWant::now();
            if !want.enabled {
                modem_attach(&task, false);
                task.set_connected(false, None);
                task.set_device_info(None);
                heltec_changed(&want).await;
                continue;
            }
            modem_attach(&task, true);
            tokio::select! {
                _ = run_modem(task.clone(), want.device.clone(), &mut queue) => {}
                _ = heltec_changed(&want) => {}
            }
            modem_attach(&task, false);
            task.set_connected(false, None);
        }
    });
    input
}
static INPUT: Mutex<Option<Arc<Input>>> = Mutex::new(None);
static USED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn set_phase(state: &'static str, port: Option<String>, baud: u32) {
    *PHASE.lock().unwrap() = Some(Phase { state, port, baud });
}

pub fn enabled() -> bool {
    Want::now().enabled
}

/// Porte seriali già date a una sorgente di core.toml: il GPS USB non le tocca.
fn used_by_config(cfg: &Config) -> Vec<PathBuf> {
    cfg.sources
        .iter()
        .filter_map(|s| match &s.kind {
            SourceKind::Serial { device, .. } | SourceKind::Seatalk { device, .. } => {
                Some(device.clone())
            }
            SourceKind::Modem { device } if device != "auto" => Some(device.clone()),
            _ => None,
        })
        .map(|d| std::fs::canonicalize(&d).unwrap_or_else(|_| PathBuf::from(d)))
        .collect()
}

/// Una porta seriale vista da Linux, col nome leggibile del dispositivo.
#[derive(Clone, Debug, PartialEq)]
struct Port {
    path: String,
    name: String,
    /// già di un'altra sorgente o di una scheda Heltec
    used: bool,
}

/// Nome leggibile da /dev/serial/by-id: `usb-Prolific_Technology_Inc._USB-Serial_Controller-if00-port0`
/// → `Prolific Technology Inc. USB-Serial Controller`.
fn pretty(id: &str) -> String {
    let s = id.strip_prefix("usb-").unwrap_or(id);
    let s = match s.rfind("-if") {
        Some(i) => &s[..i],
        None => s,
    };
    s.replace('_', " ")
}

fn list_ports_in(by_id: &Path, dev: &Path, used: &[PathBuf]) -> Vec<Port> {
    let mut out = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(by_id) {
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let heltec = MODEM_IDS.iter().any(|id| name.contains(id));
            out.push(Port {
                path: path.to_string_lossy().into_owned(),
                name: pretty(&name),
                used: heltec || used.contains(&real),
            });
            seen.push(real);
        }
    }
    // Senza /dev/serial/by-id (computer senza udev, Docker…) si guardano ttyUSB e ttyACM.
    if let Ok(rd) = std::fs::read_dir(dev) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("ttyUSB") || name.starts_with("ttyACM")) {
                continue;
            }
            let path = e.path();
            let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.contains(&real) {
                continue;
            }
            out.push(Port {
                path: path.to_string_lossy().into_owned(),
                name: name.clone(),
                used: used.contains(&real),
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn list_ports() -> Vec<Port> {
    let used = USED.lock().unwrap().clone();
    list_ports_in(Path::new("/dev/serial/by-id"), Path::new("/dev"), &used)
}

/// Frase di un ricevitore satellitare (`$GP…`, `$GN…`, `$GL…`…) con il checksum giusto.
fn is_gps_sentence(raw: &[u8]) -> bool {
    let Ok(t) = std::str::from_utf8(raw) else {
        return false;
    };
    let t = t.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    let Some(body) = t.strip_prefix("$G") else {
        return false;
    };
    let Some((data, sum)) = body.split_once('*') else {
        return false;
    };
    let Some(Ok(want)) = sum.get(..2).map(|h| u8::from_str_radix(h, 16)) else {
        return false;
    };
    let got = b'G' ^ data.bytes().fold(0u8, |a, b| a ^ b);
    got == want && data.len() >= 5
}

/// Ascolta `device` a `baud` per un po': vero se arrivano almeno due frasi GPS buone.
async fn probe_one(device: &str, baud: u32) -> bool {
    use tokio_serial::{SerialPort, SerialPortBuilderExt};
    let Ok(mut port) = tokio_serial::new(device, baud).open_native_async() else {
        return false;
    };
    // DTR e RTS bassi: su molte schede ESP32 riavvierebbero il processore.
    let _ = port.write_data_terminal_ready(false);
    let _ = port.write_request_to_send(false);
    let mut buf = [0u8; 1024];
    let mut line: Vec<u8> = Vec::new();
    let mut good = 0;
    let end = tokio::time::Instant::now() + PROBE;
    while let Ok(Ok(n)) = tokio::time::timeout_at(end, port.read(&mut buf)).await {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if is_gps_sentence(&line) {
                    good += 1;
                    if good >= 2 {
                        return true;
                    }
                }
                line.clear();
            } else if line.len() < 200 {
                line.push(b);
            }
        }
    }
    false
}

/// Cerca la porta e la velocità del GPS secondo quanto chiesto nel Setup.
async fn find(want: &Want) -> Option<(String, u32)> {
    let devices: Vec<String> = if want.device == "auto" {
        list_ports()
            .into_iter()
            .filter(|p| !p.used)
            .map(|p| p.path)
            .collect()
    } else {
        vec![want.device.clone()]
    };
    let bauds: Vec<u32> = if want.baud == 0 {
        BAUDS.to_vec()
    } else {
        vec![want.baud]
    };
    for d in &devices {
        for &b in &bauds {
            if Want::now() != *want {
                return None; // il Setup è cambiato mentre si cercava
            }
            if probe_one(d, b).await {
                return Some((d.clone(), b));
            }
        }
    }
    None
}

/// Finisce quando il Setup del GPS cambia.
async fn changed(want: &Want) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if Want::now() != *want {
            return;
        }
    }
}

async fn run(input: Arc<Input>) {
    use tokio_serial::SerialPortBuilderExt;
    loop {
        let want = Want::now();
        if !want.enabled {
            set_phase("off", None, 0);
            input.set_connected(false, None);
            input.set_device_info(None);
            changed(&want).await;
            continue;
        }
        set_phase("searching", None, 0);
        let Some((dev, baud)) = find(&want).await else {
            if Want::now() == want {
                set_phase("notfound", None, 0);
                input.set_connected(false, Some("nessun GPS USB trovato".into()));
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = changed(&want) => {}
                }
            }
            continue;
        };
        match tokio_serial::new(&dev, baud).open_native_async() {
            Ok(port) => {
                set_phase("connected", Some(dev.clone()), baud);
                input.set_device_info(Some(format!("{dev} · {baud} baud")));
                input.set_connected(true, None);
                tokio::select! {
                    err = read_lines(port, &input, Some(IDLE)) => {
                        input.set_connected(false, Some(format!("{dev}: {err}")));
                    }
                    _ = changed(&want) => input.set_connected(false, None),
                }
            }
            Err(e) => input.set_connected(false, Some(format!("{dev}: {e}"))),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Sorgente sempre pronta: lavora solo se il Setup accende il GPS USB.
pub fn spawn(bus: Arc<Bus>, cfg: &Config) -> Arc<Input> {
    *USED.lock().unwrap() = used_by_config(cfg);
    let input = Input::new(bus, Source::new(NAME, PRIORITY), "GPS USB".into());
    *INPUT.lock().unwrap() = Some(input.clone());
    tokio::spawn(run(input.clone()));
    input
}

#[derive(serde::Deserialize)]
struct Q {
    #[serde(default)]
    ports: Option<u8>,
}

/// GET /api/v1/hardware: stato del GPS USB (e, con `?ports=1`, le porte seriali viste).
async fn status(headers: HeaderMap, Query(q): Query<Q>) -> Response {
    if !crate::setup::session_or_first(&headers) {
        return crate::setup::denied();
    }
    let want = Want::now();
    let ph = PHASE.lock().unwrap().clone().unwrap_or_default();
    let view = INPUT.lock().unwrap().as_ref().map(|i| i.view());
    let mut gps = json!({
        "enabled": want.enabled,
        "device": want.device,
        "baud": want.baud,
        "state": if ph.state.is_empty() { "off" } else { ph.state },
        "port": ph.port,
        "portBaud": ph.baud,
        "byHeltec": heltec_has_gps(&crate::setup::section("hardware")),
    });
    if let Some(v) = view {
        gps["sentences"] = v.sentences.into();
        gps["errors"] = v.errors.into();
        gps["lastAgeMs"] = json!(v.last_age_ms);
        gps["error"] = json!(v.last_error);
    }
    let hw_want = HWant::now();
    let mut heltec = json!({
        "enabled": hw_want.enabled,
        "device": hw_want.device,
        "inConfigFile": false,
    });
    if let Some(v) = HELTEC.lock().unwrap().as_ref().map(|i| i.view()) {
        heltec["connected"] = v.connected.into();
        heltec["sentences"] = v.sentences.into();
        heltec["loraPackets"] = v.lora_packets.into();
        heltec["lastAgeMs"] = json!(v.last_age_ms);
        heltec["error"] = json!(v.last_error);
        heltec["info"] = json!(v.device_info);
    }
    let n2k_last = N2K_LAST.load(std::sync::atomic::Ordering::Relaxed);
    let n2k = json!({
        "allowed": n2k_allowed(),
        "bridge": crate::n2kbridge::status(),
        "lastAgeMs": (n2k_last > 0).then(|| crate::bus::now_ms().saturating_sub(n2k_last)),
    });
    let mut out = json!({
        "board8": board_status(&BOARDS[0]),
        "relays16": board_status(&BOARDS[1]),
        "gyro": gyro_status(),
        "n2k": n2k,
        "power": power_status(),
        "ais": ais_status(),
        "pilot": json!({
            "allowed": pilot_allowed(),
            "lastSeenMs": crate::autopilot::last_seen_ms(),
            "commands": crate::setup::section("autopilot")["commands"].as_bool() == Some(true),
            "link": seatalk_configured(),
        }),
        "cameras": cameras_status(),
        "gps": gps,
        "heltec": heltec,
        "demo": crate::demo::active(),
        "computer": computer(),
        "net": crate::rete::status(&boards_ips(), Path::new("/.dockerenv").exists()),
    });
    if q.ports == Some(1) {
        out["ports"] = list_ports()
            .into_iter()
            .map(|p| json!({ "path": p.path, "name": p.name, "used": p.used }))
            .collect();
    }
    Json(out).into_response()
}

/// Su che cosa gira il core: Raspberry (modello dal device tree), Docker (computer Windows,
/// macOS o Linux con la demo in contenitore: il sistema vero non si vede da qui) o Linux.
fn computer() -> Value {
    let model = std::fs::read_to_string("/proc/device-tree/model")
        .ok()
        .map(|m| m.trim_end_matches('\0').trim().to_string())
        .filter(|m| !m.is_empty());
    json!({
        "kind": computer_kind(model.as_deref(), Path::new("/.dockerenv").exists()),
        "model": model,
        "code": crate::licenza::this_pi_code(),
    })
}

fn computer_kind(model: Option<&str>, docker: bool) -> &'static str {
    if model.is_some_and(|m| m.contains("Raspberry Pi")) {
        "raspberry"
    } else if docker {
        "docker"
    } else {
        "linux"
    }
}

fn ais_status() -> Value {
    let (messages, _, last) = crate::ais::stats();
    json!({
        "allowed": ais_allowed(),
        "messages": messages,
        "lastAgeMs": (last > 0).then(|| crate::bus::now_ms().saturating_sub(last)),
        "targets": crate::ais::targets(),
    })
}

static SEATALK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// C'è un'interfaccia SeaTalk in core.toml (per comandare il pilota).
fn seatalk_configured() -> bool {
    SEATALK.load(std::sync::atomic::Ordering::Relaxed)
}

fn power_status() -> Value {
    let b = crate::ble::status();
    let devices = b["devices"].as_array().map_or(0, Vec::len);
    json!({
        "allowed": power_allowed(),
        "listening": b["listening"],
        "problem": b["problem"],
        "devices": devices,
        "configured": power_configured(),
    })
}

fn cameras_status() -> Value {
    let n = cameras_configured();
    let v = crate::camvision::vision_report();
    json!({
        "allowed": cameras_allowed(),
        "configured": n,
        "visionAllowed": vision_allowed(),
        "vision": v.map(|(age, r)| json!({ "ageS": age, "hailo": r["hailo"], "model": r["model"], "error": r["error"] })),
    })
}

pub fn router() -> Router {
    Router::new().route("/api/v1/hardware", get(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn n2k_source_choice() {
        for (hw, board8, heltec) in [
            (json!(null), true, true),
            (json!({ "n2k": { "enabled": true } }), true, true),
            (json!({ "n2k": { "source": "board8" } }), true, false),
            (json!({ "n2k": { "source": "heltec" } }), false, true),
        ] {
            assert_eq!(n2k_picked(&hw, "board8"), board8, "{hw}");
            assert_eq!(n2k_picked(&hw, "heltec"), heltec, "{hw}");
        }
    }

    fn with_sum(body: &str) -> String {
        let s = body.bytes().fold(0u8, |a, b| a ^ b);
        format!("${body}*{s:02X}")
    }

    #[test]
    fn sentences() {
        let rmc = with_sum("GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W");
        assert!(is_gps_sentence(rmc.as_bytes()));
        assert!(is_gps_sentence(format!("{rmc}\r\n").as_bytes()));
        assert!(is_gps_sentence(with_sum("GNGGA,1,2,3").as_bytes()));
        // checksum sbagliato, niente checksum, non GPS, rumore a velocità sbagliata
        assert!(!is_gps_sentence(b"$GPRMC,123519,A*00"));
        assert!(!is_gps_sentence(b"$GPRMC,123519,A,4807.038"));
        assert!(!is_gps_sentence(with_sum("IIMWV,045,R,10,N,A").as_bytes()));
        assert!(!is_gps_sentence(&[0xff, 0x80, 0x24, 0x47, 0x00]));
    }

    #[test]
    fn want_from_setup() {
        let w = Want::from(&json!({}));
        assert_eq!(
            w,
            Want {
                enabled: false,
                device: "auto".into(),
                baud: 0
            }
        );
        let w = Want::from(&json!({ "gps": { "enabled": true, "device": "", "baud": 9600 } }));
        assert_eq!(
            w,
            Want {
                enabled: true,
                device: "auto".into(),
                baud: 9600
            }
        );
        // con la Heltec V4 (GPS suo) il GPS USB resta spento; con una V2 senza GPS no
        let both = json!({ "gps": { "enabled": true }, "heltec": { "enabled": true } });
        assert!(!Want::from(&both).enabled);
        let v2 = json!({ "gps": { "enabled": true }, "heltec": { "enabled": true, "gps": false } });
        assert!(Want::from(&v2).enabled);
        // velocità strane = automatico
        let w = Want::from(&json!({ "gps": { "enabled": true, "baud": 1234 } }));
        assert_eq!(w.baud, 0);
    }

    #[test]
    fn heltec_want() {
        let off = HWant {
            enabled: false,
            device: "auto".into(),
        };
        assert_eq!(HWant::from(&json!({}), None), off);
        let w = HWant::from(
            &json!({ "heltec": { "enabled": true, "device": "/dev/x" } }),
            None,
        );
        assert_eq!(
            w,
            HWant {
                enabled: true,
                device: "/dev/x".into()
            }
        );
        // Heltec in core.toml: accesa finché il Setup non sceglie, poi decide il Setup
        assert!(HWant::from(&json!({}), Some("auto")).enabled);
        assert!(!HWant::from(&json!({ "heltec": { "enabled": false } }), Some("auto")).enabled);
    }

    #[test]
    fn gyro_eth() {
        // Senza scelta o con "senza fili": la scheda via cavo non si cerca.
        assert!(!gyro_eth_want(&json!({})).enabled);
        assert!(!gyro_eth_want(&json!({ "gyro": { "kind": "wireless" } })).enabled);
        let w = gyro_eth_want(&json!({ "gyro": { "kind": "ethernet" } }));
        assert!(w.enabled);
        assert_eq!(w.addr, "192.168.50.12:10110");
        let w = gyro_eth_want(&json!({ "gyro": { "kind": "ethernet", "ip": " 10.0.0.5 " } }));
        assert_eq!(w.addr, "10.0.0.5:10110");
        // Un "No" esplicito lo spegne.
        let w = gyro_eth_want(&json!({ "gyro": { "kind": "ethernet", "enabled": false } }));
        assert!(!w.enabled);
    }

    #[test]
    fn boards() {
        let b = &BOARDS[0];
        assert_eq!(
            board_want(&json!({}), b, None),
            BWant {
                enabled: false,
                addr: "192.168.50.10:4210".into()
            }
        );
        let t = board_want(&json!({}), b, Some("10.0.0.5:4210"));
        assert!(t.enabled && t.addr == "10.0.0.5:4210");
        let s = board_want(
            &json!({ "board8": { "enabled": true, "ip": "192.168.50.20" } }),
            b,
            Some("x"),
        );
        assert_eq!(s.addr, "192.168.50.20:4210");
        assert!(
            !board_want(
                &json!({ "relays16": { "enabled": false } }),
                &BOARDS[1],
                Some("x")
            )
            .enabled
        );
    }

    #[test]
    fn kinds() {
        assert_eq!(
            computer_kind(Some("Raspberry Pi 5 Model B Rev 1.0"), false),
            "raspberry"
        );
        assert_eq!(computer_kind(None, true), "docker");
        assert_eq!(computer_kind(Some("Some board"), false), "linux");
    }

    #[test]
    fn names() {
        assert_eq!(
            pretty("usb-Prolific_Technology_Inc._USB-Serial_Controller-if00-port0"),
            "Prolific Technology Inc. USB-Serial Controller"
        );
        assert_eq!(
            pretty("usb-u-blox_AG_-_www.u-blox.com_u-blox_7_-_GPS_GNSS_Receiver-if00"),
            "u-blox AG - www.u-blox.com u-blox 7 - GPS GNSS Receiver"
        );
    }

    #[test]
    fn ports_skip_heltec_and_used() {
        let dir = std::env::temp_dir().join(format!("usbgps-{}", std::process::id()));
        let by_id = dir.join("by-id");
        let dev = dir.join("dev");
        std::fs::create_dir_all(&by_id).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        for n in ["ttyUSB0", "ttyACM0", "ttyACM1", "tty1"] {
            std::fs::write(dev.join(n), "").unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(
                dev.join("ttyUSB0"),
                by_id.join("usb-Prolific_USB-Serial-if00-port0"),
            )
            .unwrap();
            symlink(
                dev.join("ttyACM0"),
                by_id.join("usb-Espressif_USB_JTAG-if00"),
            )
            .unwrap();
        }
        let used = vec![std::fs::canonicalize(dev.join("ttyACM1")).unwrap()];
        let p = list_ports_in(&by_id, &dev, &used);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(p.len(), 3, "{p:?}");
        let gps = p.iter().find(|x| x.name == "Prolific USB-Serial").unwrap();
        assert!(!gps.used);
        assert!(
            p.iter()
                .find(|x| x.name.contains("Espressif"))
                .unwrap()
                .used
        );
        assert!(p.iter().find(|x| x.name == "ttyACM1").unwrap().used);
    }
}
