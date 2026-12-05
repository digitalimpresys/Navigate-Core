//! Setup → Sistema → Copia di scorta (fase 7): copia il Raspberry su una SD o un disco in un
//! lettore USB, da tenere a bordo come scorta. Come per gli aggiornamenti il core non fa niente
//! da sé: elenca i dischi USB (da /sys), scrive il nome di quello scelto in
//! `<cartella runtime>/copia-richiesta`, e systemd (navigate-copia.path) lancia come root
//! copia-su-sd.sh, che ricontrolla il disco e scrive l'avanzamento in
//! /var/lib/navigate-app/copia-stato.json.

use axum::extract::Json as JsonIn;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const STATE: &str = "/var/lib/navigate-app/copia-stato.json";
const SCRIPT: &str = "/opt/navigate-core/copia/copia-su-sd.sh";
const SYS_BLOCK: &str = "/sys/block";
/// Sotto questa misura la copia non ci sta (lo script chiede almeno 16 GB).
const MIN_BYTES: u64 = 15 * 1024 * 1024 * 1024;

fn request_file() -> PathBuf {
    std::env::var_os("RUNTIME_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("copia-richiesta")
}

fn read_trim(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Disco (es. "mmcblk0", "sda") da cui gira il sistema: quello sotto "/" o, con la sola lettura
/// attiva, sotto /media/root-ro.
fn root_disk(mounts: &str) -> Option<String> {
    let mut found = None;
    for l in mounts.lines() {
        let mut f = l.split_whitespace();
        let (Some(src), Some(dst)) = (f.next(), f.next()) else {
            continue;
        };
        if (dst == "/" || dst == "/media/root-ro") && src.starts_with("/dev/") {
            found = Some(disk_of(src.trim_start_matches("/dev/")));
        }
    }
    found
}

/// "mmcblk0p2" → "mmcblk0", "sda1" → "sda", "nvme0n1p2" → "nvme0n1".
fn disk_of(part: &str) -> String {
    if part.starts_with("mmcblk") || part.starts_with("nvme") {
        match part.rfind('p') {
            Some(i) if i > 4 && part[i + 1..].chars().all(|c| c.is_ascii_digit()) => {
                part[..i].to_string()
            }
            _ => part.to_string(),
        }
    } else {
        part.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string()
    }
}

fn valid_name(s: &str) -> bool {
    s.len() >= 3
        && s.len() <= 4
        && s.starts_with("sd")
        && s[2..].chars().all(|c| c.is_ascii_lowercase())
}

/// Dischi USB collegati (escluso quello del sistema).
fn usb_disks(sys_block: &Path, root: Option<&str>) -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(sys_block) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !valid_name(&name) || Some(name.as_str()) == root {
            continue;
        }
        let dir = e.path();
        // /sys/block/sda → ../devices/platform/…/usb2/2-1/…/block/sda
        let usb = std::fs::read_link(&dir)
            .map(|t| t.to_string_lossy().contains("/usb"))
            .unwrap_or(false);
        if !usb {
            continue;
        }
        let bytes = read_trim(&dir.join("size"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            * 512;
        if bytes == 0 {
            continue; // lettore senza scheda
        }
        let model = [
            read_trim(&dir.join("device/vendor")),
            read_trim(&dir.join("device/model")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        out.push(json!({
            "name": name,
            "model": model,
            "bytes": bytes,
            "big_enough": bytes >= MIN_BYTES,
        }));
    }
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

fn state() -> Value {
    std::fs::read(STATE)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

async fn status() -> Json<Value> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let root = root_disk(&mounts);
    Json(json!({
        "available": Path::new(SCRIPT).exists(),
        "system_disk": root,
        "from_sd": root.as_deref().is_some_and(|d| d.starts_with("mmcblk")),
        "disks": usb_disks(Path::new(SYS_BLOCK), root.as_deref()),
        "pending": request_file().exists(),
        "state": state(),
    }))
}

/// { "disk": "sda" } — solo amministratore. Il disco viene cancellato e riscritto.
async fn request(headers: HeaderMap, JsonIn(body): JsonIn<Value>) -> Response {
    if !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    let disk = body.get("disk").and_then(Value::as_str).unwrap_or("");
    if !valid_name(disk) {
        return bad("disco non valido");
    }
    if !Path::new(SCRIPT).exists() {
        return bad("copia di scorta non installata su questo sistema (lancia install.sh)");
    }
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let root = root_disk(&mounts);
    let ok = usb_disks(Path::new(SYS_BLOCK), root.as_deref())
        .iter()
        .any(|d| d["name"] == disk && d["big_enough"] == true);
    if !ok {
        return bad("il disco non c'è più o è troppo piccolo (servono almeno 16 GB)");
    }
    if state().get("fase").and_then(Value::as_str) == Some("lavoro") {
        return bad("c'è già una copia in corso");
    }
    let f = request_file();
    if f.exists() {
        return bad("c'è già una richiesta in corso");
    }
    let tmp = f.with_extension("tmp");
    match std::fs::write(&tmp, format!("{disk}\n")).and_then(|_| std::fs::rename(&tmp, &f)) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(&format!("richiesta non scritta: {e}")),
    }
}

fn bad(msg: &str) -> Response {
    (
        axum::http::StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": msg })),
    )
        .into_response()
}

pub fn router() -> Router {
    Router::new().route("/api/v1/system/backup", get(status).post(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disco_del_sistema() {
        assert_eq!(disk_of("mmcblk0p2"), "mmcblk0");
        assert_eq!(disk_of("sda2"), "sda");
        assert_eq!(disk_of("nvme0n1p2"), "nvme0n1");
        let m = "overlayroot / overlay rw 0 0\n/dev/mmcblk0p2 /media/root-ro ext4 ro 0 0\n\
                 /dev/mmcblk0p3 /data ext4 rw 0 0\n";
        assert_eq!(root_disk(m).as_deref(), Some("mmcblk0"));
        assert_eq!(
            root_disk("/dev/sda2 / ext4 rw 0 0\n").as_deref(),
            Some("sda")
        );
    }

    #[test]
    fn nomi_dei_dischi() {
        assert!(valid_name("sda"));
        assert!(valid_name("sdab"));
        assert!(!valid_name("sda1"));
        assert!(!valid_name("mmcblk0"));
        assert!(!valid_name("../x"));
        assert!(!valid_name("sd"));
    }

    #[test]
    fn elenco_dischi_usb() {
        let d = std::env::temp_dir().join(format!("nc-copia-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let dev = d.join("devices");
        for (name, path, size) in [
            ("sda", "platform/usb2/2-1/block/sda", "124735488"), // ~60 GB
            ("sdb", "platform/ata1/block/sdb", "124735488"),     // non USB
            ("sdc", "platform/usb3/3-1/block/sdc", "0"),         // lettore vuoto
            ("sdd", "platform/usb4/4-1/block/sdd", "15523840"),  // 8 GB
        ] {
            let p = dev.join(path);
            std::fs::create_dir_all(p.join("device")).unwrap();
            std::fs::write(p.join("size"), size).unwrap();
            std::fs::write(p.join("device/model"), "SD Card\n").unwrap();
            std::fs::create_dir_all(d.join("block")).unwrap();
            std::os::unix::fs::symlink(&p, d.join("block").join(name)).unwrap();
        }
        let l = usb_disks(&d.join("block"), Some("sdz"));
        let names: Vec<_> = l.iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["sda", "sdd"]);
        assert_eq!(l[0]["big_enough"], true);
        assert_eq!(l[1]["big_enough"], false);
        assert!(usb_disks(&d.join("block"), Some("sda")).len() == 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
