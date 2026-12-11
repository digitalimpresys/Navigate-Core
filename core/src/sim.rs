//! Simulatore della modalità dimostrazione: una barca a vela che naviga nel Golfo di Trieste
//! (Trieste, Miramare, Sistiana, Grado, Pirano, Isola, Capodistria) sulla carta vera, con
//! traffico intorno: motonavi, un catamarano veloce, mercantili, pescherecci e una barca a vela
//! via AIS, barche amiche Navigate via LoRa e, a ogni giro, un motoscafo in rotta di collisione
//! per mostrare l'allarme.
//! Genera frasi NMEA vere (anche `!AIVDM`) e le passa allo stesso parser dei sensori, così
//! prova tutta la catena. Ha la priorità più bassa: un sensore reale vince sempre.
//! Si muove solo con la modalità dimostrazione accesa (vedi `demo`); le barche amiche entrano
//! solo nella lista del core (ttl 0, segnate simulate): non vanno mai in aria.

use crate::bus::{Bus, FRESH_MS, Source};
use crate::lora::node::Node;
use crate::lora::protocol::{NODE_BOAT, Position};
use crate::nmea0183::sentence;
use crate::sources::Input;
use crate::waypoints::UserStore;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PRIORITY: u8 = 250;
pub const SOURCE_NAME: &str = "simulatore";

/// Origine delle coordinate locali in miglia (x = est, y = nord).
const ORIGIN: (f64, f64) = (45.65, 13.55);
/// Giro della barca: nome, latitudine, longitudine.
const ROUTE: [(&str, f64, f64); 9] = [
    ("Trieste", 45.645, 13.735),
    ("Miramare", 45.700, 13.690),
    ("Sistiana", 45.755, 13.610),
    ("Punta Sdobba", 45.705, 13.545),
    ("Grado", 45.655, 13.390),
    ("Pirano", 45.535, 13.545),
    ("Isola", 45.552, 13.650),
    ("Capodistria", 45.568, 13.700),
    ("Punta Sottile", 45.615, 13.690),
];
/// Nome della rotta della dimostrazione tra le rotte della carta (al massimo 20 lettere).
pub const DEMO_ROUTE: &str = "Giro demo Trieste";
/// Tappa in cui arriva il motoscafo in rotta di collisione (traversata da Grado a Pirano).
const COLLISION_LEG: usize = 5;
/// Costa semplificata (lat, lon) per il fondale: da Lignano a Trieste e giù fino a Salvore,
/// chiusa dalla parte di terra.
const COAST: [(f64, f64); 25] = [
    (45.670, 13.120),
    (45.672, 13.390),
    (45.690, 13.450),
    (45.725, 13.555),
    (45.780, 13.560),
    (45.773, 13.600),
    (45.765, 13.630),
    (45.730, 13.685),
    (45.702, 13.712),
    (45.675, 13.738),
    (45.648, 13.758),
    (45.612, 13.718),
    (45.580, 13.735),
    (45.550, 13.722),
    (45.545, 13.690),
    (45.540, 13.660),
    (45.530, 13.605),
    (45.528, 13.565),
    (45.510, 13.570),
    (45.493, 13.493),
    (45.400, 13.500),
    (45.400, 13.950),
    (45.950, 13.950),
    (45.950, 13.100),
    (45.670, 13.100),
];
/// Secche: lat, lon, raggio in miglia (Mula di Muggia davanti a Grado).
const SHOALS: [(f64, f64, f64); 1] = [(45.662, 13.430, 0.9)];
const VARIATION_DEG: f64 = 4.2; // declinazione magnetica est
const TICK: Duration = Duration::from_millis(250);
const RAD: f64 = PI / 180.0;

pub fn spawn(bus: Arc<Bus>, node: Arc<Mutex<Node>>, store: Arc<UserStore>) -> Arc<Input> {
    let input = Input::new(
        bus.clone(),
        Source::new(SOURCE_NAME, PRIORITY),
        "simulatore NMEA".into(),
    );
    let task = input.clone();
    tokio::spawn(async move {
        let mut boat = Boat::new();
        let mut traffic = Traffic::new();
        let mut tick = tokio::time::interval(TICK);
        let mut n: u64 = 0;
        let mut was_on = false;
        let mut last_leg: Option<usize> = None;
        let mut first = true;
        loop {
            tick.tick().await;
            // All'avvio senza dimostrazione (anche dopo un blackout durante la demo): la rotta del
            // giro non deve restare tra le rotte.
            if std::mem::take(&mut first)
                && !crate::demo::active()
                && let Err(e) = store.update(|ud| end_demo_route(ud).then_some(()))
            {
                tracing::warn!("dimostrazione: rotta del giro non tolta: {e}");
            }
            // Solo con la modalità dimostrazione accesa; allo spegnimento i valori spariscono.
            let on = crate::demo::active();
            if on != was_on {
                task.set_connected(on, None);
                // Barche vere e barche della dimostrazione non si mescolano: si riparte da zero.
                node.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .traffic
                    .targets
                    .clear();
                if on {
                    // Ogni dimostrazione riparte dal primo punto del giro, che diventa la rotta
                    // attiva della carta (si può spostare come le altre).
                    boat = Boat::new();
                    traffic = Traffic::new();
                    match store.update(start_demo_route) {
                        Ok(Some((_, Some((lat, lon))))) => boat.place(lat, lon),
                        Ok(_) => {}
                        Err(e) => tracing::warn!("dimostrazione: rotta non preparata: {e}"),
                    }
                } else {
                    bus.release(SOURCE_NAME);
                    // Torna la rotta (o la destinazione) che c'era prima della dimostrazione.
                    if let Err(e) = store.update(|ud| end_demo_route(ud).then_some(())) {
                        tracing::warn!("dimostrazione: rotta di prima non rimessa: {e}");
                    }
                }
                was_on = on;
            }
            if !on {
                continue;
            }
            let dt = TICK.as_secs_f64() * crate::demo::time_scale();
            let target = nav_target(&bus);
            let to = target.map(|t| t.name);
            boat.step(dt, target, gyro_heading(&bus));
            // Il motoscafo arriva quando si parte verso Pirano (dal giro o dalla rotta della carta).
            let leg_now = to.or((!boat.following).then_some(boat.wp));
            if leg_now != last_leg && leg_now == Some(COLLISION_LEG) {
                traffic.intercept(&boat);
            }
            last_leg = leg_now;
            traffic.step(dt);
            let gps_off = crate::demo::gps_off();
            for s in boat.sentences(n.is_multiple_of(4)) {
                // "Simula perdita GPS": niente posizione, rotta e velocità sul fondo
                if gps_off && is_gps_sentence(&s) {
                    continue;
                }
                task.line(s.as_bytes());
            }
            // Traffico: AIS ogni 2 s (tempo vero), barche amiche ogni 5 s.
            if n.is_multiple_of(8) {
                for s in traffic.ais_sentences() {
                    task.line(s.as_bytes());
                }
            }
            if n.is_multiple_of(20) {
                let packets = traffic.lora_packets();
                let now = crate::lora::mono();
                let mut nd = node.lock().unwrap_or_else(|e| e.into_inner());
                for p in packets {
                    nd.on_packet(&p, -85.0, now);
                }
            }
            n += 1;
        }
    });
    input
}

