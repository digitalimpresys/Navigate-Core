//! Mappe offline: la mappa di sfondo (`/tiles/z/x/y.jpg`) e i livelli sopra la mappa
//! (`/layers/<id>/z/x/y.png`: profondità EMODnet, segnali OpenSeaMap).
//!
//! Le cartelle si scelgono nel Setup → Mappe (sezione "maps" di setup.json); se sono vuote
//! valgono quelle predefinite: `<data_dir>/tiles` (o `tiles_dir` in core.toml) e
//! `<data_dir>/layers/<id>`. Si servono solo file con nomi numerici z/x/y, quindi una
//! cartella scelta male non espone altro che tasselli.

use axum::Router;
use axum::extract::Path as UrlPath;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Livelli conosciuti (gli stessi di ui/js/map.js).
pub const LAYERS: [&str; 3] = ["depth", "contours", "seamark"];

struct Defaults {
    tiles: Option<PathBuf>,
    layers: Option<PathBuf>,
}
static DEFAULTS: OnceLock<Defaults> = OnceLock::new();

pub fn init(tiles: Option<PathBuf>, layers: Option<PathBuf>) {
    let _ = DEFAULTS.set(Defaults { tiles, layers });
}

fn defaults() -> &'static Defaults {
    DEFAULTS.get_or_init(|| Defaults {
        tiles: None,
        layers: None,
    })
}

/// Percorso scelto nel Setup, solo se assoluto e non vuoto.
fn chosen(v: Option<&Value>) -> Option<PathBuf> {
    let s = v?.as_str()?.trim();
    (s.starts_with('/') && !s.contains('\0')).then(|| PathBuf::from(s))
}

fn tiles_dir_in(maps: &Value) -> Option<PathBuf> {
    chosen(maps.get("tilesDir")).or_else(|| defaults().tiles.clone())
}

fn layer_dir_in(maps: &Value, id: &str) -> Option<PathBuf> {
    chosen(
        maps.get("layers")
            .and_then(|l| l.get(id))
            .and_then(|l| l.get("dir")),
    )
    .or_else(|| defaults().layers.as_ref().map(|d| d.join(id)))
}

fn tiles_dir() -> Option<PathBuf> {
    tiles_dir_in(&crate::setup::section("maps"))
}

fn layer_dir(id: &str) -> Option<PathBuf> {
    layer_dir_in(&crate::setup::section("maps"), id)
}

pub fn router() -> Router {
    Router::new()
        .route("/tiles/{z}/{x}/{y}", get(tile))
        .route("/layers/{id}/{z}/{x}/{y}", get(layer_tile))
        .route("/api/v1/maps", get(status))
}

/// "z", "x" e "y.ext" numerici; ext tra quelle permesse. Restituisce il percorso relativo.
fn tile_path(z: &str, x: &str, y: &str, exts: &[&str]) -> Option<(PathBuf, &'static str)> {
    let num = |s: &str| !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_digit());
    let (yy, ext) = y.rsplit_once('.')?;
    if !num(z) || !num(x) || !num(yy) || !exts.contains(&ext) {
        return None;
    }
    let mime = if ext == "png" {
        "image/png"
    } else {
        "image/jpeg"
    };
    Some((Path::new(z).join(x).join(y), mime))
}

async fn send(dir: Option<PathBuf>, rel: Option<(PathBuf, &'static str)>) -> Response {
    let (Some(dir), Some((rel, mime))) = (dir, rel) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(dir.join(rel)).await {
        Ok(b) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "max-age=86400"),
            ],
            b,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn tile(UrlPath((z, x, y)): UrlPath<(String, String, String)>) -> Response {
    send(tiles_dir(), tile_path(&z, &x, &y, &["jpg", "jpeg", "png"])).await
}

async fn layer_tile(UrlPath((id, z, x, y)): UrlPath<(String, String, String, String)>) -> Response {
    if !LAYERS.contains(&id.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    send(layer_dir(&id), tile_path(&z, &x, &y, &["png"])).await
}

/// Com'è messa una cartella vista dal core: esiste, si legge, quali zoom contiene.
fn probe(dir: &Option<PathBuf>) -> Value {
    let Some(d) = dir else {
        return json!({ "dir": null, "state": "none", "zooms": [] });
    };
    let state;
    let mut zooms: Vec<u32> = Vec::new();
    match std::fs::read_dir(d) {
        Ok(rd) => {
            zooms = rd
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
                .filter(|z| *z <= 24)
                .collect();
            zooms.sort_unstable();
            state = if zooms.is_empty() { "empty" } else { "ok" };
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => state = "missing",
        Err(_) => state = "denied",
    }
    json!({ "dir": d, "state": state, "zooms": zooms })
}

/// Stato delle cartelle per la pagina Setup → Mappe (si legge senza accesso: solo percorsi).
async fn status() -> Json<Value> {
    let maps = crate::setup::section("maps");
    let out = tokio::task::spawn_blocking(move || {
        let d = defaults();
        let mut layers = Map::new();
        for id in LAYERS {
            let mut p = probe(&layer_dir_in(&maps, id));
            p["default"] = json!(d.layers.as_ref().map(|l| l.join(id)));
            layers.insert(id.into(), p);
        }
        let mut tiles = probe(&tiles_dir_in(&maps));
        tiles["default"] = json!(d.tiles);
        json!({ "tiles": tiles, "layers": layers })
    })
    .await
    .unwrap_or(Value::Null);
    Json(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_numeric_tiles() {
        assert!(tile_path("12", "2190", "1470.png", &["png"]).is_some());
        assert!(tile_path("12", "2190", "1470.jpg", &["png"]).is_none());
        assert!(tile_path("..", "2190", "1470.png", &["png"]).is_none());
        assert!(tile_path("12", "21a", "1470.png", &["png"]).is_none());
        assert!(tile_path("12", "1", "..png", &["png"]).is_none());
        assert!(tile_path("12", "1", "1.png/x", &["png"]).is_none());
    }

    #[test]
    fn chosen_dirs() {
        let m = json!({ "tilesDir": "/mnt/ssd/tiles", "layers": { "depth": { "dir": "relativa" }, "seamark": { "dir": " /mnt/ssd/seamark " } } });
        assert_eq!(tiles_dir_in(&m), Some(PathBuf::from("/mnt/ssd/tiles")));
        assert_eq!(
            layer_dir_in(&m, "seamark"),
            Some(PathBuf::from("/mnt/ssd/seamark"))
        );
        // percorso non assoluto: vale il predefinito (nei test non impostato)
        assert_eq!(chosen(m["layers"]["depth"].get("dir")), None);
    }
}
