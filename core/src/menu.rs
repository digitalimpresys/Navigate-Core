//! Voci del menu in basso: si vedono solo quelle di ciò che c'è a bordo (Setup →
//! Configurazione). Vale il "Sì / No" del Setup; senza una scelta, come nella pagina
//! Configurazione, vale quello che il core sente o ha già impostato. Una volta sentito resta fino
//! al riavvio, così una voce non va e viene. In dimostrazione si vedono tutte, perché tutto è simulato.
//! Le voci escono da `GET /api/v1/info` ("menu"), lette da ui/js/dock.js.

use serde_json::{Value, json};
use std::sync::Mutex;

use crate::bus::{Bus, Entry};
use crate::config::{Config, SourceKind};
use crate::hardware;

/// Sorgenti NMEA 0183 di core.toml: possono portare strumenti senza la rete NMEA 2000.
static NMEA_0183: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn init(cfg: &Config) {
    *NMEA_0183.lock().unwrap() = cfg
        .sources
        .iter()
        .filter(|s| {
            matches!(
                s.kind,
                SourceKind::Serial { .. }
                    | SourceKind::Udp { .. }
                    | SourceKind::Tcp { .. }
                    | SourceKind::Seatalk { .. }
            )
        })
        .map(|s| s.name.clone())
        .collect();
}

/// Quello che il core sente o ha impostato, per le voci senza una scelta nel Setup.
#[derive(Default)]
struct Seen {
    /// Rete esterna scelta nel Setup (Chimera): i suoi messaggi stanno nella pagina LoRa.
    external: bool,
    heltec: bool,
    gyro: bool,
    board: bool,
    n2k: bool,
    instruments_0183: bool,
    wind_0183: bool,
    motor_boat: bool,
    power: bool,
    cameras: bool,
    ais: bool,
    pilot: bool,
}

const INSTRUMENT_PATHS: [&str; 6] = [
    "nav.depth",
    "nav.stw",
    "wind.awa",
    "wind.aws",
    "wind.twa",
    "env.waterTemp",
];

const WIND_PATHS: [&str; 3] = ["wind.awa", "wind.aws", "wind.twa"];

impl Seen {
    fn now(bus: &Bus) -> Seen {
        let real = |p: &str| {
            bus.get(p)
                .filter(|e: &Entry| &*e.src != crate::sim::SOURCE_NAME)
        };
        let names = NMEA_0183.lock().unwrap().clone();
        let from_0183 = |paths: &[&str]| {
            paths
                .iter()
                .any(|p| real(p).is_some_and(|e| names.iter().any(|n| **n == *e.src)))
        };
        Seen {
            external: crate::chimera::enabled(),
            heltec: hardware::heltec_enabled(),
            gyro: hardware::gyro_eth_enabled() || real("sys.imu.calibration").is_some(),
            board: hardware::any_board_enabled(),
            n2k: hardware::n2k_ever_seen(),
            instruments_0183: from_0183(&INSTRUMENT_PATHS),
            wind_0183: from_0183(&WIND_PATHS),
            motor_boat: crate::setup::section("boat")["kind"].as_str() == Some("motor"),
            power: hardware::power_configured() > 0 || real("elec.battery.house.voltage").is_some(),
            cameras: hardware::cameras_configured() > 0,
            ais: crate::ais::stats().0 > 0,
            pilot: crate::autopilot::last_seen_ms().is_some()
                || crate::setup::section("autopilot")["commands"].as_bool() == Some(true),
        }
    }
}