struct Boat {
    t: f64,
    x: f64,
    y: f64,
    hdg: f64,
    /// Prua con il rumore delle onde, quella che vedrebbe la bussola.
    hdg_noisy: f64,
    stw: f64,
    wp: usize,
    sog: f64,
    cog: f64,
    awa: f64,
    aws: f64,
    depth: f64,
    roll: f64,
    xte: f64,
    dtw: f64,
    btw: f64,
    /// Segue la destinazione o la rotta avviata dalla carta (non il giro del golfo).
    following: bool,
}

/// Punto da raggiungere secondo la navigazione del core, in miglia dall'origine.
#[derive(Clone, Copy)]
struct Target {
    x: f64,
    y: f64,
    /// ultimo punto (o destinazione diretta): lì ci si ferma
    last: bool,
    /// tappa del giro con lo stesso nome (`usize::MAX` se il punto non è del giro)
    name: usize,
}

/// Raggio in cui la barca si ferma sull'ultimo punto (~50 m).
const ARRIVED_NM: f64 = 0.027;

/// La destinazione scelta sulla carta (o il prossimo punto della rotta avviata), dalla
/// navigazione del core; `None` se non c'è e la barca fa il giro del golfo.
fn nav_target(bus: &Bus) -> Option<Target> {
    let fresh = |p: &str| {
        bus.get(p).filter(|e| {
            &*e.src != SOURCE_NAME && crate::bus::now_ms().saturating_sub(e.ts) <= FRESH_MS
        })
    };
    let wp = fresh("route.nextWp")?;
    let (x, y) = from_lat_lon(wp.value["lat"].as_f64()?, wp.value["lon"].as_f64()?);
    let n = fresh("route.active").and_then(|r| r.value["waypoints"].as_array().map(|a| a.len()));
    let last = match (wp.value["index"].as_u64(), n) {
        (Some(i), Some(n)) => i as usize + 1 >= n,
        _ => true,
    };
    let name = wp.value["name"]
        .as_str()
        .and_then(|n| ROUTE.iter().position(|r| r.0 == n))
        .unwrap_or(usize::MAX);
    Some(Target { x, y, last, name })
}

/// "Guida col giroscopio": la prua vera (gradi) dal giroscopio, se fresca.
fn gyro_heading(bus: &Bus) -> Option<f64> {
    if !crate::demo::gyro_steer() {
        return None;
    }
    let e = bus.get("nav.headingMagnetic").filter(|e| {
        &*e.src != SOURCE_NAME && crate::bus::now_ms().saturating_sub(e.ts) <= FRESH_MS
    })?;
    Some(e.value.as_f64()?.to_degrees() + VARIATION_DEG)
}

/// Accesa la dimostrazione: il giro del golfo diventa la rotta attiva della carta. Se c'è già
/// (magari spostata a mano) si usa quella; la rotta o destinazione di prima si mette da parte in
/// `demoPrev`. Restituisce il primo punto, dove parte la barca.
fn start_demo_route(ud: &mut Value) -> Option<Option<(f64, f64)>> {
    for k in ["wps", "routes"] {
        if !ud[k].is_array() {
            ud[k] = json!([]);
        }
    }
    let mut existing = ud["routes"]
        .as_array()?
        .iter()
        .find(|r| r["name"] == DEMO_ROUTE)
        .map(|r| r["id"].clone());
    // messa da parte allo spegnimento della volta prima (con le modifiche fatte allora)
    if existing.is_none() {
        existing = restore_demo_route(ud);
    }
    let rid = match existing {
        Some(id) => id,
        None => {
            let first = next_id(ud, "wps", "nextId");
            let mut ids = Vec::new();
            for (i, (name, lat, lon)) in ROUTE.iter().enumerate() {
                let id = first + i as u64;
                ud["wps"]
                    .as_array_mut()?
                    .push(json!({ "id": id, "name": name, "lat": lat, "lon": lon }));
                ids.push(json!(id));
            }
            // si chiude il giro tornando a Trieste
            ids.push(json!(first));
            ud["nextId"] = json!(first + ROUTE.len() as u64);
            let rid = next_id(ud, "routes", "nextRouteId");
            ud["routes"]
                .as_array_mut()?
                .push(json!({ "id": rid, "name": DEMO_ROUTE, "wps": ids }));
            ud["nextRouteId"] = json!(rid + 1);
            json!(rid)
        }
    };
    let route = ud["routes"]
        .as_array()?
        .iter()
        .find(|r| r["id"] == rid)?
        .clone();
    let wps = route["wps"].as_array()?.clone();
    if ud["route"] != rid && ud.get("demoPrev").is_none_or(Value::is_null) {
        ud["demoPrev"] = json!({ "dest": ud["dest"], "route": ud["route"], "leg": ud["leg"] });
    }
    let start = wps.first().and_then(|id| {
        let w = ud["wps"].as_array()?.iter().find(|w| &w["id"] == id)?;
        Some((w["lat"].as_f64()?, w["lon"].as_f64()?))
    });
    let leg = usize::from(wps.len() > 1);
    ud["route"] = rid;
    ud["dest"] = wps.get(leg).cloned().unwrap_or(Value::Null);
    ud["leg"] = if ud["dest"].is_null() {
        Value::Null
    } else {
        json!(leg)
    };
    Some(start)
}

