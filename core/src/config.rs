//! Configurazione (TOML), di solito in /etc/navigate/core.toml.

use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub boat: Boat,
    pub simulator: Simulator,
    #[serde(rename = "source")]
    pub sources: Vec<SourceCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// Indirizzo e porta di ascolto.
    pub listen: String,
    /// Cartella dell'interfaccia web servita come file statici.
    pub ui_dir: Option<PathBuf>,
    /// File scritto quando lo schermo di bordo chiede di uscire al desktop.
    pub kiosk_exit_file: Option<PathBuf>,
    /// Dati che restano: impostazioni del nodo LoRa, waypoint e rotte, traccia.
    /// Sotto systemd vale $STATE_DIRECTORY (/var/lib/navigate).
    pub data_dir: Option<PathBuf>,
    /// Carte offline a tasselli z/x/y.jpg (es. dal repository Navigate-carte).
    pub tiles_dir: Option<PathBuf>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8080".into(),
            ui_dir: None,
            kiosk_exit_file: None,
            data_dir: None,
            tiles_dir: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Boat {
    /// Offset del trasduttore di profondità in metri (+ superficie, - chiglia).
    pub depth_offset: f64,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Simulator {
    pub enabled: bool,
    /// 1 = tempo reale. Valori più alti accelerano la navigazione simulata.
    pub time_scale: f64,
}

impl Default for Simulator {
    fn default() -> Self {
        Self {
            enabled: false,
            time_scale: 1.0,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SourceCfg {
    pub name: String,
    /// 1 = sorgente preferita. Una sorgente con numero più alto subentra
    /// solo se quella preferita tace per più di 5 secondi.
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(flatten)]
    pub kind: SourceKind,
}

fn default_priority() -> u8 {
    10
}

#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SourceKind {
    /// GPS USB o adattatore seriale NMEA 0183.
    Serial {
        device: String,
        #[serde(default = "default_baud")]
        baud: u32,
    },
    /// Gateway Wi-Fi/Ethernet che trasmette NMEA in UDP (broadcast o unicast).
    Udp { listen: String },
    /// Gateway che offre NMEA su una porta TCP.
    Tcp { connect: String },
    /// Heltec V2/V4 con il firmware "modem" Navigate/NavPlotter via USB (115200 baud):
    /// righe `GPS <frase NMEA>` dal GPS della V4. `device = "auto"` cerca la scheda da solo.
    Modem {
        #[serde(default = "default_auto")]
        device: String,
    },
    /// Rete NMEA 2000 attraverso un'interfaccia CAN di Linux (SocketCAN), per esempio il
    /// modulo Waveshare RS485 CAN HAT: `interface = "can0"`. Solo lettura.
    Can {
        #[serde(default = "default_can")]
        interface: String,
    },
    /// Scheda di ingressi e uscite con il firmware Navigate (per ora la Waveshare 8DI8DO):
    /// `connect = "192.168.50.10:4210"`. Pubblica `io.<nome>.di1…8` e `io.<nome>.do1…8`.
    Io { connect: String },
    /// Scheda relè Modbus TCP (Waveshare Modbus POE ETH Relay 16CH, "modbus16relays"):
    /// `connect = "192.168.50.11:502"`. Pubblica `io.<nome>.do1…16`; il pannello la comanda.
    /// `rtu = true`: la scheda in modo trasparente (protocollo "None", porta 4196) e le
    /// richieste in Modbus RTU con CRC dentro la connessione TCP.
    Modbus {
        connect: String,
        #[serde(default)]
        rtu: bool,
    },
    /// Interfaccia SeaTalk 1 (pilota automatico e strumenti Raymarine/Autohelm vecchi) che
    /// scambia i datagrammi come righe `$STALK`: la schedina `firmware/seatalk-bridge` o un
    /// Digital Yacht ST-NMEA (ISO). `device = "/dev/serial/by-id/..."`, `baud` (4800).
    Seatalk {
        device: String,
        #[serde(default = "default_baud")]
        baud: u32,
    },
}

fn default_can() -> String {
    "can0".into()
}

fn default_auto() -> String {
    "auto".into()
}

fn default_baud() -> u32 {
    4800
}

impl SourceKind {
    pub fn label(&self) -> String {
        match self {
            SourceKind::Serial { device, baud } => format!("seriale {device} @ {baud}"),
            SourceKind::Udp { listen } => format!("UDP {listen}"),
            SourceKind::Tcp { connect } => format!("TCP {connect}"),
            SourceKind::Modem { device } => format!("Heltec modem {device}"),
            SourceKind::Can { interface } => format!("NMEA 2000 {interface}"),
            SourceKind::Io { connect } => format!("scheda I/O {connect}"),
            SourceKind::Modbus { connect, .. } => format!("scheda I/O Modbus {connect}"),
            SourceKind::Seatalk { device, baud } => format!("SeaTalk {device} @ {baud}"),
        }
    }
}

pub fn load(path: &std::path::Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn example_config_parses() {
        let text = include_str!("../core.example.toml");
        let c: super::Config = toml::from_str(text).unwrap();
        assert!(!c.simulator.enabled);
        assert!(c.sources.is_empty());
        let c: super::Config = toml::from_str(
            r#"
            [[source]]
            name = "gps"
            kind = "serial"
            device = "/dev/ttyACM0"
            baud = 9600
            priority = 1

            [[source]]
            name = "wifi"
            kind = "udp"
            listen = "0.0.0.0:10110"
            "#,
        )
        .unwrap();
        assert_eq!(c.sources.len(), 2);
        let c: super::Config =
            toml::from_str("[[source]]\nname = \"n2k\"\nkind = \"can\"\npriority = 2\n").unwrap();
        assert!(
            matches!(&c.sources[0].kind, super::SourceKind::Can { interface } if interface == "can0")
        );
        assert!(!c.simulator.enabled);
    }
}
