//! La traccia della barca, come `nav_track.h`: un punto ogni 25 m percorsi.
//! La web app la legge con /api/track; si salva in un file JSON.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Instant;

const MAX_POINTS: usize = 4000;
const STEP_M: f64 = 25.0;
const SAVE_S: f64 = 120.0;

pub fn metres(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let dy = (lat2 - lat1) * 110_540.0;
    let dx = (lon2 - lon1) * 111_320.0 * lat1.to_radians().cos();
    dx.hypot(dy)
}

#[derive(Serialize, Deserialize, Default)]
struct Stored {
    id: u32,
    dropped: usize,
    points: Vec<(f64, f64, i64)>,
}

pub struct Track {
    path: Option<PathBuf>,
    pub id: u32,
    pub dropped: usize,
    pub points: Vec<(f64, f64, i64)>,
    dirty: bool,
    last_save: Instant,
}

impl Track {
    pub fn open(path: Option<PathBuf>) -> Self {
        let stored: Stored = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Stored {
                id: 1,
                ..Default::default()
            });
        Self {
            path,
            id: stored.id.max(1),
            dropped: stored.dropped,
            points: stored.points,
            dirty: false,
            last_save: Instant::now(),
        }
    }

    pub fn add(&mut self, lat: f64, lon: f64, utc: i64) {
        if let Some(&(la, lo, _)) = self.points.last()
            && metres(la, lo, lat, lon) < STEP_M
        {
            return;
        }
        if self.points.len() >= MAX_POINTS {
            let drop = MAX_POINTS / 4;
            self.points.drain(..drop);
            self.dropped += drop;
        }
        let r7 = |v: f64| (v * 1e7).round() / 1e7;
        self.points.push((r7(lat), r7(lon), utc));
        self.dirty = true;
    }

    pub fn new_track(&mut self) -> std::io::Result<()> {
        self.points.clear();
        self.dropped = 0;
        self.id += 1;
        self.save(true)
    }

    pub fn save(&mut self, force: bool) -> std::io::Result<()> {
        if !(self.dirty || force) || (!force && self.last_save.elapsed().as_secs_f64() < SAVE_S) {
            return Ok(());
        }
        self.last_save = Instant::now();
        let Some(path) = &self.path else {
            return Ok(());
        };
        let body = serde_json::to_string(
            &json!({ "id": self.id, "dropped": self.dropped, "points": self.points }),
        )?;
        // Il disco in un processo a parte: chi tiene il blocco del nodo non lo aspetta.
        crate::bgwrite::write(path.clone(), body.into_bytes());
        self.dirty = false;
        Ok(())
    }

    #[cfg(test)]
    pub fn length_nm(&self) -> f64 {
        self.points
            .windows(2)
            .map(|w| metres(w[0].0, w[0].1, w[1].0, w[1].1))
            .sum::<f64>()
            / 1852.0
    }

    pub fn state_json(&self) -> Value {
        json!({ "id": self.id, "n": self.dropped + self.points.len(), "first": self.dropped })
    }

    /// Coordinate in gradi × 10⁶, come le mandano i nodi.
    pub fn points_json(&self, start: usize) -> Value {
        let start = start.max(self.dropped);
        let pts: Vec<Value> = self
            .points
            .iter()
            .skip(start - self.dropped)
            .map(|p| json!([(p.0 * 1e6).round() as i64, (p.1 * 1e6).round() as i64, p.2]))
            .collect();
        json!({ "id": self.id, "first": self.dropped, "from": start, "points": pts })
    }

    pub fn gpx(&self, name: &str) -> String {
        let name: String = name.chars().filter(|c| !"<>&".contains(*c)).collect();
        let mut out = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"Navigate Core Major\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n<trk><name>{name}</name><trkseg>\n"
        );
        for &(lat, lon, t) in &self.points {
            if t > 0 {
                out += &format!(
                    "<trkpt lat=\"{lat:.6}\" lon=\"{lon:.6}\"><time>{}</time></trkpt>\n",
                    iso8601(t)
                );
            } else {
                out += &format!("<trkpt lat=\"{lat:.6}\" lon=\"{lon:.6}\"/>\n");
            }
        }
        out + "</trkseg></trk>\n</gpx>\n"
    }
}

/// Secondi dal 1970 -> `AAAA-MM-GGThh:mm:ssZ`.
pub fn iso8601(secs: i64) -> String {
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        sod / 60 % 60,
        sod % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_and_json() {
        let mut t = Track::open(None);
        t.add(45.0, 12.0, 0);
        t.add(45.0001, 12.0, 0); // 11 m: scartato
        t.add(45.0003, 12.0, 1_764_500_000);
        assert_eq!(t.points.len(), 2);
        assert!((t.length_nm() - 33.162 / 1852.0).abs() < 1e-6);
        assert_eq!(
            t.points_json(1)["points"][0],
            json!([45_000_300, 12_000_000, 1_764_500_000])
        );
        assert!(t.gpx("Barca").contains("<time>2025-11-30T10:53:20Z</time>"));
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
    }
}
