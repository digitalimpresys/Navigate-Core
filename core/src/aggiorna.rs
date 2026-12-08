//! Setup → Sistema → Aggiornamenti (fase 7). Il core non installa niente da sé (gira senza
//! privilegi): scrive una richiesta in `<cartella runtime>/aggiorna-richiesta`, systemd la vede
//! (navigate-aggiorna.path) e lancia `navigate-aggiorna` come root, che scarica, controlla,
//! cambia versione e torna indietro se la nuova non parte. Lo stato lo legge da
//! /var/lib/navigate-app/stato.json, scritto dallo script.

use axum::extract::Json as JsonIn;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const APP_DIR: &str = "/var/lib/navigate-app";
const UPDATER: &str = "/usr/local/sbin/navigate-aggiorna";
const PREFIX: &str = "/opt/navigate-core";

fn request_file() -> PathBuf {
    std::env::var_os("RUNTIME_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("aggiorna-richiesta")
}

fn read_json(p: &Path) -> Value {
    std::fs::read(p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// Nome di ramo o versione accettabile (finisce in un URL e in una riga di comando).
fn valid_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && !s.starts_with('-')
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
}

async fn status() -> Json<Value> {
    let version = std::fs::read_to_string(Path::new(PREFIX).join("VERSION"))
        .map(|s| s.trim().to_string())
        .ok()
        .or_else(|| {
            read_json(&Path::new(PREFIX).join("ui/version.json"))
                .get("commit")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let previous = std::fs::read_link(Path::new(APP_DIR).join("precedente"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    Json(json!({
        "available": Path::new(UPDATER).exists(),
        // In Docker non c'è navigate-aggiorna: la pagina spiega come si aggiorna l'immagine.
        "docker": Path::new("/.dockerenv").exists(),
        // I pacchetti pronti sono solo arm64: su x86 il tasto Installa non può funzionare.
        "packages": std::env::consts::ARCH == "aarch64",
        "version": version,
        "previous": previous,
        "channel": std::fs::read_to_string(Path::new(APP_DIR).join("canale"))
            .ok()
            .map(|s| s.trim().trim_start_matches("navigate-").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "main".into()),
        "pending": request_file().exists(),
        "state": read_json(&Path::new(APP_DIR).join("stato.json")),
    }))
}

/// { "action": "check" | "install" | "back", "branch"?: "main" }  — solo amministratore.
async fn request(headers: HeaderMap, JsonIn(body): JsonIn<Value>) -> Response {
    if !crate::setup::allowed(&headers) {
        return crate::setup::denied();
    }
    let action = match body.get("action").and_then(Value::as_str) {
        Some("check") => "controlla",
        Some("install") => "installa",
        Some("back") => "indietro",
        _ => return bad("azione sconosciuta"),
    };
    // Senza ramo si usa il canale salvato sul Pi (l'ultimo scelto con --ramo, all'inizio main).
    let branch = body.get("branch").and_then(Value::as_str).unwrap_or("");
    if !branch.is_empty() && !valid_ref(branch) {
        return bad("nome del ramo non valido");
    }
    if !Path::new(UPDATER).exists() {
        return bad("aggiornamenti non installati su questo sistema (lancia install.sh)");
    }
    let f = request_file();
    if f.exists() {
        return bad("c'è già una richiesta in corso");
    }
    let tmp = f.with_extension("tmp");
    let r = std::fs::write(
        &tmp,
        format!("{action} {branch}").trim_end().to_string() + "\n",
    )
    .and_then(|_| std::fs::rename(&tmp, &f));
    match r {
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
    Router::new().route("/api/v1/system/update", get(status).post(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomi_di_ramo() {
        assert!(valid_ref("main"));
        assert!(valid_ref("claude/project-thread-1hwqu6"));
        assert!(valid_ref("v0.2.0"));
        assert!(!valid_ref(""));
        assert!(!valid_ref("--file"));
        assert!(!valid_ref("a b"));
        assert!(!valid_ref("../x"));
        assert!(!valid_ref("x;rm"));
    }
}