/// Primo numero libero per un waypoint o una rotta nuova.
fn next_id(ud: &Value, list: &str, counter: &str) -> u64 {
    ud[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["id"].as_u64())
        .map(|i| i + 1)
        .chain(ud[counter].as_u64())
        .max()
        .unwrap_or(1)
}

/// Spenta la dimostrazione: torna la rotta o destinazione di prima (la rotta del giro resta tra
/// le rotte, per la prossima volta). Falso se non c'era niente da rimettere.
fn end_demo_route(ud: &mut Value) -> bool {
    let mut changed = false;
    if let Some(prev) = ud.get("demoPrev").filter(|p| p.is_object()).cloned() {
        for k in ["dest", "route", "leg"] {
            ud[k] = prev[k].clone();
        }
        if let Some(o) = ud.as_object_mut() {
            o.remove("demoPrev");
        }
        changed = true;
    }
    // Fuori dalla dimostrazione la rotta del giro non si vede: si mette da parte (`demoRoute`)
    // con i suoi waypoint, e torna uguale alla prossima dimostrazione.
    let Some(pos) = ud["routes"]
        .as_array()
        .and_then(|rs| rs.iter().position(|r| r["name"] == DEMO_ROUTE))
    else {
        return changed;
    };
    let Some(route) = ud["routes"].as_array_mut().map(|rs| rs.remove(pos)) else {
        return changed;
    };
    if ud["route"] == route["id"] {
        for k in ["dest", "route", "leg"] {
            ud[k] = Value::Null;
        }
    }
    let mine: Vec<Value> = route["wps"].as_array().cloned().unwrap_or_default();
    // un waypoint usato anche da un'altra rotta o come destinazione resta dov'è
    let used = |id: &Value| {
        ud["dest"] == *id
            || ud["routes"].as_array().is_some_and(|rs| {
                rs.iter()
                    .any(|r| r["wps"].as_array().is_some_and(|w| w.contains(id)))
            })
    };
    let take: Vec<Value> = mine.iter().filter(|id| !used(id)).cloned().collect();
    let mut moved = vec![];
    if let Some(wps) = ud["wps"].as_array_mut() {
        wps.retain(|w| {
            if take.contains(&w["id"]) {
                moved.push(w.clone());
                false
            } else {
                true
            }
        });
    }
    ud["demoRoute"] = json!({ "route": route, "wps": moved });
    true
}

/// Rimette la rotta del giro messa da parte; i numeri dei waypoint presi nel frattempo da altri
/// si cambiano. Restituisce il numero della rotta.
fn restore_demo_route(ud: &mut Value) -> Option<Value> {
    let saved = ud.get("demoRoute").filter(|v| v.is_object()).cloned()?;
    if let Some(o) = ud.as_object_mut() {
        o.remove("demoRoute");
    }
    let mut route = saved["route"].clone();
    let mut map = std::collections::HashMap::new();
    for w in saved["wps"].as_array().into_iter().flatten() {
        let old = w["id"].clone();
        let taken = ud["wps"]
            .as_array()
            .is_some_and(|ws| ws.iter().any(|x| x["id"] == old));
        let id = if taken {
            json!(next_id(ud, "wps", "nextId"))
        } else {
            old.clone()
        };
        let mut w = w.clone();
        w["id"] = id.clone();
        if let Some(n) = id.as_u64() {
            ud["nextId"] = json!(next_id(ud, "wps", "nextId").max(n + 1));
        }
        ud["wps"].as_array_mut()?.push(w);
        map.insert(old.to_string(), id);
    }
    if let Some(ids) = route["wps"].as_array_mut() {
        for id in ids.iter_mut() {
            if let Some(n) = map.get(&id.to_string()) {
                *id = n.clone();
            }
        }
    }
    let rid = route["id"].clone();
    let rid = if ud["routes"]
        .as_array()
        .is_some_and(|rs| rs.iter().any(|r| r["id"] == rid))
        || !rid.is_u64()
    {
        json!(next_id(ud, "routes", "nextRouteId"))
    } else {
        rid
    };
    route["id"] = rid.clone();
    if let Some(n) = rid.as_u64() {
        ud["nextRouteId"] = json!(next_id(ud, "routes", "nextRouteId").max(n + 1));
    }
    ud["routes"].as_array_mut()?.push(route);
    Some(rid)
}

impl Boat {
    /// Mette la barca in un punto (il primo della rotta del giro).
    fn place(&mut self, lat: f64, lon: f64) {
        (self.x, self.y) = from_lat_lon(lat, lon);
    }

    fn new() -> Self {
        let (x, y) = wp_xy(0);
        Self {
            t: 0.0,
            x,
            y,
            hdg: 320.0,
            hdg_noisy: 320.0,
            stw: 5.5,
            wp: 1,
            sog: 0.0,
            cog: 0.0,
            awa: 0.0,
            aws: 0.0,
            depth: 20.0,
            roll: 0.0,
            xte: 0.0,
            dtw: 0.0,
            btw: 0.0,
            following: false,
        }
    }

