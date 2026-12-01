//! Scritture di file "di servizio" (traccia, impostazioni del nodo LoRa) in un processo a parte:
//! chi le chiede non aspetta mai il disco e non tiene blocchi mentre il disco lavora. Per ogni
//! file vale l'ultima versione chiesta; ogni scrittura è temporaneo + rinomina (mai a metà).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, Once};
use std::time::Duration;

/// Per ogni file solo l'ultima versione in attesa: la memoria resta limitata anche con il disco
/// fermo. Il blocco si tiene solo per inserire o prendere, mai durante la scrittura.
static PENDING: Mutex<Option<HashMap<PathBuf, Vec<u8>>>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static START: Once = Once::new();
/// ultimo errore per file (per non ripeterlo nel registro)
static ERRORS: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

fn pending() -> std::sync::MutexGuard<'static, Option<HashMap<PathBuf, Vec<u8>>>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Chiede di scrivere `body` in `path` (senza aspettare).
pub fn write(path: PathBuf, body: Vec<u8>) {
    START.call_once(|| {
        std::thread::Builder::new()
            .name("scritture".into())
            .spawn(run)
            .expect("processo delle scritture");
    });
    pending()
        .get_or_insert_with(HashMap::new)
        .insert(path, body);
    WAKE.notify_one();
}

fn run() {
    let mut failed = false;
    loop {
        let todo: HashMap<PathBuf, Vec<u8>> = {
            let mut g = pending();
            while g.as_ref().is_none_or(|m| m.is_empty()) || failed {
                // dopo un errore si riprova fra 5 s (o subito se arriva una versione nuova)
                let (ng, t) = WAKE
                    .wait_timeout(g, Duration::from_secs(5))
                    .unwrap_or_else(|e| e.into_inner());
                g = ng;
                if failed && (t.timed_out() || g.as_ref().is_some_and(|m| !m.is_empty())) {
                    failed = false;
                }
            }
            g.take().unwrap_or_default()
        };
        for (p, b) in todo {
            let tmp = p.with_extension("tmp");
            let r = std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, &p));
            // Nel registro solo quando l'errore compare, cambia o finisce (non a ogni tentativo).
            let msg = r.as_ref().err().map(|e| e.to_string());
            let mut errs = ERRORS.lock().unwrap_or_else(|e| e.into_inner());
            let last = errs.get_or_insert_with(HashMap::new);
            if last.get(&p) != msg.as_ref() {
                match &msg {
                    Some(e) => tracing::warn!("{}: {e} (riprovo ogni 5 s)", p.display()),
                    None => tracing::info!("{}: di nuovo salvato", p.display()),
                }
                match &msg {
                    Some(e) => {
                        last.insert(p.clone(), e.clone());
                    }
                    None => {
                        last.remove(&p);
                    }
                }
            }
            drop(errs);
            if r.is_err() {
                failed = true;
                // si rimette, se nel frattempo non ne è arrivata una più nuova
                pending()
                    .get_or_insert_with(HashMap::new)
                    .entry(p)
                    .or_insert(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_in_background() {
        let d = std::env::temp_dir().join(format!("nc-bg-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("x.json");
        super::write(p.clone(), b"uno".to_vec());
        super::write(p.clone(), b"due".to_vec());
        for _ in 0..200 {
            if std::fs::read(&p).ok().as_deref() == Some(b"due") {
                let _ = std::fs::remove_dir_all(&d);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("non scritto");
    }

    #[test]
    fn retries_after_an_error() {
        let d = std::env::temp_dir().join(format!("nc-bg2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let p = d.join("y.json");
        super::write(p.clone(), b"tre".to_vec()); // la cartella non c'è: non riesce
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::create_dir_all(&d).unwrap();
        for _ in 0..800 {
            if std::fs::read(&p).ok().as_deref() == Some(b"tre") {
                let _ = std::fs::remove_dir_all(&d);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("non riprovato");
    }
}
