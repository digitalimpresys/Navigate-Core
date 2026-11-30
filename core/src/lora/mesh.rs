//! Mesh: copie già viste e ritrasmissioni in attesa, come in `traffic_packet.h`.

use super::rng::Rng;
use std::collections::HashMap;

const SEEN_SIZE: usize = 24;
const SEEN_EXPIRE_S: f64 = 60.0;
pub const RELAY_MIN_S: f64 = 0.3;
pub const RELAY_MAX_S: f64 = 1.5;
/// Tiene separati i numeri della chat da quelli delle posizioni nella tabella delle copie viste.
pub const MSG_DEDUP_MARK: u32 = 0x4D53_4721;

/// Una riga per id con l'ultimo numero: un pacchetto è "visto" se il suo numero è quello o uno dei 15 prima.
#[derive(Default)]
pub struct SeenTable {
    rows: HashMap<u32, (u8, f64)>,
}

impl SeenTable {
    pub fn already_seen(&mut self, id: u32, seq: u8, now: f64) -> bool {
        if let Some(&(s, t)) = self.rows.get(&id)
            && now - t < SEEN_EXPIRE_S
            && s.wrapping_sub(seq) < 16
        {
            return true;
        }
        if !self.rows.contains_key(&id) && self.rows.len() >= SEEN_SIZE {
            let oldest = self
                .rows
                .iter()
                .min_by(|a, b| a.1.1.total_cmp(&b.1.1))
                .map(|(k, _)| *k);
            if let Some(k) = oldest {
                self.rows.remove(&k);
            }
        }
        self.rows.insert(id, (seq, now));
        false
    }
}

/// Pacchetti di altri nodi in attesa di essere ritrasmessi, ognuno dopo un ritardo casuale.
pub struct RelayQueue {
    size: usize,
    items: Vec<(f64, u32, u8, Vec<u8>)>,
}

impl RelayQueue {
    pub fn new(size: usize) -> Self {
        Self {
            size,
            items: Vec::new(),
        }
    }

    pub fn add(&mut self, id: u32, seq: u8, data: Vec<u8>, now: f64, rng: &mut Rng) -> bool {
        if self.items.len() >= self.size {
            return false;
        }
        self.items
            .push((now + rng.uniform(RELAY_MIN_S, RELAY_MAX_S), id, seq, data));
        true
    }

    pub fn cancel(&mut self, id: u32, seq: u8) {
        self.items.retain(|i| !(i.1 == id && i.2 == seq));
    }

    pub fn next_due(&mut self, now: f64) -> Option<Vec<u8>> {
        let i = self.items.iter().position(|i| now >= i.0)?;
        Some(self.items.remove(i).3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen() {
        let mut s = SeenTable::default();
        assert!(!s.already_seen(1, 10, 0.0));
        assert!(s.already_seen(1, 10, 1.0));
        assert!(s.already_seen(1, 0, 1.0)); // uno dei 15 prima
        assert!(!s.already_seen(1, 11, 1.0));
        assert!(!s.already_seen(1, 11, 100.0)); // scaduto
    }
}