    fn step(&mut self, dt: f64, target: Option<Target>, manual: Option<f64>) {
        self.t += dt;
        let t = self.t;
        // Libeccio che rinforza e cala piano piano.
        let tws =
            14.0 + 4.0 * (t / 2400.0).sin() + 1.5 * (t / 300.0).sin() + 0.8 * (t / 37.0).sin();
        let twd = 225.0 + 12.0 * (t / 3000.0).sin() + 3.0 * (t / 53.0).sin();

        // Pilota: con una destinazione o una rotta avviata dalla carta punta lì (la navigazione
        // del core dice il prossimo punto); altrimenti fa il giro del golfo.
        let (wx, wy) = match target {
            Some(Target { x, y, .. }) => (x, y),
            None => {
                let (wx, wy) = wp_xy(self.wp);
                if (wx - self.x).hypot(wy - self.y) < 0.08 {
                    self.wp = (self.wp + 1) % ROUTE.len();
                }
                wp_xy(self.wp)
            }
        };
        self.following = target.is_some();
        let (dx, dy) = (wx - self.x, wy - self.y);
        let dist = dx.hypot(dy);
        let btw = (dx.atan2(dy) / RAD).rem_euclid(360.0);
        // Arrivati all'ultimo punto ci si ferma lì.
        // Guidando col giroscopio la barca non si ferma da sola e non "aggancia" i punti.
        let target = if manual.is_some() { None } else { target };
        let stopped = target.is_some_and(|t| t.last && dist < ARRIVED_NM);
        let err = wrap(btw - self.hdg);
        if let Some(h) = manual {
            self.hdg = h.rem_euclid(360.0);
        } else if !stopped {
            // Vicino al punto si punta dritti, senza girarci attorno.
            let max = if target.is_some() && dist < 0.1 {
                180.0
            } else {
                6.0
            };
            self.hdg = (self.hdg + err.clamp(-max, max) * (dt / 6.0).min(1.0)).rem_euclid(360.0);
        }
        let hdg = if manual.is_some() {
            self.hdg
        } else {
            (self.hdg + 2.5 * (t / 9.0).sin() + 1.2 * (t / 3.1).sin()).rem_euclid(360.0)
        };

        let twa = wrap(twd - hdg);
        // Troppo all'orza si va a motore (5,5 nodi).
        let target_kn = if stopped {
            0.0
        } else {
            (tws * polar(twa)).clamp(5.5, 7.6)
        };
        self.stw += (target_kn - self.stw) * (dt / 20.0).min(1.0);

        // Corrente leggera verso nord-ovest (ferma, la barca resta sul punto).
        let drift = if stopped { 0.0 } else { 1.0 };
        let mut vx = self.stw * (hdg * RAD).sin() - 0.15 * drift;
        let mut vy = self.stw * (hdg * RAD).cos() + 0.1 * drift;
        if stopped {
            (vx, vy) = (0.0, 0.0);
            self.stw = 0.0;
        }
        // Un punto della rotta non si scavalca (a 30× un passo è lungo): ci si ferma sopra
        // finché la navigazione non passa al successivo.
        let step_nm = vx.hypot(vy) * dt / 3600.0;
        if target.is_some() && step_nm > dist && step_nm > 0.0 {
            (self.x, self.y) = (wx, wy);
        } else {
            self.x += vx * dt / 3600.0;
            self.y += vy * dt / 3600.0;
        }

        // Vento apparente (vettore "da dove viene", x dritta, y prua).
        let ax = tws * (twa * RAD).sin();
        let ay = tws * (twa * RAD).cos() + self.stw;
        self.aws = ax.hypot(ay);
        self.awa = ax.atan2(ay) / RAD;
        self.roll = (-self.awa.signum() * self.aws * 0.9).clamp(-25.0, 25.0);
        self.sog = vx.hypot(vy);
        self.cog = (vx.atan2(vy) / RAD).rem_euclid(360.0);

        // Profondità: bassa vicino alla costa e alle isole.
        // Il golfo è basso (al massimo ~25 m), con la secca della Mula di Muggia.
        let land = dist_to_land(self.x, self.y);
        let shoal = SHOALS
            .iter()
            .map(|&(la, lo, r)| {
                let (cx, cy) = from_lat_lon(la, lo);
                ((cx - self.x).hypot(cy - self.y) / r).min(1.0)
            })
            .fold(1.0, f64::min);
        self.depth = (2.5 + 21.0 * (1.0 - (-land / 2.2).exp())) * (0.25 + 0.75 * shoal)
            + 0.2 * (t / 2.3).sin();

        // Errore di rotta rispetto alla tratta corrente (>0 = a dritta).
        let (px, py) = wp_xy((self.wp + ROUTE.len() - 1) % ROUTE.len());
        let (lx, ly) = (wx - px, wy - py);
        let ll = lx.hypot(ly).max(1e-6);
        self.xte = if self.following {
            0.0
        } else {
            ((self.x - px) * ly - (self.y - py) * lx) / ll
        };
        self.dtw = dist;
        self.btw = btw;
        self.hdg_noisy = hdg;
    }

