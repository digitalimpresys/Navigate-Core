//! Altri nodi sentiti via LoRa e allarme di collisione (CPA/TCPA), come il nodo Heltec
//! (Navplotter-Linux `traffic.py`, docs/PROTOCOL.md §5).

use super::protocol::{FLAG_SIMULATED, MESH_TTL, Position};
use std::collections::BTreeMap;

const KN: f64 = 0.514444;
pub const MOVING_MIN_KNOTS: f64 = 0.5;
const STALE_S: f64 = 60.0;
const EXPIRE_S: f64 = 180.0;
const MAX_TARGETS: usize = 30;
const QUIET_MAX: usize = 16;
const ALARM_PROFILE_CUSTOM: u8 = 4;
/// (distanza di passaggio NM, preavviso min)
const ALARM_PROFILES: [(f64, f64); 4] = [(0.05, 2.0), (0.1, 5.0), (0.5, 10.0), (1.0, 20.0)];

fn stale_s(sleep_min: u32) -> f64 {
    if sleep_min > 0 {
        sleep_min as f64 * 90.0 + 30.0
    } else {
        STALE_S
    }
}

fn expire_s(sleep_min: u32) -> f64 {
    if sleep_min > 0 {
        sleep_min as f64 * 180.0 + 60.0
    } else {
        EXPIRE_S
    }
}

#[derive(Clone, Debug, Default)]
pub struct Target {
    pub id: u32,
    pub name: String,
    pub node_type: u8,
    pub simulated: bool,
    pub lat: f64,
    pub lon: f64,
    pub cog: f64,
    pub sog: f64,
    pub last_seen: f64,
    pub stale_after: f64,
    pub expire_after: f64,
    pub rssi: f64,
    pub relayed: bool,
    pub cpa_valid: bool,
    pub alarm: bool,
    pub cpa_nm: f64,
    pub tcpa_s: f64,
    pub dist_nm: f64,
    pub brg: f64,
    /// Arriva dal ricevitore AIS (id = MMSI), non da LoRa.
    pub ais: bool,
    /// AIS: 'A' o 'B'
    pub class: char,
    pub ship_type: u8,
    pub callsign: String,
    pub heading: Option<f64>,
}

impl Target {
    pub fn stale(&self, now: f64) -> bool {
        now - self.last_seen > self.stale_after
    }
}

/// La nostra posizione e il nostro moto.
#[derive(Clone, Debug)]
pub struct Own {
    pub lat: f64,
    pub lon: f64,
    /// nodi
    pub sog: f64,
    /// gradi; da fermi resta l'ultima rotta buona
    pub course: f64,
    pub course_known: bool,
    pub fix_time: f64,
    pub sats: i64,
    pub hdop: f64,
    pub utc: String,
    /// La posizione viene dal simulatore: va in aria con il flag "simulata".
    pub simulated: bool,
}

impl Default for Own {
    fn default() -> Self {
        Self {
            lat: 0.0,
            lon: 0.0,
            sog: 0.0,
            course: 0.0,
            course_known: false,
            fix_time: -1e9,
            sats: 0,
            hdop: 99.9,
            utc: "00:00:00".into(),
            simulated: false,
        }
    }
}

impl Own {
    pub fn fix(&self, now: f64) -> bool {
        now - self.fix_time < 5.0
    }

    pub fn moving(&self) -> bool {
        self.sog >= MOVING_MIN_KNOTS
    }

    pub fn update(&mut self, lat: f64, lon: f64, sog: f64, cog: Option<f64>, now: f64) {
        self.lat = lat;
        self.lon = lon;
        self.sog = sog;
        // Da fermi la rotta GPS è rumore: si tiene l'ultima buona.
        if let Some(c) = cog
            && self.moving()
        {
            self.course = c.rem_euclid(360.0);
            self.course_known = true;
        }
        self.fix_time = now;
    }
}

#[derive(Clone, Debug)]
pub struct AlarmSettings {
    /// 3, 6, 12; 0 = nessun limite
    pub range_nm: f64,
    pub profile: u8,
    pub cpa_nm: f64,
    pub tcpa_min: f64,
}

