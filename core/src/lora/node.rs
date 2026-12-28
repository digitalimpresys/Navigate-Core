//! Il nodo: traffico radio, mesh, chat e allarme, con le stesse regole del nodo Heltec
//! (porting di Navplotter-Linux `node.py`). Tempi in secondi monotoni (`now`).

use super::chat::{Chat, EVENT_NEW};
use super::mesh::{RelayQueue, SeenTable};
use super::protocol::{self as P, Position};
use super::rng::Rng;
use super::track::Track;
use super::traffic::{AlarmSettings, Own, Traffic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tracing::{info, warn};

const TX_MOVING_S: f64 = 10.0;
const TX_STOPPED_S: f64 = 30.0;
const TX_TIMEOUT_S: f64 = 3.0;

/// Impostazioni del nodo che la web app cambia (salvate in `<data_dir>/node.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NodeSettings {
    /// vuoto: NAV-<ultime 4 cifre dell'id>
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: u8,
    /// trasmettere la nostra posizione
    pub share: bool,
    pub alarm_range: u8,
    pub alarm_profile: u8,
    pub alarm_cpa: f64,
    pub alarm_tcpa: u8,
    pub lang: String,
    /// 0 online, 1 carte nella cartella tiles, 2 nessuna
    pub tiles: u8,
    pub sound: bool,
    /// id del nodo in esadecimale; vuoto: quello del modem
    pub id: String,
}

impl Default for NodeSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            node_type: 0,
            share: true,
            alarm_range: 3,
            alarm_profile: 1,
            alarm_cpa: 0.1,
            alarm_tcpa: 5,
            lang: "it".into(),
            tiles: 0,
            sound: true,
            id: String::new(),
        }
    }
}

/// Il collegamento con il modem: pronto dopo READY, coda dei pacchetti da trasmettere.
pub struct ModemLink {
    pub ready: AtomicBool,
    /// Quando è partito l'ultimo TX ancora senza risposta (ms, 0 = nessuno): se la Heltec
    /// non risponde entro pochi secondi non sta più accettando comandi e la porta va riaperta.
    pub tx_waiting_ms: AtomicU64,
    pub info: Mutex<String>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

impl ModemLink {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                ready: AtomicBool::new(false),
                tx_waiting_ms: AtomicU64::new(0),
                info: Mutex::new(String::new()),
                tx,
            }),
            rx,
        )
    }
}

pub struct Node {
    pub settings: NodeSettings,
    data_dir: Option<PathBuf>,
    pub own: Own,
    pub traffic: Traffic,
    seen: SeenTable,
    pos_relays: RelayQueue,
    pub chat: Chat,
    rng: Rng,
    pub modem: Option<Arc<ModemLink>>,
    pub my_id: Option<u32>,
    seq: u8,
    transmitting: bool,
    tx_is_relay: bool,
    tx_start: f64,
    tx_count: u64,
    relay_count: u64,
    tx_errors: u64,
    started: f64,
    next_tx: f64,
    last_second: f64,
    pub track: Track,
    /// Bussola (prua magnetica, rollio, beccheggio in gradi, taratura 0-3) se fresca.
    pub att: Option<(f64, f64, f64, Option<i64>)>,
}