    fn sentences(&self, slow: bool) -> Vec<String> {
        let mag = (self.hdg_noisy - VARIATION_DEG).rem_euclid(360.0);
        let awa = self.awa.rem_euclid(360.0);
        let mut out = vec![
            sentence(&format!("HCHDG,{mag:.1},,,{VARIATION_DEG:.1},E")),
            sentence(&format!("WIMWV,{awa:.1},R,{:.1},N,A", self.aws)),
            sentence(&format!("IIXDR,A,{:.1},D,ROLL", self.roll)),
        ];
        if slow {
            let (lat, lon) = to_lat_lon(self.x, self.y);
            let (time, date) = utc_now();
            let (la, ns) = nmea_coord(lat, 2, 'N', 'S');
            let (lo, ew) = nmea_coord(lon, 3, 'E', 'W');
            let sats = 11 + ((self.t / 300.0).sin() * 2.0).round() as i64;
            let (_, wlat, wlon) = ROUTE[self.wp];
            let (wla, wns) = nmea_coord(wlat, 2, 'N', 'S');
            let (wlo, wew) = nmea_coord(wlon, 3, 'E', 'W');
            let (prev, ..) = ROUTE[(self.wp + ROUTE.len() - 1) % ROUTE.len()];
            // La rotta del giro del golfo, come la darebbe un plotter; seguendo una rotta della
            // carta la calcola la navigazione del core.
            if !self.following {
                out.push(sentence(&format!(
                    "ECRMB,A,{:.3},{},{prev},{},{wla},{wns},{wlo},{wew},{:.2},{:.1},{:.1},V",
                    self.xte.abs(),
                    if self.xte > 0.0 { "L" } else { "R" },
                    ROUTE[self.wp].0,
                    self.dtw,
                    self.btw,
                    self.sog
                )));
            }
            out.extend([
                sentence(&format!(
                    "GPRMC,{time},A,{la},{ns},{lo},{ew},{:.1},{:.1},{date},{VARIATION_DEG:.1},E,A",
                    self.sog, self.cog
                )),
                sentence(&format!(
                    "GPGGA,{time},{la},{ns},{lo},{ew},1,{sats:02},0.9,2.0,M,47.0,M,,"
                )),
                sentence("GPGSA,A,3,02,05,07,09,13,15,18,20,26,29,,,1.6,0.9,1.3"),
                sentence(&format!(
                    "IIVHW,,T,{mag:.1},M,{:.2},N,{:.2},K",
                    self.stw,
                    self.stw * 1.852
                )),
                sentence(&format!("SDDPT,{:.1},0.0", self.depth)),
                sentence(&format!(
                    "YXMTW,{:.1},C",
                    17.8 + 0.3 * (self.t / 800.0).sin()
                )),
                sentence(&format!(
                    "WIMDA,,I,{:.4},B,{:.1},C,,C,,,,C,,T,,M,,N,,M",
                    1.0158 + 0.0004 * (self.t / 1500.0).sin(),
                    19.4 + 0.6 * (self.t / 500.0).sin()
                )),
            ]);
        }
        out
    }
}

/// Frasi che arrivano dal GPS (posizione, rotta sul fondo, satelliti, rotta del plotter).
fn is_gps_sentence(s: &str) -> bool {
    s.get(3..6)
        .is_some_and(|t| matches!(t, "RMC" | "GGA" | "GSA" | "RMB"))
}

fn wrap(d: f64) -> f64 {
    (d + 540.0).rem_euclid(360.0) - 180.0
}

/// Polare semplificata: frazione della velocità del vento reale.
fn polar(twa: f64) -> f64 {
    const P: [(f64, f64); 8] = [
        (0.0, 0.0),
        (35.0, 0.36),
        (45.0, 0.5),
        (60.0, 0.58),
        (90.0, 0.62),
        (120.0, 0.6),
        (150.0, 0.5),
        (180.0, 0.42),
    ];
    let a = twa.abs();
    P.windows(2)
        .find(|w| a <= w[1].0)
        .map(|w| w[0].1 + (a - w[0].0) / (w[1].0 - w[0].0) * (w[1].1 - w[0].1))
        .unwrap_or(0.42)
}

fn wp_xy(i: usize) -> (f64, f64) {
    let (_, lat, lon) = ROUTE[i];
    from_lat_lon(lat, lon)
}

fn from_lat_lon(lat: f64, lon: f64) -> (f64, f64) {
    let cos0 = (ORIGIN.0 * RAD).cos();
    ((lon - ORIGIN.1) * 60.0 * cos0, (lat - ORIGIN.0) * 60.0)
}

/// Distanza dalla costa più vicina in miglia (0 a terra).
fn dist_to_land(x: f64, y: f64) -> f64 {
    let mut best = f64::MAX;
    for poly in [&COAST[..]] {
        let pts: Vec<(f64, f64)> = poly.iter().map(|&(la, lo)| from_lat_lon(la, lo)).collect();
        let mut inside = false;
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
                inside = !inside;
            }
            best = best.min(seg_dist((x, y), a, b));
        }
        if inside {
            return 0.0;
        }
    }
    best
}

fn seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

// ---------------------------------------------------------------- traffico

/// Una barca che segue un percorso (miglia locali) a velocità costante.
struct Mover {
    id: u32,
    name: &'static str,
    ship_type: u8,
    /// AIS (true) o barca amica Navigate via LoRa (false)
    ais: bool,
    path: Vec<(f64, f64)>,
    kn: f64,
    /// avanti e indietro (traghetto) invece che in giro
    shuttle: bool,
    /// sosta in porto alle estremità (s, solo shuttle)
    dwell: f64,
    /// tempo simulato dall'inizio (s)
    t: f64,
    /// sparisce dopo questo tempo (s), per il motoscafo dell'allarme
    until: Option<f64>,
    seq: u8,
}

impl Mover {
    fn new(
        id: u32,
        name: &'static str,
        ship_type: u8,
        ais: bool,
        path: &[(f64, f64)],
        kn: f64,
    ) -> Self {
        Self {
            id,
            name,
            ship_type,
            ais,
            path: path.iter().map(|&(la, lo)| from_lat_lon(la, lo)).collect(),
            kn,
            shuttle: false,
            dwell: 0.0,
            t: 0.0,
            until: None,
            seq: 0,
        }
    }