impl AlarmSettings {
    fn limits(&self) -> (f64, f64) {
        let (cpa, tcpa) = if self.profile < ALARM_PROFILE_CUSTOM {
            ALARM_PROFILES[self.profile as usize]
        } else {
            (self.cpa_nm, self.tcpa_min)
        };
        (cpa, tcpa * 60.0)
    }
}

/// AIS: le navi ferme trasmettono ogni 3 minuti.
const AIS_STALE_S: f64 = 200.0;
const AIS_EXPIRE_S: f64 = 600.0;
const AIS_MAX: usize = 300;

#[derive(Default)]
pub struct Traffic {
    pub targets: BTreeMap<u32, Target>,
    /// Dal Setup → Traffico: barche LoRa o AIS da non mostrare né controllare.
    pub hide_lora: bool,
    pub hide_ais: bool,
    pub quiet: Vec<u32>,
    pub alarm_name: String,
    pub alarm_active: bool,
    pub rx_count: u64,
}

impl Traffic {
    /// Una posizione nuova (non una copia già vista).
    pub fn heard(&mut self, pos: &Position, rssi: f64, now: f64) -> Option<&Target> {
        self.rx_count += 1;
        if self.targets.get(&pos.id).is_some_and(|t| t.ais) {
            return None; // stesso numero di un MMSI: vince l'AIS
        }
        if !self.targets.contains_key(&pos.id)
            && self.targets.values().filter(|t| !t.ais).count() >= MAX_TARGETS
        {
            return None;
        }
        let t = self.targets.entry(pos.id).or_insert_with(|| Target {
            id: pos.id,
            ..Default::default()
        });
        t.name = pos.name.clone();
        t.node_type = pos.node_type();
        t.simulated = pos.flags & FLAG_SIMULATED != 0;
        t.lat = pos.lat;
        t.lon = pos.lon;
        t.cog = pos.cog;
        t.sog = pos.sog;
        t.last_seen = now;
        t.stale_after = stale_s(pos.sleep_minutes());
        t.expire_after = expire_s(pos.sleep_minutes());
        t.rssi = rssi;
        t.relayed = pos.ttl < MESH_TTL;
        Some(t)
    }

    /// Una posizione dal ricevitore AIS.
    pub fn heard_ais(&mut self, r: &crate::ais::Report, st: Option<&crate::ais::Static>, now: f64) {
        if self.targets.get(&r.mmsi).is_some_and(|t| !t.ais) {
            return; // un nodo LoRa con lo stesso numero: caso rarissimo, resta il LoRa
        }
        if !self.targets.contains_key(&r.mmsi)
            && self.targets.values().filter(|t| t.ais).count() >= AIS_MAX
        {
            return;
        }
        let t = self.targets.entry(r.mmsi).or_insert_with(|| Target {
            id: r.mmsi,
            ais: true,
            ..Default::default()
        });
        if let Some(st) = st {
            if !st.name.is_empty() {
                t.name = st.name.clone();
            }
            t.ship_type = st.ship_type;
            t.callsign = st.callsign.clone();
        }
        t.class = r.class;
        t.lat = r.lat;
        t.lon = r.lon;
        // senza rotta valida si usa la prua; senza velocità la si considera ferma
        t.cog = r.cog.or(r.heading).unwrap_or(0.0);
        t.sog = r.sog.unwrap_or(0.0);
        t.heading = r.heading;
        t.last_seen = now;
        t.stale_after = AIS_STALE_S;
        t.expire_after = AIS_EXPIRE_S;
    }

    pub fn hidden(&self, t: &Target) -> bool {
        if t.ais { self.hide_ais } else { self.hide_lora }
    }

    pub fn set_quiet(&mut self, id: u32, on: bool) {
        if id == 0 {
            return;
        }
        if on && !self.quiet.contains(&id) {
            if self.quiet.len() >= QUIET_MAX {
                self.quiet.remove(0);
            }
            self.quiet.push(id);
        } else if !on {
            self.quiet.retain(|q| *q != id);
        }
    }

