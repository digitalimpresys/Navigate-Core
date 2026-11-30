//! Sicurezza a bordo: uomo a mare (MOB) e allarme d'ancora, gestiti dal core così l'allarme
//! resta attivo anche se lo schermo si ricarica e tutti gli schermi vedono la stessa cosa.
//!
//! - MOB: `POST /api/v1/mob` salva la posizione come waypoint `{mob: true, t}` in `userdata.json`
//!   e lo rende destinazione; `alarm.mob` resta sul bus finché non si chiama `/api/v1/mob/clear`.
//! - Ancora: `POST /api/v1/anchor` (`action` = `drop` | `raise` | `radius`, `radius` in metri) con
//!   stato in `<data_dir>/anchor.json`. Ogni secondo `anchor.*` e, se si è fuori dal cerchio o senza
//!   posizione da più di `GPS_LOST_MS`, `alarm.anchor`.

use crate::bus::{Bus, FRESH_MS, Source, now_ms};
use crate::waypoints::{LatLon, UserStore, dist_brg};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Per il MOB va bene anche una posizione di poco fa (come NavPlotter).
const MOB_FIX_MS: u64 = 120_000;
/// Senza posizione per più di così, l'allarme d'ancora suona.
pub const GPS_LOST_MS: u64 = 30_000;
const RADIUS_MIN: f64 = 10.0;
const RADIUS_MAX: f64 = 500.0;
const RADIUS_DEFAULT: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub pos: LatLon,
    pub radius: f64,
    /// quando è stata calata (ms)
    pub t: u64,
}

pub struct AnchorStore {
    path: Option<PathBuf>,
    cur: Mutex<Option<Anchor>>,
}

impl AnchorStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        let path = data_dir.map(|d| d.join("anchor.json"));
        let cur = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| {
                Some(Anchor {
                    pos: LatLon {
                        lat: v["lat"].as_f64()?,
                        lon: v["lon"].as_f64()?,
                    },
                    radius: v["radius"].as_f64().unwrap_or(RADIUS_DEFAULT),
                    t: v["t"].as_u64().unwrap_or(0),
                })
            });
        Arc::new(Self {
            path,
            cur: Mutex::new(cur),
        })
    }

    pub fn get(&self) -> Option<Anchor> {
        *self.cur.lock().unwrap()
    }

    fn set(&self, a: Option<Anchor>) -> std::io::Result<()> {
        let mut cur = self.cur.lock().unwrap();
        if let Some(p) = &self.path {
            match a {
                Some(a) => {
                    let tmp = p.with_extension("json.tmp");
                    let v =
                        json!({ "lat": a.pos.lat, "lon": a.pos.lon, "radius": a.radius, "t": a.t });
                    std::fs::write(&tmp, v.to_string())?;
                    std::fs::rename(&tmp, p)?;
                }
                None => match std::fs::remove_file(p) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                },
            }
        }
        *cur = a;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Onboard {
    pub bus: Arc<Bus>,
    pub userdata: Arc<UserStore>,
    pub anchor: Arc<AnchorStore>,
}