    fn shuttle(mut self, dwell: f64, start: f64) -> Self {
        self.shuttle = true;
        self.dwell = dwell;
        self.t = start;
        self
    }

    fn start(mut self, t: f64) -> Self {
        self.t = t;
        self
    }

    /// Posizione (x, y), rotta (gradi) e velocità (nodi) adesso.
    fn now(&self) -> (f64, f64, f64, f64) {
        let segs: Vec<f64> = self
            .path
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .collect();
        let open: f64 = segs.iter().sum();
        let closing = if self.shuttle {
            0.0
        } else {
            let (a, b) = (self.path[self.path.len() - 1], self.path[0]);
            (b.0 - a.0).hypot(b.1 - a.1)
        };
        let len = open + closing;
        if len <= 0.0 {
            return (self.path[0].0, self.path[0].1, 0.0, 0.0);
        }
        let travel = len / self.kn * 3600.0;
        let (mut d, mut back, mut still) = (0.0, false, false);
        if self.shuttle {
            let cycle = 2.0 * (travel + self.dwell);
            let p = self.t.rem_euclid(cycle);
            if p < travel {
                d = p / travel * len;
            } else if p < travel + self.dwell {
                d = len;
                still = true;
            } else if p < 2.0 * travel + self.dwell {
                d = len - (p - travel - self.dwell) / travel * len;
                back = true;
            } else {
                still = true;
            }
        } else {
            d = self.t.rem_euclid(travel) / travel * len;
        }
        let mut pts = self.path.clone();
        if !self.shuttle {
            pts.push(self.path[0]);
        }
        for w in pts.windows(2) {
            let l = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            if d <= l || std::ptr::eq(w, pts.windows(2).last().unwrap_or(w)) {
                let f = if l > 0.0 { (d / l).min(1.0) } else { 0.0 };
                let (x, y) = (
                    w[0].0 + f * (w[1].0 - w[0].0),
                    w[0].1 + f * (w[1].1 - w[0].1),
                );
                let mut cog = ((w[1].0 - w[0].0).atan2(w[1].1 - w[0].1) / RAD).rem_euclid(360.0);
                if back {
                    cog = (cog + 180.0).rem_euclid(360.0);
                }
                return (x, y, cog, if still { 0.0 } else { self.kn });
            }
            d -= l;
        }
        let (x, y) = pts[pts.len() - 1];
        (x, y, 0.0, 0.0)
    }
}

struct Traffic {
    movers: Vec<Mover>,
}

impl Traffic {
    fn new() -> Self {
        Self {
            movers: vec![
                // Motonave Trieste - Sistiana (sosta 10 minuti) e catamarano veloce per Pirano
                Mover::new(
                    247_100_001,
                    "MOTONAVE MIRAMARE",
                    60,
                    true,
                    &[(45.648, 13.745), (45.700, 13.700), (45.755, 13.625)],
                    13.0,
                )
                .shuttle(600.0, 0.0),
                Mover::new(
                    247_100_002,
                    "FRECCIA DEL GOLFO",
                    40,
                    true,
                    &[(45.645, 13.742), (45.600, 13.680), (45.532, 13.558)],
                    25.0,
                )
                .shuttle(1200.0, 900.0),
                // Mercantile e cisterna che entrano verso Trieste e la rada
                Mover::new(
                    636_000_021,
                    "ADRIATIC TRADER",
                    70,
                    true,
                    &[(45.450, 13.400), (45.560, 13.560), (45.625, 13.665)],
                    10.0,
                )
                .shuttle(3600.0, 0.0),
                Mover::new(
                    636_000_022,
                    "BALTIC SPIRIT",
                    80,
                    true,
                    &[(45.450, 13.380), (45.570, 13.540), (45.610, 13.665)],
                    9.0,
                )
                .shuttle(5400.0, 2400.0),
                // Pescherecci a strascico, lenti
                Mover::new(
                    247_200_011,
                    "SAN GIUSTO",
                    30,
                    true,
                    &[(45.630, 13.400), (45.620, 13.480), (45.600, 13.450)],
                    3.2,
                ),
                Mover::new(
                    247_200_012,
                    "NUOVA SPERANZA",
                    30,
                    true,
                    &[(45.560, 13.520), (45.580, 13.470), (45.550, 13.450)],
                    3.0,
                ),
                Mover::new(
                    247_200_013,
                    "GABBIANO",
                    30,
                    true,
                    &[(45.660, 13.550), (45.680, 13.600), (45.640, 13.620)],
                    2.8,
                )
                .start(1800.0),
                // Barca a vela
                Mover::new(
                    247_300_031,
                    "BORA",
                    36,
                    true,
                    &[(45.680, 13.650), (45.720, 13.620), (45.660, 13.600)],
                    5.5,
                ),
                // Barche amiche con Navigate (LoRa)
                Mover::new(
                    0x4E43_0001,
                    "MARIA ROSA",
                    0,
                    false,
                    &[(45.630, 13.520), (45.650, 13.480), (45.610, 13.470)],
                    2.5,
                ),
                Mover::new(
                    0x4E43_0002,
                    "SCIROCCO",
                    0,
                    false,
                    &[(45.710, 13.580), (45.690, 13.500), (45.675, 13.560)],
                    4.0,
                ),
            ],
        }
    }

    fn step(&mut self, dt: f64) {
        for m in &mut self.movers {
            m.t += dt;
        }
        self.movers.retain(|m| m.until.is_none_or(|u| m.t < u));
    }

