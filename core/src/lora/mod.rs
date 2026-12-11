//! Rete LoRa Navigate/NavPlotter tramite la Heltec "modem": posizioni delle altre
//! barche, mesh, chat, allarme di collisione, traccia; stessa API JSON dei nodi.

pub mod chat;
pub mod mesh;
pub mod node;
pub mod protocol;
pub mod rng;
pub mod track;
pub mod traffic;

use std::sync::OnceLock;
use std::time::Instant;

/// Secondi monotoni dall'avvio del programma (i tempi della radio).
pub fn mono() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use node::Node;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const KN: f64 = 1852.0 / 3600.0;

/// Il ciclo del nodo (ogni 100 ms): prende la nostra posizione dal bus (qualunque
/// sorgente: GPS della Heltec, GPS USB, gateway...), fa girare radio, allarme e traccia,
/// e pubblica le barche vicine sul bus per la carta della plancia.
pub fn spawn_node_task(bus: Arc<Bus>, node: Arc<Mutex<Node>>) {
    tokio::spawn(async move {
        let src = Source::new("lora", 5);
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
        let mut last_fix_ts = 0u64;
        let mut last_publish = 0.0f64;
        loop {
            tick.tick().await;
            let now = mono();
            let wall = now_ms();
            let fresh = |p: &str| bus.get(p).filter(|e| wall.saturating_sub(e.ts) <= FRESH_MS);
            let num = |p: &str| fresh(p).and_then(|e| e.value.as_f64());
            {
                let mut n = node.lock().unwrap();
                if let Some(pos) = bus.get("nav.position")
                    && pos.ts != last_fix_ts
                    && wall.saturating_sub(pos.ts) <= FRESH_MS
                    && let (Some(lat), Some(lon)) =
                        (pos.value["lat"].as_f64(), pos.value["lon"].as_f64())
                {
                    last_fix_ts = pos.ts;
                    // Mai una posizione vera con velocità o rotta inventate, o il contrario
                    // (sorgenti vere diverse vanno bene).
                    let pos_sim = crate::routesim::is_sim_source(&pos.src);
                    let same = |p: &str| {
                        fresh(p)
                            .filter(|e| crate::routesim::is_sim_source(&e.src) == pos_sim)
                            .and_then(|e| e.value.as_f64())
                    };
                    let sog = same("nav.sog").map(|v| v / KN).unwrap_or(0.0);
                    let cog = same("nav.cog").map(f64::to_degrees);
                    n.own.update(lat, lon, sog, cog, now);
                    n.own.simulated = crate::routesim::is_sim_source(&pos.src);
                    n.own.sats = fresh("sys.gnss.sats")
                        .and_then(|e| e.value.as_i64())
                        .unwrap_or(0);
                    n.own.hdop =
                        num("sys.gnss.hdop").unwrap_or(if n.own.simulated { 1.0 } else { 99.9 });
                    n.own.utc = utc_hms(wall / 1000);
                }
                n.att = num("nav.headingMagnetic").map(|h| {
                    let roll = num("nav.roll").map(f64::to_degrees).unwrap_or(0.0);
                    let pitch = num("nav.pitch").map(f64::to_degrees).unwrap_or(0.0);
                    let acc = fresh("sys.imu.calibration").and_then(|e| e.value.as_i64());
                    (h.to_degrees(), roll, pitch, acc)
                });
                let reports = crate::ais::drain();
                if !reports.is_empty() {
                    // La nostra barca (MMSI del Setup → Barca), vista dal nostro trasponder: non è traffico.
                    let own_mmsi = crate::setup::section("boat")["mmsi"]
                        .as_str()
                        .and_then(|m| m.trim().parse::<u32>().ok());
                    for (r, st) in reports {
                        if Some(r.mmsi) != own_mmsi {
                            n.traffic.heard_ais(&r, st.as_ref(), now);
                        }
                    }
                }
                n.tick(now, (wall / 1000) as i64);
            }
            if now - last_publish >= 1.0 {
                last_publish = now;
                let (targets, alarm) = {
                    let mut n = node.lock().unwrap();
                    // Setup → Traffico: quali barche mostrare (tutte, se non dice niente).
                    let tr = crate::setup::section("traffic");
                    n.traffic.hide_lora = tr["lora"] == json!(false);
                    n.traffic.hide_ais = tr["ais"] == json!(false);
                    let shown: Vec<&traffic::Target> = n
                        .traffic
                        .targets
                        .values()
                        .filter(|t| !t.stale(now) && !n.traffic.hidden(t))
                        .collect();
                    crate::ais::set_counts(
                        shown.iter().filter(|t| t.ais).count(),
                        shown.iter().filter(|t| !t.ais).count(),
                    );
                    let t: Vec<Value> = shown
                        .iter()
                        .filter_map(|t| {
                            // Una barca con AIS e LoRa insieme: si mostra una volta, quella AIS.
                            let twin = |a: &traffic::Target, b: &traffic::Target| {
                                track::metres(a.lat, a.lon, b.lat, b.lon) < 60.0
                                    && (a.sog - b.sog).abs() < 1.5
                            };
                            let lora_twin = if t.ais {
                                shown.iter().find(|o| !o.ais && twin(t, o))
                            } else {
                                if shown.iter().any(|o| o.ais && twin(t, o)) {
                                    return None;
                                }
                                None
                            };
                            let name = match (t.name.is_empty(), lora_twin) {
                                (true, Some(l)) => l.name.clone(),
                                _ => t.name.clone(),
                            };
                            let alarm = t.alarm || lora_twin.is_some_and(|l| l.alarm);
                            Some(json!({ "mmsi": t.id, "name": name, "lat": t.lat, "lon": t.lon,
                                    "cog": t.cog.to_radians(), "sog": t.sog * KN, "alarm": alarm,
                                    "sim": t.simulated, "cpaValid": t.cpa_valid,
                                    "cpa": t.cpa_nm, "tcpa": t.tcpa_s,
                                    "ageS": (now - t.last_seen).max(0.0).round(),
                                    "src": if t.ais { "ais" } else { "lora" },
                                    "lora": !t.ais || lora_twin.is_some(),
                                    // Allarme tacitato per questa barca LoRa fino al riavvio del core.
                                    "quiet": !t.ais && n.traffic.quiet.contains(&t.id),
                                    "cls": if t.ais { Some(t.class.to_string()) } else { None },
                                    "shipType": if t.ais && t.ship_type > 0 { Some(t.ship_type) } else { None },
                                    "kind": if t.ais { crate::ais::ship_kind(t.ship_type) } else { "" },
                                    "callsign": if t.callsign.is_empty() { None } else { Some(&t.callsign) },
                                    "heading": t.heading.map(f64::to_radians) }))
                        })
                        .collect();
                    let alarm = n.traffic.alarm_active.then(|| n.traffic.alarm_name.clone());
                    (t, alarm)
                };
                if !targets.is_empty() || alarm.is_some() {
                    bus.publish(
                        &src,
                        [
                            ("ais.targets", json!(targets)),
                            ("lora.alarm", json!(alarm)),
                        ],
                    );
                }
            }
        }
    });
}

fn utc_hms(secs: u64) -> String {
    let s = secs % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
