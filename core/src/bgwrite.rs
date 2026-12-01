//! Scritture di file "di servizio" (traccia, impostazioni del nodo LoRa) in un processo a parte:
//! chi le chiede non aspetta mai il disco e non tiene blocchi mentre il disco lavora. Per ogni
//! file vale l'ultima versione chiesta; ogni scrittura è temporaneo + rinomina (mai a metà).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, Once};
use std::time::{Duration, Instant};

/// Dopo un errore, lo stesso file si riprova fra questo tempo (gli altri file no).
const RETRY: Duration = Duration::from_secs(5);

/// Ultima versione in attesa di un file, con il momento da cui riprovarla dopo un errore.
struct Entry {
    body: Vec<u8>,
    not_before: Option<Instant>,
}

/// Per ogni file solo l'ultima versione in attesa: la memoria resta limitata anche con il disco
/// fermo. Il blocco si tiene solo per inserire o prendere, mai durante la scrittura.
static PENDING: Mutex<Option<HashMap<PathBuf, Entry>>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static START: Once = Once::new();
/// ultimo errore per file (per non ripeterlo nel registro)
static ERRORS: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

fn pending() -> std::sync::MutexGuard<'static, Option<HashMap<PathBuf, Entry>>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Chiede di scrivere `body` in `path` (senza aspettare). Una versione nuova si scrive subito,
/// anche se la precedente dello stesso file era in attesa dopo un errore.
pub fn write(path: PathBuf, body: Vec<u8>) {
    START.call_once(|| {
        std::thread::Builder::new()
            .name("scritture".into())
            .spawn(run)
            .expect("processo delle scritture");
    });
    pending().get_or_insert_with(HashMap::new).insert(
        path,
        Entry {
            body,
            not_before: None,
        },
    );
    WAKE.notify_one();
}

/// Prende i file pronti; se non ce ne sono aspetta (al più fino al primo nuovo tentativo).
/// Le richieste si controllano sempre prima di aspettare: nessun avviso va perso.
fn take_ready() -> Vec<(PathBuf, Vec<u8>)> {
    let mut g = pending();
    loop {
        let now = Instant::now();
        let m = g.get_or_insert_with(HashMap::new);
        let ready: Vec<PathBuf> = m
            .iter()
            .filter(|(_, e)| e.not_before.is_none_or(|t| t <= now))
            .map(|(p, _)| p.clone())
            .collect();
        if !ready.is_empty() {
            return ready
                .into_iter()
                .filter_map(|p| m.remove(&p).map(|e| (p, e.body)))
                .collect();
        }
        let next = m.values().filter_map(|e| e.not_before).min();
        g = match next {
            Some(t) => {
                WAKE.wait_timeout(g, t.saturating_duration_since(now))
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
            None => WAKE.wait(g).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

fn run() {
    loop {
        for (p, b) in take_ready() {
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
                // si rimette con il suo tempo di attesa, se nel frattempo non ne è arrivata
                // una più nuova (che si scrive subito)
                pending()
                    .get_or_insert_with(HashMap::new)
                    .entry(p)
                    .or_insert(Entry {
                        body: b,
                        not_before: Some(Instant::now() + RETRY),
                    });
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

    #[test]
    fn a_failing_file_does_not_delay_the_others() {
        let d = std::env::temp_dir().join(format!("nc-bg3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let bad = d.join("manca").join("z.json"); // la cartella non c'è: non riesce mai
        super::write(bad.clone(), b"no".to_vec());
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::create_dir_all(&d).unwrap();
        let ok = d.join("w.json");
        // mentre il file guasto aspetta il suo nuovo tentativo, gli altri si scrivono subito
        super::write(ok.clone(), b"si".to_vec());
        for _ in 0..100 {
            if std::fs::read(&ok).ok().as_deref() == Some(b"si") {
                // e una versione nuova del file guasto si riprova subito
                std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
                super::write(bad.clone(), b"ora".to_vec());
                for _ in 0..100 {
                    if std::fs::read(&bad).ok().as_deref() == Some(b"ora") {
                        let _ = std::fs::remove_dir_all(&d);
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("versione nuova non scritta subito");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("file sano in ritardo per colpa di quello guasto");
    }
}
