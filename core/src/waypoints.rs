//! Navigazione verso waypoint e rotte, fatta dal core così tutti gli schermi vedono la stessa cosa.
//!
//! Waypoint e rotte stanno in `<data_dir>/userdata.json` (lo stesso formato dei nodi NavPlotter:
//! `wps`, `routes`, `dest`, `route`, `nextId`, `nextRouteId`), scritto da `/api/userdata`.
//! Ogni secondo, con una posizione fresca, il core pubblica sul bus la destinazione (`route.nextWp`),
//! distanza e rilevamento (`route.dtw`, `route.btw`), lo scarto dalla tratta (`route.xte`) e la
//! rotta seguita (`route.active`). Seguendo una rotta, entro `ARRIVAL_M` dal waypoint passa al
//! successivo e lo salva.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Un waypoint di una rotta conta come raggiunto entro questa distanza (0,05 NM, come NavPlotter).
pub const ARRIVAL_M: f64 = 0.05 * 1852.0;
const EARTH_R: f64 = 6_371_000.0;

/// Waypoint e rotte salvati: su file nella cartella dati, altrimenti in memoria.
pub struct UserStore {
    path: Option<PathBuf>,
    mem: Mutex<String>,
}

impl UserStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            path: data_dir.map(|d| d.join("userdata.json")),
            mem: Mutex::new(String::new()),
        })
    }

    pub fn load(&self) -> String {
        let s = match &self.path {
            Some(p) => std::fs::read_to_string(p).unwrap_or_default(),
            None => self.mem.lock().unwrap().clone(),
        };
        if s.trim().is_empty() { "{}".into() } else { s }
    }

    pub fn save(&self, text: &str) -> std::io::Result<()> {
        match &self.path {
            Some(p) => {
                let tmp = p.with_extension("json.tmp");
                std::fs::write(&tmp, text)?;
                std::fs::rename(&tmp, p)
            }
            None => {
                *self.mem.lock().unwrap() = text.to_string();
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

/// Distanza (m) e rilevamento vero (rad, 0..2π) da a a b, sulla sfera.
pub fn dist_brg(a: LatLon, b: LatLon) -> (f64, f64) {
    let (p1, p2) = (a.lat.to_radians(), b.lat.to_radians());
    let dp = p2 - p1;
    let dl = (b.lon - a.lon).to_radians();
    let h = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    let d = 2.0 * EARTH_R * h.sqrt().asin();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    (d, y.atan2(x).rem_euclid(std::f64::consts::TAU))
}

/// Scarto dalla tratta from→to (m): positivo se siamo a dritta della tratta.
pub fn xte(from: LatLon, to: LatLon, pos: LatLon) -> f64 {
    let (d13, b13) = dist_brg(from, pos);
    let (_, b12) = dist_brg(from, to);
    ((d13 / EARTH_R).sin() * (b13 - b12).sin()).asin() * EARTH_R
}

fn wp_of(ud: &Value, id: &Value) -> Option<(String, LatLon)> {
    ud["wps"]
        .as_array()?
        .iter()
        .find(|w| &w["id"] == id)
        .and_then(|w| {
            Some((
                w["name"].as_str().unwrap_or("WP").to_string(),
                LatLon {
                    lat: w["lat"].as_f64()?,
                    lon: w["lon"].as_f64()?,
                },
            ))
        })
}

/// Cosa pubblicare per la posizione `pos`; se si arriva a un waypoint della rotta seguita,
/// anche i dati aggiornati (destinazione = waypoint successivo) da salvare.
pub fn compute(ud: &Value, pos: LatLon) -> (Vec<(&'static str, Value)>, Option<Value>) {
    let mut out = Vec::new();
    let dest = &ud["dest"];
    if dest.is_null() {
        return (out, None);
    }
    let route = ud["routes"].as_array().and_then(|rs| {
        rs.iter()
            .find(|r| !ud["route"].is_null() && r["id"] == ud["route"])
    });
    let legs: Vec<(Value, String, LatLon)> = route
        .and_then(|r| r["wps"].as_array())
        .map(|ids| {
            ids.iter()
                .filter_map(|id| wp_of(ud, id).map(|(n, p)| (id.clone(), n, p)))
                .collect()
        })
        .unwrap_or_default();
    let idx = legs.iter().position(|(id, _, _)| id == dest);

    // Arrivati a un waypoint della rotta: si passa al successivo (l'ultimo resta destinazione).
    if let Some(i) = idx
        && i + 1 < legs.len()
        && dist_brg(pos, legs[i].2).0 <= ARRIVAL_M
    {
        let mut next = ud.clone();
        next["dest"] = legs[i + 1].0.clone();
        let (o, _) = compute(&next, pos);
        return (o, Some(next));
    }

    let Some((name, to)) = wp_of(ud, dest) else {
        return (out, None);
    };
    let (dtw, btw) = dist_brg(pos, to);
    let mut wp = json!({ "name": name, "lat": to.lat, "lon": to.lon });
    if let Some(i) = idx {
        wp["index"] = json!(i);
        if i > 0 {
            out.push(("route.xte", json!(xte(legs[i - 1].2, to, pos))));
        }
        let rest: f64 = legs[i..]
            .windows(2)
            .map(|w| dist_brg(w[0].2, w[1].2).0)
            .sum();
        out.push(("route.remaining", json!(dtw + rest)));
        out.push((
            "route.active",
            json!({
                "name": route.and_then(|r| r["name"].as_str()).unwrap_or("Rotta"),
                "waypoints": legs.iter().map(|(_, n, p)| json!({ "name": n, "lat": p.lat, "lon": p.lon })).collect::<Vec<_>>(),
            }),
        ));
    }
    out.push(("route.nextWp", wp));
    out.push(("route.dtw", json!(dtw)));
    out.push(("route.btw", json!(btw)));
    (out, None)
}

/// Ogni secondo: posizione fresca dal bus → valori di navigazione sul bus.
pub fn spawn(bus: Arc<Bus>, store: Arc<UserStore>) {
    tokio::spawn(async move {
        // Sotto le sorgenti NMEA (un plotter con RMB vince), sopra il derivato.
        let src = Source::new("navigazione", 20);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let Some(pos) = bus.get("nav.position") else {
                continue;
            };
            if now_ms().saturating_sub(pos.ts) > FRESH_MS {
                continue;
            }
            let (Some(lat), Some(lon)) = (pos.value["lat"].as_f64(), pos.value["lon"].as_f64())
            else {
                continue;
            };
            let Ok(ud) = serde_json::from_str::<Value>(&store.load()) else {
                continue;
            };
            let (out, changed) = compute(&ud, LatLon { lat, lon });
            if let Some(next) = changed
                && let Err(e) = store.save(&next.to_string())
            {
                tracing::warn!("waypoint: salvataggio non riuscito: {e}");
            }
            if !out.is_empty() {
                bus.publish(&src, out);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ud() -> Value {
        json!({
            "wps": [
                { "id": 1, "name": "A", "lat": 43.70, "lon": 10.30 },
                { "id": 2, "name": "B", "lat": 43.75, "lon": 10.30 },
                { "id": 3, "name": "C", "lat": 43.75, "lon": 10.40 }
            ],
            "routes": [{ "id": 7, "name": "Giro", "wps": [1, 2, 3] }],
            "dest": 2, "route": 7, "nextId": 4, "nextRouteId": 8
        })
    }

    fn get<'a>(o: &'a [(&str, Value)], k: &str) -> &'a Value {
        &o.iter().find(|(p, _)| *p == k).unwrap().1
    }

    #[test]
    fn distance_and_bearing() {
        let (d, b) = dist_brg(
            LatLon {
                lat: 43.70,
                lon: 10.30,
            },
            LatLon {
                lat: 43.75,
                lon: 10.30,
            },
        );
        assert!((d - 5560.0).abs() < 10.0, "{d}");
        assert!(b.abs() < 1e-6 || (b - std::f64::consts::TAU).abs() < 1e-6);
    }

    #[test]
    fn route_leg() {
        // A metà tratta A→B, 100 m a est: a dritta della tratta verso nord
        let pos = LatLon {
            lat: 43.725,
            lon: 10.30 + 100.0 / (111_320.0 * 43.725f64.to_radians().cos()),
        };
        let (o, changed) = compute(&ud(), pos);
        assert!(changed.is_none());
        assert_eq!(get(&o, "route.nextWp")["name"], json!("B"));
        assert_eq!(get(&o, "route.nextWp")["index"], json!(1));
        assert!((get(&o, "route.xte").as_f64().unwrap() - 100.0).abs() < 2.0);
        assert_eq!(get(&o, "route.active")["name"], json!("Giro"));
        let rem = get(&o, "route.remaining").as_f64().unwrap();
        assert!(rem > get(&o, "route.dtw").as_f64().unwrap() + 7000.0);
    }

    #[test]
    fn arrival_moves_to_next() {
        let (o, changed) = compute(
            &ud(),
            LatLon {
                lat: 43.7502,
                lon: 10.3001,
            },
        );
        assert_eq!(changed.unwrap()["dest"], json!(3));
        assert_eq!(get(&o, "route.nextWp")["name"], json!("C"));
    }

    #[test]
    fn single_waypoint_and_nothing() {
        let mut u = ud();
        u["route"] = Value::Null;
        let (o, _) = compute(
            &u,
            LatLon {
                lat: 43.70,
                lon: 10.30,
            },
        );
        assert_eq!(get(&o, "route.nextWp")["name"], json!("B"));
        assert!(
            o.iter()
                .all(|(p, _)| *p != "route.active" && *p != "route.xte")
        );
        u["dest"] = Value::Null;
        assert!(
            compute(
                &u,
                LatLon {
                    lat: 43.70,
                    lon: 10.30
                }
            )
            .0
            .is_empty()
        );
    }
}