impl Node {
    pub fn new(data_dir: Option<PathBuf>, now: f64) -> Self {
        let settings: NodeSettings = data_dir
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join("node.json")).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut rng = Rng::new();
        let my_id = u32::from_str_radix(&settings.id, 16).ok();
        let track = Track::open(data_dir.as_ref().map(|d| d.join("track.json")));
        Self {
            settings,
            data_dir,
            own: Own::default(),
            traffic: Traffic::default(),
            seen: SeenTable::default(),
            pos_relays: RelayQueue::new(4),
            chat: Chat::new(&mut rng),
            next_tx: now + rng.uniform(5.0, 8.0),
            rng,
            modem: None,
            my_id,
            seq: 0,
            transmitting: false,
            tx_is_relay: false,
            tx_start: 0.0,
            tx_count: 0,
            relay_count: 0,
            tx_errors: 0,
            started: now,
            last_second: now,
            track,
            att: None,
        }
    }

    pub fn name(&self) -> String {
        if !self.settings.name.is_empty() {
            return self.settings.name.clone();
        }
        match self.my_id {
            Some(id) => format!("NAV-{:04X}", id & 0xFFFF),
            None => "NAV".into(),
        }
    }

    fn alarm(&self) -> AlarmSettings {
        let s = &self.settings;
        AlarmSettings {
            range_nm: s.alarm_range as f64,
            profile: s.alarm_profile,
            cpa_nm: s.alarm_cpa,
            tcpa_min: s.alarm_tcpa as f64,
        }
    }

    // ---- Dal modem ----

    pub fn on_modem_ready(&mut self, modem_id: Option<u32>) {
        if self.my_id.is_none()
            && let Some(id) = modem_id
        {
            self.my_id = Some(id);
            info!("nodo LoRa {:08X} (dal modem), nome {}", id, self.name());
        }
    }

    pub fn on_tx_done(&mut self, ok: bool) {
        if !self.transmitting {
            return;
        }
        self.transmitting = false;
        if !ok {
            self.tx_errors += 1;
        } else if self.tx_is_relay {
            self.relay_count += 1;
        } else {
            self.tx_count += 1;
        }
    }

    pub fn on_packet(&mut self, data: &[u8], rssi: f64, now: f64) {
        if data.len() == P::POS_LEN && data[1] == b'P' {
            let Some(pos) = Position::unpack(data) else {
                return;
            };
            if Some(pos.id) == self.my_id {
                return;
            }
            // Mesh: copie già ricevute scartate (e se qualcun altro l'ha già ritrasmessa, noi no).
            if self.seen.already_seen(pos.id, pos.seq, now) {
                self.pos_relays.cancel(pos.id, pos.seq);
                return;
            }
            if pos.ttl > 0 {
                self.pos_relays.add(
                    pos.id,
                    pos.seq,
                    P::with_ttl(data, pos.ttl - 1),
                    now,
                    &mut self.rng,
                );
            }
            self.traffic.heard(&pos, rssi, now);
        } else if data.len() >= 2 && &data[..2] == b"NM" {
            let Some(me) = self.my_id else { return };
            if self
                .chat
                .receive(me, data, &mut self.seen, now, &mut self.rng)
                & EVENT_NEW
                != 0
                && let Some(m) = self.chat.messages.last()
            {
                info!(
                    "messaggio da {}{}: {}",
                    m.peer_name,
                    if m.to_all { " (a tutti)" } else { "" },
                    m.text
                );
            }
        }
    }

    // ---- Ciclo principale (ogni 100 ms) ----

    pub fn tick(&mut self, now: f64, utc: i64) {
        self.radio(now);
        if now - self.last_second >= 1.0 {
            self.last_second = now;
            let alarm = self.alarm();
            self.traffic.update(&self.own, &alarm, now);
            // Le posizioni inventate (simulatore, simulazione di rotta) non entrano nella traccia.
            if self.own.fix(now) && self.own.hdop < 5.0 && !self.own.simulated {
                self.track.add(self.own.lat, self.own.lon, utc);
            }
            if let Err(e) = self.track.save(false) {
                warn!("traccia non salvata: {e}");
            }
        }
    }

    fn transmit(&mut self, data: Vec<u8>, relay: bool, now: f64) -> bool {
        let Some(m) = &self.modem else { return false };
        if !m.ready.load(Ordering::Relaxed) || m.tx.send(data).is_err() {
            return false;
        }
        self.transmitting = true;
        self.tx_is_relay = relay;
        self.tx_start = now;
        true
    }

    fn radio(&mut self, now: f64) {
        if self.transmitting && now - self.tx_start > TX_TIMEOUT_S {
            self.transmitting = false;
            self.tx_errors += 1;
        }
        let Some(me) = self.my_id else { return };
        if self.transmitting {
            return;
        }
        // La nostra posizione parte solo se la condivisione è attiva; ricevere e ritrasmettere no.
        if now >= self.next_tx {
            if self.settings.share && self.own.fix(now) && self.send_position(me, now) {
                let base = if self.own.moving() {
                    TX_MOVING_S
                } else {
                    TX_STOPPED_S
                };
                self.next_tx = now + base + self.rng.uniform(0.0, 2.0);
                return;
            }
            self.next_tx = now + 2.0;
        }
        let name = self.name();
        if let Some(pkt) = self.chat.next_packet(me, &name, now, &mut self.rng)
            && self.transmit(pkt, true, now)
        {
            return;
        }
        if let Some(pkt) = self.pos_relays.next_due(now) {
            self.transmit(pkt, true, now);
        }
    }

    fn send_position(&mut self, me: u32, now: f64) -> bool {
        // Una posizione del simulatore non va in aria: le altre barche vedrebbero una barca che non c'è.
        if self.own.simulated {
            return false;
        }
        let pos = Position {
            ttl: P::MESH_TTL,
            id: me,
            seq: self.seq,
            flags: Position::flags_for(self.settings.node_type, false),
            lat: self.own.lat,
            lon: self.own.lon,
            cog: self.own.course,
            sog: if self.own.moving() { self.own.sog } else { 0.0 },
            name: self.name(),
        };
        if !self.transmit(pos.pack(), false, now) {
            return false;
        }
        self.seq = self.seq.wrapping_add(1);
        true
    }

    // ---- Per la web app ----

    pub fn state_json(&self, now: f64) -> Value {
        let o = &self.own;
        let fix = o.fix(now);
        let r = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        let targets: Vec<Value> = self
            .traffic
            .targets
            .values()
            .map(|t| {
                json!({
                    "id": format!("{:08X}", t.id), "name": t.name, "type": t.node_type, "sim": t.simulated,
                    "lat": r(t.lat, 7), "lon": r(t.lon, 7), "sog": r(t.sog, 2), "cog": r(t.cog, 1),
                    "age": (now - t.last_seen) as i64, "rssi": t.rssi.round(), "relayed": t.relayed, "stale": t.stale(now),
                    "dist": r(t.dist_nm, 3), "brg": t.brg.round(), "cpaValid": t.cpa_valid,
                    "cpa": r(t.cpa_nm, 3), "tcpa": t.tcpa_s.round(), "alarm": t.alarm,
                })
            })
            .collect();
        let ready = self
            .modem
            .as_ref()
            .is_some_and(|m| m.ready.load(Ordering::Relaxed));
        json!({
            "own": {
                "fix": fix, "lat": if fix { r(o.lat, 7) } else { 0.0 }, "lon": if fix { r(o.lon, 7) } else { 0.0 },
                "sog": r(o.sog, 2), "cog": r(o.course, 1), "cogValid": o.course_known, "moving": o.moving(),
                "sats": o.sats, "hdop": o.hdop, "time": o.utc,
                // posizione inventata (simulatore o prova di rotta al tavolo)
                "sim": o.simulated,
            },
            "targets": targets,
            "alarm": self.traffic.alarm_active, "alarmName": self.traffic.alarm_name,
            // con una posizione inventata il controllo collisioni non vale
            "alarmSimulated": o.simulated,
            "lora": { "ok": ready, "tx": self.tx_count, "rx": self.traffic.rx_count, "relay": self.relay_count, "freq": 869.525 },
            // La web app mostra "GPS non trovato" finché è 0.
            "gpsBaud": if o.fix_time > -1e8 { 9600 } else { 0 },
            "sd": self.data_dir.as_ref().is_some_and(|d| d.join("tiles").is_dir()),
            "battery": 0, "uptime": (now - self.started) as i64,
            "sta": true, "staIp": "", "apIp": "",
            "msgStamp": self.chat.stamp(),
            "quiet": self.traffic.quiet.iter().map(|q| format!("{q:08X}")).collect::<Vec<_>>(),
            "track": self.track.state_json(),
            "dr": { "mode": "off", "age": null },
            "log": null,
            "att": self.att.map(|(h, roll, pitch, acc)| json!({ "hdg": r(h, 1), "roll": r(roll, 1), "pitch": r(pitch, 1), "acc": acc })),
        })
    }

    pub fn config_json(&self, host: &str) -> Value {
        let s = &self.settings;
        json!({
            "name": self.name(), "type": s.node_type, "share": s.share, "alarmRange": s.alarm_range, "lang": s.lang,
            "tiles": s.tiles, "sound": s.sound, "id": format!("{:08X}", self.my_id.unwrap_or(0)),
            "version": concat!("Navigate Core Major ", env!("CARGO_PKG_VERSION")),
            "wifiOff": 0, "sleep": 0, "msg": true, "alarmProfile": s.alarm_profile,
            "alarmCpa": (s.alarm_cpa * 100.0).round() / 100.0, "alarmTcpa": s.alarm_tcpa,
            "apOnly": true, "net": 0, "staSsid": "", "staPassSet": false, "ssid": "", "host": host,
        })
    }

    /// POST /api/config: stessi campi e limiti dei nodi; i valori fuori intervallo sono ignorati.
    pub fn apply_config(&mut self, form: &HashMap<String, String>) {
        let s = &mut self.settings;
        if let Some(n) = form.get("name").map(|n| n.trim()).filter(|n| !n.is_empty()) {
            s.name = P::clean_name(n.as_bytes());
        }
        let int = |k: &str, lo: i64, hi: i64| {
            form.get(k)
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|v| (lo..=hi).contains(v))
        };
        if let Some(v) = int("type", 0, 2) {
            s.node_type = v as u8;
        }
        if let Some(v) = int("alarmProfile", 0, 4) {
            s.alarm_profile = v as u8;
        }
        if let Some(v) = int("alarmTcpa", 1, 60) {
            s.alarm_tcpa = v as u8;
        }
        if let Some(v) = int("tiles", 0, 2) {
            s.tiles = v as u8;
        }
        if let Some(v) = form
            .get("alarmRange")
            .filter(|v| ["0", "3", "6", "12"].contains(&v.as_str()))
        {
            s.alarm_range = v.parse().unwrap_or(3);
        }
        if let Some(v) = form
            .get("alarmCpa")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| (0.02..=5.0).contains(v))
        {
            s.alarm_cpa = v;
        }
        if let Some(v) = form.get("share") {
            s.share = v == "1";
        }
        if let Some(v) = form.get("sound") {
            s.sound = v == "1";
        }
        if let Some(v) = form.get("lang") {
            s.lang = if v == "it" { "it".into() } else { "en".into() };
        }
        self.save_settings();
    }

    fn save_settings(&self) {
        let Some(dir) = &self.data_dir else { return };
        match serde_json::to_string_pretty(&self.settings) {
            // Il disco in un processo a parte: chi tiene il blocco del nodo non lo aspetta.
            Ok(b) => crate::bgwrite::write(dir.join("node.json"), b.into_bytes()),
            Err(e) => warn!("node.json: {e}"),
        }
    }

    pub fn send_message(&mut self, to: u32, to_name: &str, text: &str, now: f64) {
        let name = self
            .traffic
            .targets
            .get(&to)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| to_name.to_string());
        self.chat.send(to, &name, text, now);
    }

    pub fn messages_read(&mut self, peer: u32, all: bool, now: f64) {
        if self.my_id.is_some() {
            self.chat.mark_conversation_read(peer, all, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hears_relays_and_transmits() {
        let mut n = Node::new(None, 0.0);
        let (link, mut rx) = ModemLink::new();
        link.ready.store(true, Ordering::Relaxed);
        n.modem = Some(link);
        n.on_modem_ready(Some(0x1234_ABCD));
        assert_eq!(n.name(), "NAV-ABCD");
        n.own.update(45.0, 12.0, 5.0, Some(90.0), 10.0);

        // Una barca vicina: entra nei bersagli e viene ritrasmessa con ttl - 1.
        let other = Position {
            ttl: 2,
            id: 7,
            seq: 3,
            flags: 0,
            lat: 45.01,
            lon: 12.0,
            cog: 0.0,
            sog: 4.0,
            name: "Pippa".into(),
        };
        n.on_packet(&other.pack(), -80.0, 10.0);
        assert_eq!(n.traffic.rx_count, 1);

        // A 10 s parte prima la nostra posizione (next_tx 5-8 s), poi la ritrasmissione.
        n.tick(10.0, 0);
        let mine = Position::unpack(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(
            (mine.id, mine.ttl, mine.name.as_str()),
            (0x1234_ABCD, 2, "NAV-ABCD")
        );
        n.on_tx_done(true);
        n.tick(12.0, 0);
        let relay = Position::unpack(&rx.try_recv().unwrap()).unwrap();
        assert_eq!((relay.id, relay.ttl), (7, 1));
        n.on_tx_done(true);
        // Una copia già vista non conta come nuova.
        n.on_packet(&other.pack(), -80.0, 12.5);
        assert_eq!(n.traffic.rx_count, 1);

        let st = n.state_json(12.0);
        assert_eq!(st["targets"][0]["name"], "Pippa");
        assert_eq!(st["lora"]["tx"], 1);
        assert_eq!(st["lora"]["relay"], 1);
    }
}
