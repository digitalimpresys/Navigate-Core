//! Bus dati: ultimo valore di ogni percorso, priorità delle sorgenti,
//! valori derivati e diffusione delle variazioni ai client WebSocket.

use crate::derived;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Un dato più vecchio di così è "scaduto": non va nell'istantanea iniziale
/// e lascia il posto a una sorgente di priorità inferiore.
pub const FRESH_MS: u64 = 5_000;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Chi scrive sul bus. Priorità: numero più basso = sorgente preferita.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: Arc<str>,
    pub priority: u8,
}

impl Source {
    pub fn new(name: &str, priority: u8) -> Self {
        Self {
            name: name.into(),
            priority,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub value: Value,
    pub ts: u64,
    pub src: Arc<str>,
    pub priority: u8,
}

/// Variazioni accettate in un colpo solo, inviate ai client.
#[derive(Debug)]
pub struct Delta {
    pub values: Vec<(String, Value)>,
}

pub struct Bus {
    state: Mutex<HashMap<String, Entry>>,
    /// ultimo valore scartato per priorità, per percorso (la prova di rotta guarda il GPS vero)
    outranked: Mutex<HashMap<String, Entry>>,
    tx: broadcast::Sender<Arc<Delta>>,
    derived: Source,
    pub settings: derived::Settings,
}

impl Bus {
    pub fn new(settings: derived::Settings) -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self {
            state: Mutex::new(HashMap::new()),
            outranked: Mutex::new(HashMap::new()),
            tx,
            derived: Source::new("derived", u8::MAX),
            settings,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Delta>> {
        self.tx.subscribe()
    }

    /// Pubblica gli aggiornamenti di una sorgente. Restituisce quanti sono stati accettati.
    pub fn publish<P: AsRef<str>>(
        &self,
        src: &Source,
        updates: impl IntoIterator<Item = (P, Value)>,
    ) -> usize {
        let now = now_ms();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut accepted: Vec<(String, Value)> = Vec::new();
        let mut lost: Vec<(String, Entry)> = Vec::new();
        for (path, value) in updates {
            let path = path.as_ref();
            if !accept(state.get(path), src, now) {
                lost.push((
                    path.to_string(),
                    Entry {
                        value,
                        ts: now,
                        src: src.name.clone(),
                        priority: src.priority,
                    },
                ));
                continue;
            }
            {
                state.insert(
                    path.to_string(),
                    Entry {
                        value: value.clone(),
                        ts: now,
                        src: src.name.clone(),
                        priority: src.priority,
                    },
                );
                accepted.push((path.to_string(), value));
            }
        }
        if !lost.is_empty() {
            self.outranked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(lost);
        }
        let n = accepted.len();
        if n == 0 {
            return 0;
        }

        // Valori derivati (vento reale, profondità con offset, ...): hanno la
        // priorità più bassa, quindi un sensore che li fornisce già vince.
        let changed: Vec<&str> = accepted.iter().map(|(p, _)| p.as_str()).collect();
        let view = View { state: &state, now };
        let extra = derived::compute(&changed, &view, &self.settings);
        for (path, value) in extra {
            if accept(state.get(path), &self.derived, now) {
                state.insert(
                    path.to_string(),
                    Entry {
                        value: value.clone(),
                        ts: now,
                        src: self.derived.name.clone(),
                        priority: u8::MAX,
                    },
                );
                accepted.push((path.to_string(), value));
            }
        }
        drop(state);
        let _ = self.tx.send(Arc::new(Delta { values: accepted }));
        n
    }

    /// Ultimo valore di `path` scartato perché c'era una sorgente preferita.
    pub fn outranked(&self, path: &str) -> Option<Entry> {
        self.outranked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
    }

    /// Toglie i valori scritti da una sorgente (la simulazione spenta): il primo valore vero che
    /// arriva li sostituisce subito, senza aspettare che scadano.
    pub fn release(&self, src: &str) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, e| &*e.src != src);
    }

    /// Valori ancora freschi, filtrati per sottoscrizione.
    pub fn snapshot(&self, filter: impl Fn(&str) -> bool) -> serde_json::Map<String, Value> {
        let now = now_ms();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(p, e)| now.saturating_sub(e.ts) <= FRESH_MS && filter(p))
            .map(|(p, e)| (p.clone(), e.value.clone()))
            .collect()
    }

    /// Un valore con sorgente e ora, anche se scaduto.
    pub fn get(&self, path: &str) -> Option<Entry> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
    }

    /// Elenco completo con età e sorgente (per diagnostica).
    pub fn dump(&self) -> Vec<(String, Entry)> {
        let mut v: Vec<_> = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(p, e)| (p.clone(), e.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

fn accept(current: Option<&Entry>, src: &Source, now: u64) -> bool {
    match current {
        None => true,
        Some(e) => {
            e.src == src.name || src.priority < e.priority || now.saturating_sub(e.ts) > FRESH_MS
        }
    }
}

/// Lettura dello stato riservata ai calcoli derivati.
pub struct View<'a> {
    state: &'a HashMap<String, Entry>,
    now: u64,
}

impl View<'_> {
    /// Valore numerico se ancora fresco.
    pub fn num(&self, path: &str) -> Option<f64> {
        self.fresh(path).and_then(Value::as_f64)
    }

    pub fn fresh(&self, path: &str) -> Option<&Value> {
        self.state
            .get(path)
            .filter(|e| self.now.saturating_sub(e.ts) <= FRESH_MS)
            .map(|e| &e.value)
    }

    /// Il valore viene da una sorgente reale (non calcolato da noi)?
    pub fn is_from_sensor(&self, path: &str) -> bool {
        self.state
            .get(path)
            .is_some_and(|e| e.priority != u8::MAX && self.now.saturating_sub(e.ts) <= FRESH_MS)
    }

    pub fn now(&self) -> u64 {
        self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn priority_and_takeover() {
        let bus = Bus::new(Default::default());
        let gps = Source::new("gps", 1);
        let sim = Source::new("sim", 200);
        assert_eq!(bus.publish(&sim, [("nav.sog", json!(1.0))]), 1);
        assert_eq!(bus.publish(&gps, [("nav.sog", json!(2.0))]), 1);
        // il simulatore non sovrascrive un GPS fresco
        assert_eq!(bus.publish(&sim, [("nav.sog", json!(3.0))]), 0);
        assert_eq!(bus.snapshot(|_| true)["nav.sog"], json!(2.0));
        // ...ma subentra se il GPS tace
        bus.state.lock().unwrap().get_mut("nav.sog").unwrap().ts -= FRESH_MS + 1;
        assert_eq!(bus.publish(&sim, [("nav.sog", json!(3.0))]), 1);
    }
}