    /// Una volta al secondo: toglie i bersagli persi e ricalcola gli avvicinamenti.
    pub fn update(&mut self, own: &Own, alarm: &AlarmSettings, now: f64) {
        self.targets
            .retain(|_, t| now - t.last_seen <= t.expire_after);
        let quiet = self.quiet.clone();
        let mut worst: Option<(f64, String)> = None;
        let (hide_lora, hide_ais) = (self.hide_lora, self.hide_ais);
        for t in self.targets.values_mut() {
            update_target(t, own, alarm, &quiet, now);
            if (t.ais && hide_ais) || (!t.ais && hide_lora) {
                t.alarm = false;
            }
            if t.alarm && worst.as_ref().is_none_or(|w| t.tcpa_s < w.0) {
                worst = Some((
                    t.tcpa_s,
                    if t.name.is_empty() {
                        format!("MMSI {}", t.id)
                    } else {
                        t.name.clone()
                    },
                ));
            }
        }
        self.alarm_active = worst.is_some();
        self.alarm_name = worst.map(|w| w.1).unwrap_or_default();
    }
}

fn update_target(t: &mut Target, own: &Own, alarm: &AlarmSettings, quiet: &[u32], now: f64) {
    t.cpa_valid = false;
    t.alarm = false;
    if !own.fix(now) {
        return;
    }
    let stale = t.stale(now);
    let age = now - t.last_seen;
    let (tgt_sog, tgt_cog) = (t.sog * KN, t.cog.to_radians());
    // Posizione relativa su un piano locale in metri; un bersaglio fresco viene portato avanti della sua età.
    let fwd = if stale { 0.0 } else { tgt_sog * age };
    let rx = (t.lon - own.lon) * 111_320.0 * own.lat.to_radians().cos() + fwd * tgt_cog.sin();
    let ry = (t.lat - own.lat) * 110_540.0 + fwd * tgt_cog.cos();
    t.dist_nm = rx.hypot(ry) / 1852.0;
    t.brg = rx.atan2(ry).to_degrees().rem_euclid(360.0);
    if stale {
        return;
    }
    let own_sog = if own.moving() { own.sog * KN } else { 0.0 };
    let own_cog = own.course.to_radians();
    let vx = tgt_sog * tgt_cog.sin() - own_sog * own_cog.sin();
    let vy = tgt_sog * tgt_cog.cos() - own_sog * own_cog.cos();
    let v2 = vx * vx + vy * vy;
    if v2 < 0.06 {
        return; // velocità relativa sotto mezzo nodo: nessun avvicinamento
    }
    let tcpa = -(rx * vx + ry * vy) / v2;
    if tcpa < 0.0 {
        return; // ci si allontana
    }
    t.cpa_valid = true;
    t.tcpa_s = tcpa;
    t.cpa_nm = (rx + vx * tcpa).hypot(ry + vy * tcpa) / 1852.0;
    let (cpa_lim, tcpa_lim) = alarm.limits();
    t.alarm = (alarm.range_nm == 0.0 || t.dist_nm <= alarm.range_nm)
        && t.cpa_nm <= cpa_lim
        && t.tcpa_s <= tcpa_lim
        && !quiet.contains(&t.id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_on_alarm() {
        // Noi fermi; un bersaglio 0,3 NM a nord che viene verso sud a 6 nodi: CPA ~0, TCPA ~ 3 min.
        let mut own = Own::default();
        own.update(45.0, 12.0, 0.0, None, 100.0);
        let pos = Position {
            ttl: 2,
            id: 7,
            seq: 1,
            flags: 0,
            lat: 45.0 + 0.3 * 1852.0 / 110_540.0,
            lon: 12.0,
            cog: 180.0,
            sog: 6.0,
            name: "X".into(),
        };
        let mut tr = Traffic::default();
        tr.heard(&pos, -90.0, 100.0);
        let alarm = AlarmSettings {
            range_nm: 3.0,
            profile: 1,
            cpa_nm: 0.1,
            tcpa_min: 5.0,
        };
        tr.update(&own, &alarm, 100.0);
        let t = &tr.targets[&7];
        assert!(t.cpa_valid && t.alarm, "{t:?}");
        assert!(t.cpa_nm < 0.01 && (t.tcpa_s - 180.0).abs() < 2.0, "{t:?}");
        assert_eq!(tr.alarm_name, "X");
        tr.set_quiet(7, true);
        tr.update(&own, &alarm, 100.0);
        assert!(!tr.alarm_active);
        // perso dopo 180 s
        tr.update(&own, &alarm, 281.0);
        assert!(tr.targets.is_empty());
    }
}