    /// Un motoscafo a 1,5 miglia sulla dritta che punta dove sarà la barca fra 6 minuti.
    fn intercept(&mut self, b: &Boat) {
        self.movers.retain(|m| m.id != 247_900_099);
        let lead = 360.0;
        let fx = b.x + b.sog * lead / 3600.0 * (b.cog * RAD).sin();
        let fy = b.y + b.sog * lead / 3600.0 * (b.cog * RAD).cos();
        let side = (b.cog + 70.0) * RAD;
        let (sx, sy) = (fx + 1.5 * side.sin(), fy + 1.5 * side.cos());
        let kn = 1.5 / (lead / 3600.0);
        // il percorso prosegue oltre l'incontro, poi sparisce
        let (ex, ey) = (fx + (fx - sx) * 2.0, fy + (fy - sy) * 2.0);
        let mut m = Mover::new(247_900_099, "RAPIDO", 37, true, &[], kn);
        m.path = vec![(sx, sy), (ex, ey)];
        m.shuttle = true;
        m.dwell = 1e9;
        m.until = Some(lead * 2.5);
        self.movers.push(m);
    }

    fn ais_sentences(&self) -> Vec<String> {
        self.movers
            .iter()
            .filter(|m| m.ais)
            .map(|m| {
                let (x, y, cog, kn) = m.now();
                let (lat, lon) = to_lat_lon(x, y);
                ais_type19(m.id, m.name, m.ship_type, lat, lon, kn, cog)
            })
            .collect()
    }

    fn lora_packets(&mut self) -> Vec<Vec<u8>> {
        self.movers
            .iter_mut()
            .filter(|m| !m.ais)
            .map(|m| {
                let (x, y, cog, kn) = m.now();
                let (lat, lon) = to_lat_lon(x, y);
                m.seq = m.seq.wrapping_add(1);
                Position {
                    ttl: 0,
                    id: m.id,
                    seq: m.seq,
                    flags: Position::flags_for(NODE_BOAT, true),
                    lat,
                    lon,
                    cog,
                    sog: kn,
                    name: m.name.into(),
                }
                .pack()
            })
            .collect()
    }
}

/// AIS tipo 19 (classe B estesa): posizione, nome e tipo di nave in una frase sola.
fn ais_type19(
    mmsi: u32,
    name: &str,
    ship_type: u8,
    lat: f64,
    lon: f64,
    kn: f64,
    cog: f64,
) -> String {
    let mut bits: Vec<bool> = Vec::with_capacity(312);
    let mut put = |v: i64, n: usize| {
        for i in (0..n).rev() {
            bits.push((v >> i) & 1 == 1);
        }
    };
    put(19, 6);
    put(0, 2);
    put(i64::from(mmsi), 30);
    put(0, 8);
    put((kn * 10.0).round() as i64, 10);
    put(1, 1);
    put((lon * 600_000.0).round() as i64, 28);
    put((lat * 600_000.0).round() as i64, 27);
    put(((cog * 10.0).round() as i64).rem_euclid(3600), 12);
    put((cog.round() as i64).rem_euclid(360), 9);
    put(
        i64::from(
            (SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                % 60) as u8,
        ),
        6,
    );
    put(0, 4);
    let up: Vec<u8> = name.to_uppercase().bytes().collect();
    for i in 0..20 {
        let c = up.get(i).copied().unwrap_or(b'@');
        let v = match c {
            b'@'..=b'_' => c - 64,
            b' '..=b'?' => c,
            _ => 32,
        };
        put(i64::from(v), 6);
    }
    put(i64::from(ship_type), 8);
    put(0, 30);
    put(1, 4);
    put(0, 1);
    put(1, 1);
    put(0, 1);
    put(0, 4);
    let mut payload = String::new();
    for chunk in bits.chunks(6) {
        let mut v = 0u8;
        for (i, b) in chunk.iter().enumerate() {
            if *b {
                v |= 1 << (5 - i);
            }
        }
        payload.push((v + 48 + if v > 39 { 8 } else { 0 }) as char);
    }
    let body = format!("AIVDM,1,1,,B,{payload},0");
    let ck = body.bytes().fold(0u8, |a, b| a ^ b);
    format!("!{body}*{ck:02X}")
}

fn to_lat_lon(x: f64, y: f64) -> (f64, f64) {
    let cos0 = (ORIGIN.0 * RAD).cos();
    (ORIGIN.0 + y / 60.0, ORIGIN.1 + x / (60.0 * cos0))
}

/// Gradi decimali -> `ddmm.mmmm` (o `dddmm.mmmm`) e emisfero.
fn nmea_coord(v: f64, deg_digits: usize, pos: char, neg: char) -> (String, char) {
    let a = v.abs();
    let d = a.trunc();
    let m = (a - d) * 60.0;
    (
        format!("{:0w$}{:07.4}", d as u32, m, w = deg_digits),
        if v >= 0.0 { pos } else { neg },
    )
}