pub fn router(app: Onboard) -> Router {
    Router::new()
        .route("/api/v1/mob", post(mob))
        .route("/api/v1/mob/clear", post(mob_clear))
        .route("/api/v1/anchor", post(anchor))
        .with_state(app)
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// Ultima posizione nota non più vecchia di `max_ms`.
fn position(bus: &Bus, max_ms: u64) -> Option<(LatLon, u64)> {
    let e = bus.get("nav.position")?;
    let age = now_ms().saturating_sub(e.ts);
    (age <= max_ms).then_some(())?;
    Some((
        LatLon {
            lat: e.value["lat"].as_f64()?,
            lon: e.value["lon"].as_f64()?,
        },
        age,
    ))
}

/// Aggiunge il punto MOB ai waypoint e lo rende destinazione (fuori da ogni rotta).
pub fn add_mob(ud: &mut Value, pos: LatLon, t: u64, name: &str) -> Value {
    let id = ud["nextId"].as_u64().unwrap_or(1).max(
        ud["wps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["id"].as_u64())
            .max()
            .unwrap_or(0)
            + 1,
    );
    let wp = json!({ "id": id, "name": name, "lat": pos.lat, "lon": pos.lon, "mob": true, "t": t });
    if !ud["wps"].is_array() {
        ud["wps"] = json!([]);
    }
    ud["wps"].as_array_mut().unwrap().push(wp.clone());
    ud["nextId"] = json!(id + 1);
    ud["dest"] = json!(id);
    ud["route"] = Value::Null;
    ud["leg"] = Value::Null;
    wp
}

/// Toglie i punti MOB; se uno era la destinazione, non c'è più destinazione.
pub fn clear_mob(ud: &mut Value) -> bool {
    let Some(wps) = ud["wps"].as_array_mut() else {
        return false;
    };
    let mob_ids: Vec<Value> = wps
        .iter()
        .filter(|w| w["mob"].as_bool() == Some(true))
        .map(|w| w["id"].clone())
        .collect();
    if mob_ids.is_empty() {
        return false;
    }
    wps.retain(|w| w["mob"].as_bool() != Some(true));
    if mob_ids.contains(&ud["dest"]) {
        ud["dest"] = Value::Null;
        ud["leg"] = Value::Null;
    }
    true
}

async fn mob(State(app): State<Onboard>, body: Option<Json<Value>>) -> Response {
    let Some((pos, age)) = position(&app.bus, MOB_FIX_MS) else {
        return err(StatusCode::CONFLICT, "Nessuna posizione GPS recente");
    };
    let t = now_ms() - age;
    let name = body
        .as_ref()
        .and_then(|b| b["name"].as_str())
        .map(|n| n.chars().take(20).collect::<String>())
        .unwrap_or_else(|| "MOB".into());
    match app.userdata.update(|ud| Some(add_mob(ud, pos, t, &name))) {
        Ok(Some((_, wp))) => {
            tracing::warn!("UOMO A MARE: {:.5} {:.5}", pos.lat, pos.lon);
            Json(json!({ "ok": true, "wp": wp, "age_ms": age })).into_response()
        }
        Ok(None) => unreachable!(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn mob_clear(State(app): State<Onboard>) -> Response {
    match app.userdata.update(|ud| clear_mob(ud).then_some(())) {
        Ok(_) => {
            tracing::info!("MOB chiuso");
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn anchor(State(app): State<Onboard>, Json(b): Json<Value>) -> Response {
    let radius = b["radius"]
        .as_f64()
        .map(|r| r.clamp(RADIUS_MIN, RADIUS_MAX));
    let cur = app.anchor.get();
    let next = match b["action"].as_str() {
        Some("drop") => {
            let Some((pos, _)) = position(&app.bus, FRESH_MS) else {
                return err(StatusCode::CONFLICT, "Nessuna posizione GPS");
            };
            Some(Anchor {
                pos,
                radius: radius.or(cur.map(|a| a.radius)).unwrap_or(RADIUS_DEFAULT),
                t: now_ms(),
            })
        }
        Some("raise") => None,
        Some("radius") => match (cur, radius) {
            (Some(a), Some(r)) => Some(Anchor { radius: r, ..a }),
            _ => return err(StatusCode::BAD_REQUEST, "Ancora non calata"),
        },
        _ => return err(StatusCode::BAD_REQUEST, "Azione sconosciuta"),
    };
    if let Err(e) = app.anchor.set(next) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    // Subito sul bus, senza aspettare il giro successivo.
    publish_anchor(&app.bus, next);
    Json(json!({ "ok": true })).into_response()
}

fn anchor_src() -> Source {
    Source::new("ancora", 20)
}

/// Cosa pubblicare per l'ancora: posizione, raggio, distanza e rilevamento, allarme.
pub fn anchor_values(
    a: Option<Anchor>,
    pos: Option<(LatLon, u64)>,
    now: u64,
) -> Vec<(&'static str, Value)> {
    let Some(a) = a else {
        return vec![("anchor.state", json!("raised"))];
    };
    let mut out = vec![
        ("anchor.state", json!("down")),
        (
            "anchor.position",
            json!({ "lat": a.pos.lat, "lon": a.pos.lon }),
        ),
        ("anchor.radius", json!(a.radius)),
    ];
    match pos {
        Some((p, age)) if age <= FRESH_MS => {
            let (d, b) = dist_brg(a.pos, p);
            out.push(("anchor.distance", json!(d)));
            out.push(("anchor.bearing", json!(b)));
            if d > a.radius {
                out.push((
                    "alarm.anchor",
                    json!({ "reason": "drag", "distance": d, "radius": a.radius }),
                ));
            }
        }
        _ => {
            // Senza posizione si concede un po' di tempo (prima del calo dell'ancora non conta).
            let since = pos
                .map(|(_, age)| now.saturating_sub(age))
                .unwrap_or(0)
                .max(a.t);
            if now.saturating_sub(since) > GPS_LOST_MS {
                out.push((
                    "alarm.anchor",
                    json!({ "reason": "gps", "radius": a.radius }),
                ));
            }
        }
    }
    out
}

fn publish_anchor(bus: &Bus, a: Option<Anchor>) {
    let pos = position(bus, u64::MAX);
    bus.publish(&anchor_src(), anchor_values(a, pos, now_ms()));
}

pub fn spawn(bus: Arc<Bus>, anchor: Arc<AnchorStore>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            publish_anchor(&bus, anchor.get());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: LatLon = LatLon {
        lat: 43.70,
        lon: 10.30,
    };

    #[test]
    fn mob_add_and_clear() {
        let mut ud = json!({ "wps": [{ "id": 3, "name": "A", "lat": 43.0, "lon": 10.0 }],
                             "routes": [], "dest": 3, "route": 9, "nextId": 2 });
        let wp = add_mob(&mut ud, P, 1000, "MOB 12:00");
        assert_eq!(wp["id"], json!(4));
        assert_eq!(ud["dest"], json!(4));
        assert!(ud["route"].is_null());
        assert_eq!(
            crate::waypoints::latest_mob(&ud).unwrap()["name"],
            json!("MOB 12:00")
        );
        assert!(clear_mob(&mut ud));
        assert!(ud["dest"].is_null());
        assert_eq!(ud["wps"].as_array().unwrap().len(), 1);
        assert!(crate::waypoints::latest_mob(&ud).is_none());
        assert!(!clear_mob(&mut ud));
    }

    fn alarm(v: &[(&str, Value)]) -> Option<Value> {
        v.iter()
            .find(|(p, _)| *p == "alarm.anchor")
            .map(|(_, v)| v["reason"].clone())
    }

    #[test]
    fn anchor_alarm() {
        let a = Anchor {
            pos: P,
            radius: 40.0,
            t: 1_000_000,
        };
        let near = LatLon {
            lat: 43.7002,
            lon: 10.30,
        }; // ~22 m
        let far = LatLon {
            lat: 43.7005,
            lon: 10.30,
        }; // ~56 m
        let now = 2_000_000;
        assert_eq!(alarm(&anchor_values(Some(a), Some((near, 500)), now)), None);
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((far, 500)), now)),
            Some(json!("drag"))
        );
        // posizione persa da 10 s: ancora niente; da 40 s: allarme
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 10_000)), now)),
            None
        );
        assert_eq!(
            alarm(&anchor_values(Some(a), Some((near, 40_000)), now)),
            Some(json!("gps"))
        );
        assert_eq!(
            alarm(&anchor_values(Some(a), None, now)),
            Some(json!("gps"))
        );
        assert_eq!(alarm(&anchor_values(None, None, now)), None);
    }
}