fn items(hw: &Value, traffic: &Value, demo: bool, seen: &Seen) -> Value {
    let on = |k: &str, seen: bool| demo || hw[k]["enabled"].as_bool().unwrap_or(seen);
    // Setup → Traffico può nascondere LoRa e AIS anche se a bordo ci sono.
    let shown = |k: &str| traffic[k].as_bool() != Some(false);
    json!({
        "instruments": on("n2k", seen.n2k) || on("gyro", seen.gyro) || seen.instruments_0183,
        // Schermata Vento della Navigazione: barca a vela con gli strumenti del vento.
        "wind": !seen.motor_boat && (on("n2k", seen.n2k) || seen.wind_0183),
        "pilot": on("pilot", seen.pilot),
        "boats": (on("heltec", seen.heltec) && shown("lora")) || seen.external,
        "ais": on("ais", seen.ais) && shown("ais"),
        "cameras": on("cameras", seen.cameras),
        "energy": on("power", seen.power),
        // Le schede tengono già conto del Setup e di core.toml.
        "panel": demo || seen.board,
    })
}

pub fn view(bus: &Bus) -> Value {
    items(
        &crate::setup::section("hardware"),
        &crate::setup::section("traffic"),
        crate::demo::active(),
        &Seen::now(bus),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(v: &Value) -> Vec<&str> {
        v.as_object()
            .unwrap()
            .iter()
            .filter(|(_, on)| on.as_bool() == Some(true))
            .map(|(k, _)| k.as_str())
            .collect()
    }

    #[test]
    fn setup_choice_wins() {
        let none = Seen::default();
        assert!(shown(&items(&json!({}), &json!({}), false, &none)).is_empty());
        // "Sì" nel Setup: la voce c'è anche se l'apparecchio ancora non si sente.
        let hw = json!({ "ais": { "enabled": true }, "power": { "enabled": true } });
        assert_eq!(
            shown(&items(&hw, &Value::Null, false, &none)),
            ["ais", "energy"]
        );
        // "No" nel Setup: la voce sparisce anche se qualcosa si sente.
        let seen = Seen {
            ais: true,
            pilot: true,
            ..Seen::default()
        };
        let hw = json!({ "ais": { "enabled": false } });
        assert_eq!(shown(&items(&hw, &json!({}), false, &seen)), ["pilot"]);
    }

    #[test]
    fn instruments_from_any_source() {
        for (k, want) in [
            ("n2k", vec!["instruments", "wind"]),
            ("gyro", vec!["instruments"]),
        ] {
            let hw = json!({ k: { "enabled": true } });
            let v = items(&hw, &json!({}), false, &Seen::default());
            assert_eq!(shown(&v), want);
        }
        let seen = Seen {
            instruments_0183: true,
            ..Seen::default()
        };
        let hw = json!({ "n2k": { "enabled": false }, "gyro": { "enabled": false } });
        assert_eq!(
            shown(&items(&hw, &json!({}), false, &seen)),
            ["instruments"]
        );
    }

    #[test]
    fn wind_only_on_sailing_boats() {
        let hw = json!({ "n2k": { "enabled": true } });
        let motor = Seen {
            wind_0183: true,
            motor_boat: true,
            ..Seen::default()
        };
        for demo in [false, true] {
            assert_eq!(items(&hw, &json!({}), demo, &motor)["wind"], false);
        }
        // Senza rete NMEA 2000 basta il vento da una sorgente NMEA 0183.
        let sail = Seen {
            wind_0183: true,
            ..Seen::default()
        };
        assert_eq!(items(&json!({}), &json!({}), false, &sail)["wind"], true);
    }

    #[test]
    fn demo_shows_all_but_traffic_choices() {
        let hw = json!({ "ais": { "enabled": false }, "pilot": { "enabled": false } });
        let none = Seen::default();
        assert_eq!(shown(&items(&hw, &json!({}), true, &none)).len(), 8);
        let v = items(&hw, &json!({ "lora": false }), true, &none);
        assert_eq!(v["boats"], false);
        assert_eq!(v["ais"], true);
        // solo con la rete esterna la pagina LoRa c'è comunque
        let ext = Seen {
            external: true,
            ..Seen::default()
        };
        assert_eq!(
            shown(&items(&json!({}), &json!({}), false, &ext)),
            ["boats"]
        );
    }
}
