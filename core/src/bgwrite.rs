//! Scritture di file "di servizio" (traccia, impostazioni del nodo LoRa) in un processo a parte:
//! chi le chiede non aspetta mai il disco e non tiene blocchi mentre il disco lavora. Per ogni
//! file vale l'ultima versione chiesta; ogni scrittura è temporaneo + rinomina (mai a metà).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

static TX: OnceLock<Sender<(PathBuf, Vec<u8>)>> = OnceLock::new();

/// Chiede di scrivere `body` in `path` (senza aspettare).
pub fn write(path: PathBuf, body: Vec<u8>) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<(PathBuf, Vec<u8>)>();
        std::thread::Builder::new()
            .name("scritture".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Si prende tutto ciò che è arrivato: per ogni file solo l'ultima versione.
                    let mut todo: HashMap<PathBuf, Vec<u8>> = HashMap::new();
                    todo.insert(first.0, first.1);
                    while let Ok((p, b)) = rx.try_recv() {
                        todo.insert(p, b);
                    }
                    for (p, b) in todo {
                        let tmp = p.with_extension("tmp");
                        let r = std::fs::write(&tmp, b).and_then(|_| std::fs::rename(&tmp, &p));
                        if let Err(e) = r {
                            tracing::warn!("{}: {e}", p.display());
                        }
                    }
                }
            })
            .expect("processo delle scritture");
        tx
    });
    let _ = tx.send((path, body));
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
}
