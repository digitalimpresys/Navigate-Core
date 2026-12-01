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
/// Cerchio di arrivo con la posizione simulata (prova di rotta, simulatore NMEA): più piccolo,
/// così al tavolo la barca arriva vicino al waypoint prima di girare (scelta di Gianni, 50 m).
pub const SIM_ARRIVAL_M: f64 = 50.0;
const EARTH_R: f64 = 6_371_000.0;

/// Waypoint e rotte salvati: su file nella cartella dati, altrimenti in memoria.
pub struct UserStore {
    path: Option<PathBuf>,
    mem: Mutex<String>,
    /// Una modifica alla volta (API, MOB, passaggio al waypoint successivo).
    edit: Mutex<()>,
    /// copia del file illeggibile già fatta (una sola volta)
    bad_saved: std::sync::atomic::AtomicBool,
}

impl UserStore {
    pub fn new(data_dir: Option<&PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            path: data_dir.map(|d| d.join("userdata.json")),
            mem: Mutex::new(String::new()),
            edit: Mutex::new(()),
            bad_saved: Default::default(),
        })
    }

    /// Il testo salvato. Solo un file che **non esiste** vale come "niente ancora" (`{}`): un
    /// errore di lettura, un file vuoto o non UTF-8 è un errore, e nessuno deve sovrascriverlo.
    pub fn load(&self) -> std::io::Result<String> {
        match &self.path {
            Some(p) => match std::fs::read(p) {
                Ok(b) if b.iter().all(u8::is_ascii_whitespace) => Err(bad_data("file vuoto")),
                Ok(b) => String::from_utf8(b).map_err(|_| bad_data("testo non valido")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("{}".into()),
                Err(e) => Err(e),
            },
            None => {
                let s = self.mem.lock().unwrap_or_else(|e| e.into_inner()).clone();
                Ok(if s.is_empty() { "{}".into() } else { s })
            }
        }
    }

    /// Legge, modifica e salva senza che altri scrivano in mezzo. Se `f` restituisce `None` non
    /// salva niente; altrimenti aumenta la revisione (`rev`) e restituisce i dati salvati.
    /// Dati illeggibili: errore, il file resta com'è (con una copia a parte) e non si salva.
    pub fn update<R>(
        &self,
        f: impl FnOnce(&mut Value) -> Option<R>,
    ) -> std::io::Result<Option<(Value, R)>> {
        let _g = self.edit.lock().unwrap_or_else(|e| e.into_inner());
        let parsed = self.load().and_then(|text| {
            let v =
                serde_json::from_str::<Value>(&text).map_err(|_| bad_data("JSON non valido"))?;
            if v.is_object() {
                Ok((v, text))
            } else {
                Err(bad_data("non è un oggetto JSON"))
            }
        });
        let (mut ud, old_text) = match parsed {
            Ok(x) => x,
            Err(e) => {
                self.keep_bad_copy(&e);
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("waypoint e rotte illeggibili sul core ({e}): niente sovrascritto"),
                ));
            }
        };
        let rev = ud["rev"].as_u64().unwrap_or(0);
        let Some(r) = f(&mut ud) else {
            return Ok(None);
        };
        ud["rev"] = json!(rev + 1);
        // La copia di sicurezza è sempre l'ultima versione buona letta, scritta per intero.
        if let Some(p) = &self.path
            && p.exists()
        {
            crate::onboard::write_atomic(&p.with_extension("json.bak"), &old_text)?;
        }
        self.write(&ud.to_string())?;
        Ok(Some((ud, r)))
    }

    fn keep_bad_copy(&self, e: &std::io::Error) {
        if let Some(p) = &self.path
            && p.exists()
            && !self
                .bad_saved
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            let bad = p.with_extension(format!("json.illeggibile-{}", crate::bus::now_ms()));
            let _ = std::fs::copy(p, &bad);
            tracing::error!(
                "{}: dati illeggibili ({e}), copia in {}: non li sovrascrivo",
                p.display(),
                bad.display()
            );
        }
    }

    fn write(&self, text: &str) -> std::io::Result<()> {
        match &self.path {
            Some(p) => crate::onboard::write_atomic(p, text),
            None => {
                *self.mem.lock().unwrap_or_else(|e| e.into_inner()) = text.to_string();
                Ok(())
            }
        }
    }
}

fn bad_data(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_string())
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
    compute_with(ud, pos, ARRIVAL_M)
}