/// Ora `hhmmss.ss` e data `ddmmyy` UTC dall'orologio di sistema.
fn utc_now() -> (String, String) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0) as i64;
    let secs = ms.div_euclid(1000);
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Algoritmo "civil from days" (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let time = format!(
        "{:02}{:02}{:02}.{:02}",
        sod / 3600,
        sod / 60 % 60,
        sod % 60,
        ms.rem_euclid(1000) / 10
    );
    (time, format!("{day:02}{month:02}{:02}", year % 100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nmea0183::parse;

    #[test]
    fn gps_sentences_recognized() {
        let b = Boat::new();
        let gps: Vec<_> = b
            .sentences(true)
            .into_iter()
            .filter(|s| is_gps_sentence(s))
            .collect();
        assert!(gps.iter().any(|s| s.starts_with("$GPRMC")));
        assert!(gps.iter().any(|s| s.starts_with("$GPGGA")));
        assert!(!gps.iter().any(|s| s.contains("HDG") || s.contains("VHW")));
    }

    #[test]
    fn sentences_parse() {
        let mut b = Boat::new();
        b.step(1.0, None, None);
        for s in b.sentences(true) {
            let u = parse(&s).unwrap_or_else(|e| panic!("{s}: {e:?}"));
            assert!(!u.is_empty(), "{s}");
        }
    }

    #[test]
    fn follows_chart_destination_and_stops() {
        // Da Trieste a Muggia (destinazione diretta): la barca ci arriva e si ferma.
        let mut b = Boat::new();
        let (x, y) = from_lat_lon(45.606, 13.735);
        let to = Target {
            x,
            y,
            last: true,
            name: usize::MAX,
        };
        for _ in 0..(3 * 3600) {
            b.step(7.5, Some(to), None);
        }
        assert!((b.x - x).hypot(b.y - y) < ARRIVED_NM, "non arrivata");
        assert!(b.sog < 0.01, "non ferma: {}", b.sog);
        // Un punto intermedio non si scavalca: ci si ferma sopra.
        let mut b = Boat::new();
        let mid = Target {
            x,
            y,
            last: false,
            name: usize::MAX,
        };
        for _ in 0..(3 * 3600) {
            b.step(7.5, Some(mid), None);
        }
        assert!((b.x - x).hypot(b.y - y) < 0.06, "lontana dal punto");
        assert!(!b.sentences(true).iter().any(|s| s.contains("RMB")));
    }

    #[test]
    fn gyro_steers_the_boat() {
        // Giroscopio verso est: la barca va a est, anche con una destinazione a nord-ovest.
        let mut b = Boat::new();
        let (x0, y0) = (b.x, b.y);
        let (x, y) = from_lat_lon(45.700, 13.690);
        let to = Target {
            x,
            y,
            last: true,
            name: 1,
        };
        for _ in 0..120 {
            b.step(1.0, Some(to), Some(90.0));
        }
        assert!(
            b.x - x0 > 0.1 && (b.y - y0).abs() < 0.05,
            "{} {}",
            b.x - x0,
            b.y - y0
        );
        assert!(b.following, "con la rotta della carta niente RMB del giro");
    }

    #[test]
    fn demo_route_becomes_active_and_goes_back() {
        let mut ud = json!({ "wps": [{ "id": 4, "name": "Casa", "lat": 45.6, "lon": 13.7 }],
            "routes": [], "dest": 4, "route": null, "leg": null, "nextId": 5, "nextRouteId": 1 });
        let start = start_demo_route(&mut ud).unwrap().unwrap();
        assert_eq!(start, (ROUTE[0].1, ROUTE[0].2));
        let r = &ud["routes"][0];
        assert_eq!(r["name"], DEMO_ROUTE);
        assert_eq!(r["wps"].as_array().unwrap().len(), ROUTE.len() + 1);
        assert_eq!(ud["route"], r["id"]);
        assert_eq!(ud["dest"], json!(6)); // Miramare
        assert_eq!(ud["leg"], json!(1));
        // la seconda volta si usa la stessa rotta, senza doppioni
        let mut again = ud.clone();
        start_demo_route(&mut again).unwrap();
        assert_eq!(again["routes"].as_array().unwrap().len(), 1);
        assert_eq!(again["demoPrev"]["dest"], json!(4));
        // spostato un waypoint durante la demo
        ud["wps"][2]["lat"] = json!(45.71);
        assert!(end_demo_route(&mut ud));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null() && ud.get("demoPrev").is_none());
        // fuori dalla demo la rotta e i suoi waypoint non si vedono
        assert!(ud["routes"].as_array().unwrap().is_empty());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert!(!end_demo_route(&mut ud));
        // nel frattempo l'utente crea un waypoint col numero 5
        ud["wps"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": 5, "name": "Nuovo", "lat": 45.0, "lon": 13.0 }));
        start_demo_route(&mut ud).unwrap();
        let r = &ud["routes"][0];
        assert_eq!(r["name"], DEMO_ROUTE);
        let ids: Vec<u64> = r["wps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert!(!ids.contains(&5));
        let mira = ud["wps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "Miramare")
            .unwrap();
        assert_eq!(mira["lat"], json!(45.71)); // la modifica è rimasta
        let all: std::collections::HashSet<u64> = ud["wps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["id"].as_u64().unwrap())
            .collect();
        assert_eq!(all.len(), ud["wps"].as_array().unwrap().len()); // niente doppioni
    }

    #[test]
    fn ais_targets_decode() {
        let t = Traffic::new();
        for s in t.ais_sentences() {
            assert!(crate::ais::feed_0183(&s), "{s}");
        }
    }

    #[test]
    fn route_stays_at_sea() {
        // la rotta della barca e quella dei traghetti non passano sopra le coste semplificate
        for i in 0..ROUTE.len() {
            let (a, b) = (wp_xy(i), wp_xy((i + 1) % ROUTE.len()));
            for k in 0..=50 {
                let f = k as f64 / 50.0;
                let d = dist_to_land(a.0 + f * (b.0 - a.0), a.1 + f * (b.1 - a.1));
                assert!(d > 0.15, "tappa {i}: {d:.2} miglia dalla costa a {f}");
            }
        }
    }

    #[test]
    fn traffic_stays_at_sea() {
        let t = Traffic::new();
        for m in &t.movers {
            for w in m.path.windows(2) {
                for k in 0..=50 {
                    let f = k as f64 / 50.0;
                    let d = dist_to_land(
                        w[0].0 + f * (w[1].0 - w[0].0),
                        w[0].1 + f * (w[1].1 - w[0].1),
                    );
                    assert!(
                        d > 0.05 || k == 0 || k == 50,
                        "{}: {d:.2} miglia dalla costa",
                        m.name
                    );
                }
            }
        }
    }

    #[test]
    fn coord_format() {
        assert_eq!(nmea_coord(42.5, 2, 'N', 'S'), ("4230.0000".into(), 'N'));
        assert_eq!(nmea_coord(-9.25, 3, 'E', 'W'), ("00915.0000".into(), 'W'));
    }
}