/// Come `compute`, con il raggio del cerchio di arrivo (pubblicato in `route.nextWp.arrivalM`).
pub fn compute_with(
    ud: &Value,
    pos: LatLon,
    arrival_m: f64,
) -> (Vec<(&'static str, Value)>, Option<Value>) {
    // Ciò che non c'è si pubblica come null, così gli schermi lo tolgono subito.
    let none = |keys: &[&'static str]| keys.iter().map(|k| (*k, Value::Null)).collect::<Vec<_>>();
    const ROUTE: [&str; 3] = ["route.xte", "route.remaining", "route.active"];
    const ALL: [&str; 6] = [
        "route.nextWp",
        "route.dtw",
        "route.btw",
        "route.xte",
        "route.remaining",
        "route.active",
    ];
    let mut out = Vec::new();
    let dest = &ud["dest"];
    if dest.is_null() {
        return (none(&ALL), None);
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
    // `leg` dice quale tappa si sta seguendo: serve quando un waypoint compare più volte (A→B→A).
    let idx = ud["leg"]
        .as_u64()
        .map(|l| l as usize)
        .filter(|&l| legs.get(l).is_some_and(|(id, _, _)| id == dest))
        .or_else(|| legs.iter().position(|(id, _, _)| id == dest));

    // Arrivati a un waypoint della rotta: si passa al successivo (l'ultimo resta destinazione).
    if let Some(i) = idx
        && i + 1 < legs.len()
        && dist_brg(pos, legs[i].2).0 <= arrival_m
    {
        let mut next = ud.clone();
        next["dest"] = legs[i + 1].0.clone();
        next["leg"] = json!(i + 1);
        let (o, _) = compute_with(&next, pos, arrival_m);
        return (o, Some(next));
    }

    let Some((name, to)) = wp_of(ud, dest) else {
        return (none(&ALL), None);
    };
    let (dtw, btw) = dist_brg(pos, to);
    let mut wp = json!({ "name": name, "lat": to.lat, "lon": to.lon, "arrivalM": arrival_m });
    if let Some(i) = idx {
        wp["index"] = json!(i);
        let x = if i > 0 {
            json!(xte(legs[i - 1].2, to, pos))
        } else {
            Value::Null
        };
        out.push(("route.xte", x));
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
    if idx.is_none() {
        out.extend(none(&ROUTE));
    }
    out.push(("route.nextWp", wp));
    out.push(("route.dtw", json!(dtw)));
    out.push(("route.btw", json!(btw)));
    (out, None)
}

/// Avanzamento della prova di rotta in memoria: (prova, scelta salvata (dest, route, leg),
/// dest e leg raggiunti nella prova).
type SimNav = (u64, (Value, Value, Value), Value, Value);

/// Ogni secondo: posizione fresca dal bus → valori di navigazione sul bus.
pub fn spawn(bus: Arc<Bus>, store: Arc<UserStore>) {
    // Un processo a parte: legge e scrive il file dei waypoint, che può essere lento, senza
    // fermare i processi del server.
    std::thread::Builder::new()
        .name("navigazione".into())
        .spawn(move || {
            loop {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    nav_loop(&bus, &store)
                }));
                tracing::error!("navigazione ferma ({r:?}): riparte");
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("processo di navigazione");
}

fn nav_loop(bus: &Arc<Bus>, store: &Arc<UserStore>) {
    {
        // Sotto le sorgenti NMEA (un plotter con RMB vince), sopra il derivato.
        let src = Source::new("navigazione", 20);
        // Prova di rotta al tavolo: l'avanzamento delle tappe resta in memoria e non tocca i dati
        // salvati. (dest, route, leg) salvati al momento + (dest, leg) raggiunti nella prova.
        let mut sim_nav: Option<SimNav> = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let Some(ud) = store
                .load()
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            else {
                continue;
            };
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
            if crate::routesim::is_sim_source(&pos.src) {
                let key = (ud["dest"].clone(), ud["route"].clone(), ud["leg"].clone());
                // Ogni prova di rotta ha il suo numero (da 1); il simulatore NMEA usa 0. Una prova
                // nuova (o il passaggio dall'uno all'altro) riparte dai dati salvati.
                let session = if pos.src.as_ref() == crate::routesim::SOURCE_NAME {
                    crate::routesim::session()
                } else {
                    0
                };
                // Prova nuova, o scelta cambiata a bordo durante la prova: si riparte da quella.
                if sim_nav
                    .as_ref()
                    .is_none_or(|(n, k, _, _)| *n != session || *k != key)
                {
                    sim_nav = Some((session, key, ud["dest"].clone(), ud["leg"].clone()));
                }
                let Some((_, _, dest, leg)) = sim_nav.as_mut() else {
                    continue;
                };
                let mut u = ud.clone();
                u["dest"] = dest.clone();
                u["leg"] = leg.clone();
                let (out, changed) = compute_with(&u, LatLon { lat, lon }, SIM_ARRIVAL_M);
                if let Some(next) = changed {
                    *dest = next["dest"].clone();
                    *leg = next["leg"].clone();
                }
                if !out.is_empty() {
                    bus.publish(&src, out);
                }
                continue;
            }
            sim_nav = None;
            let (out, changed) = compute(&ud, LatLon { lat, lon });
            if let Some(next) = changed {
                // Solo se nel frattempo nessuno ha cambiato destinazione.
                let r = store.update(|u| {
                    (u["dest"] == ud["dest"] && u["route"] == ud["route"] && u["leg"] == ud["leg"])
                        .then(|| {
                            u["dest"] = next["dest"].clone();
                            u["leg"] = next["leg"].clone();
                        })
                });
                if let Err(e) = r {
                    tracing::warn!("waypoint: salvataggio non riuscito: {e}");
                }
            }
            if !out.is_empty() {
                bus.publish(&src, out);
            }
        }
    }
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
    fn simulation_uses_a_smaller_arrival_circle() {
        // 70 m a nord di B: dentro i 93 m della navigazione vera, fuori dai 50 m della prova
        let pos = LatLon {
            lat: 43.75 + 70.0 / 111_320.0,
            lon: 10.30,
        };
        assert!(compute(&ud(), pos).1.is_some());
        let (o, changed) = compute_with(&ud(), pos, SIM_ARRIVAL_M);
        assert!(changed.is_none());
        assert_eq!(get(&o, "route.nextWp")["name"], json!("B"));
        assert_eq!(get(&o, "route.nextWp")["arrivalM"], json!(50.0));
        let near = LatLon {
            lat: 43.75 + 40.0 / 111_320.0,
            lon: 10.30,
        };
        assert_eq!(
            compute_with(&ud(), near, SIM_ARRIVAL_M).1.unwrap()["dest"],
            json!(3)
        );
    }

    #[test]
    fn unreadable_file_is_kept() {
        let d = std::env::temp_dir().join(format!("nc-ud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("userdata.json");
        let set = |s: &UserStore| {
            s.update(|u| {
                u["dest"] = json!(1);
                Some(())
            })
        };
        // JSON rotto, file vuoto, testo non UTF-8: errore e file intatto
        for bad in [
            &b"{\"wps\":[{\"id\":1,"[..],
            b"",
            b"  \n",
            b"{\"n\":\"\xff\"}",
        ] {
            std::fs::write(&f, bad).unwrap();
            let s = UserStore::new(Some(&d));
            assert!(s.update(|_| Some(())).is_err());
            assert!(s.load().is_err() || bad.starts_with(b"{\"wps"));
            assert_eq!(std::fs::read(&f).unwrap(), bad);
            assert!(!d.join("userdata.json.bak").exists());
        }
        assert!(std::fs::read_dir(&d).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains("illeggibile")
        }));
        // file mancante = primo avvio; file buono: si salva e .bak è la versione buona precedente
        std::fs::remove_file(&f).unwrap();
        let s = UserStore::new(Some(&d));
        assert_eq!(s.load().unwrap(), "{}");
        set(&s).unwrap();
        let first = std::fs::read_to_string(&f).unwrap();
        let (v, ()) = s
            .update(|u| {
                u["dest"] = json!(2);
                Some(())
            })
            .unwrap()
            .unwrap();
        assert_eq!(v["rev"], json!(2));
        assert_eq!(
            std::fs::read_to_string(d.join("userdata.json.bak")).unwrap(),
            first
        );
    }

    #[test]
    fn there_and_back() {
        // Rotta A→B→A: arrivati alla fine, la destinazione resta A e non torna a B.
        let mut u = ud();
        u["routes"][0]["wps"] = json!([1, 2, 1]);
        u["dest"] = json!(2);
        u["leg"] = json!(1);
        let at_b = LatLon {
            lat: 43.75,
            lon: 10.30,
        };
        let (_, next) = compute(&u, at_b);
        let next = next.unwrap();
        assert_eq!(
            (next["dest"].clone(), next["leg"].clone()),
            (json!(1), json!(2))
        );
        let at_a = LatLon {
            lat: 43.70,
            lon: 10.30,
        };
        let (o, changed) = compute(&next, at_a);
        assert!(changed.is_none());
        assert_eq!(get(&o, "route.nextWp")["index"], json!(2));
        assert!(get(&o, "route.xte").is_number());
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
        assert!(get(&o, "route.active").is_null() && get(&o, "route.xte").is_null());
        u["dest"] = Value::Null;
        let (o, _) = compute(
            &u,
            LatLon {
                lat: 43.70,
                lon: 10.30,
            },
        );
        assert!(o.iter().all(|(_, v)| v.is_null()));
    }
}
