//! Messaggi brevi via LoRa, come `nav_messages.h` (Navplotter-Linux `chat.py`, docs/PROTOCOL.md §4).

use super::mesh::{MSG_DEDUP_MARK, RELAY_MAX_S, RELAY_MIN_S, SeenTable};
use super::protocol::{self as P, Message};
use super::rng::Rng;
use serde_json::{Value, json};

const RETRY_S: f64 = 7.0;
const TRIES: u32 = 4;
const KEEP: usize = 12;

pub const INCOMING: u8 = 0;
pub const PENDING: u8 = 1;
pub const SENT: u8 = 2;
pub const DELIVERED: u8 = 3;
pub const READ: u8 = 4;
pub const NO_ANSWER: u8 = 5;

pub const EVENT_NEW: u8 = 1;
pub const EVENT_STATUS: u8 = 2;

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub mine: bool,
    pub to_all: bool,
    pub peer: u32,
    pub peer_name: String,
    pub text: String,
    pub number: u8,
    pub status: u8,
    pub time: f64,
    pub unread: bool,
    pub tries: u32,
    pub next_try: f64,
}

pub struct Chat {
    pub messages: Vec<ChatMessage>,
    control: Vec<(f64, u8, u32, u8)>, // (quando, tipo, a, ref)
    relays: Vec<(f64, Vec<u8>)>,
    next_seq: u8,
    next_number: u8,
}

impl Chat {
    pub fn new(rng: &mut Rng) -> Self {
        Self {
            messages: Vec::new(),
            control: Vec::new(),
            relays: Vec::new(),
            next_seq: rng.byte(),
            next_number: rng.byte(),
        }
    }

    fn trim(&mut self) {
        if self.messages.len() > KEEP {
            self.messages.drain(..self.messages.len() - KEEP);
        }
    }

    fn packet(
        &mut self,
        me: u32,
        name: &str,
        kind: u8,
        to: u32,
        reference: u8,
        text: &str,
    ) -> Vec<u8> {
        let p = Message {
            ttl: P::MESH_TTL,
            id: me,
            seq: self.next_seq,
            kind,
            to,
            reference,
            name: name.into(),
            text: text.into(),
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        p.pack()
    }

    fn queue_control(&mut self, kind: u8, to: u32, reference: u8, delay: f64, now: f64) {
        if self.control.len() >= 6 {
            self.control.remove(0);
        }
        self.control.push((now + delay, kind, to, reference));
    }

    /// Scrive un messaggio a un nodo (to != 0) o a tutti (to == 0).
    pub fn send(&mut self, to: u32, to_name: &str, text: &str, now: f64) {
        self.messages.push(ChatMessage {
            mine: true,
            to_all: to == 0,
            peer: to,
            peer_name: to_name.chars().take(P::NAME_LEN - 1).collect(),
            text: P::clean_text(text)
                .chars()
                .take(P::MSG_TEXT_LEN - 1)
                .collect(),
            number: self.next_number,
            status: PENDING,
            time: now,
            unread: false,
            tries: 0,
            next_try: now,
        });
        self.next_number = self.next_number.wrapping_add(1);
        self.trim();
    }

    /// La radio è libera: il prossimo pacchetto chat da trasmettere, se c'è.
    pub fn next_packet(&mut self, me: u32, name: &str, now: f64, rng: &mut Rng) -> Option<Vec<u8>> {
        if let Some(i) = self.control.iter().position(|q| now >= q.0) {
            let (_, kind, to, r) = self.control.remove(i);
            return Some(self.packet(me, name, kind, to, r, ""));
        }
        let mut send = None;
        for m in self.messages.iter_mut() {
            if !m.mine || m.status != PENDING || now < m.next_try {
                continue;
            }
            if m.tries >= if m.to_all { 2 } else { TRIES } {
                m.status = if m.to_all { SENT } else { NO_ANSWER };
                continue;
            }
            m.tries += 1;
            m.next_try = now + RETRY_S + rng.uniform(0.0, 1.5);
            send = Some((m.peer, m.number, m.text.clone()));
            break;
        }
        if let Some((peer, number, text)) = send {
            return Some(self.packet(me, name, P::MSG_TEXT, peer, number, &text));
        }
        let i = self.relays.iter().position(|r| now >= r.0)?;
        Some(self.relays.remove(i).1)
    }

    /// Un pacchetto che inizia con 'N','M'. Restituisce i bit EVENT_*.
    pub fn receive(
        &mut self,
        me: u32,
        data: &[u8],
        seen: &mut SeenTable,
        now: f64,
        rng: &mut Rng,
    ) -> u8 {
        let Some(pkt) = Message::unpack(data) else {
            return 0;
        };
        if pkt.id == me {
            return 0;
        }
        let (for_me, for_all) = (pkt.to == me, pkt.to == 0);
        let mut events = 0;
        // Solo un testo indirizzato a noi si guarda due volte: chi lo manda può ripeterlo perché non ha la conferma.
        let already = seen.already_seen(pkt.id ^ MSG_DEDUP_MARK, pkt.seq, now);

        if pkt.kind == P::MSG_TEXT && (for_me || for_all) {
            let known = self
                .messages
                .iter()
                .rev()
                .find(|m| !m.mine && m.peer == pkt.id && m.number == pkt.reference)
                .map(|m| m.unread);
            match known {
                None => {
                    self.messages.push(ChatMessage {
                        mine: false,
                        to_all: for_all,
                        peer: pkt.id,
                        peer_name: pkt.name.clone(),
                        text: pkt.text.clone(),
                        number: pkt.reference,
                        status: INCOMING,
                        time: now,
                        unread: true,
                        tries: 0,
                        next_try: 0.0,
                    });
                    self.trim();
                    events |= EVENT_NEW;
                    if for_me {
                        self.queue_control(
                            P::MSG_RECEIVED,
                            pkt.id,
                            pkt.reference,
                            rng.uniform(0.2, 0.6),
                            now,
                        );
                    }
                }
                Some(unread) if for_me && !already => {
                    // Una ripetizione: la nostra conferma si è persa, la si ridice.
                    let kind = if unread { P::MSG_RECEIVED } else { P::MSG_READ };
                    self.queue_control(kind, pkt.id, pkt.reference, rng.uniform(0.2, 0.6), now);
                }
                _ => {}
            }
        } else if (pkt.kind == P::MSG_RECEIVED || pkt.kind == P::MSG_READ) && for_me {
            let status = if pkt.kind == P::MSG_READ {
                READ
            } else {
                DELIVERED
            };
            for m in self.messages.iter_mut() {
                if m.mine
                    && !m.to_all
                    && m.peer == pkt.id
                    && m.number == pkt.reference
                    && m.status != READ
                    && m.status != status
                {
                    m.status = status;
                    events |= EVENT_STATUS;
                }
            }
        }

        // Mesh: si passa avanti quello che non è solo per noi.
        if !already && !for_me && pkt.ttl > 0 && self.relays.len() < 3 {
            self.relays.push((
                now + rng.uniform(RELAY_MIN_S, RELAY_MAX_S),
                P::with_ttl(data, pkt.ttl - 1),
            ));
        }
        events
    }

    fn mark_read(&mut self, index: usize, now: f64) {
        let m = &mut self.messages[index];
        if m.mine || !m.unread {
            return;
        }
        m.unread = false;
        if m.to_all {
            return;
        }
        let (peer, number) = (m.peer, m.number);
        // Due volte, a qualche secondo di distanza: questa conferma non viene ripetuta su richiesta.
        self.queue_control(P::MSG_READ, peer, number, 0.1, now);
        self.queue_control(P::MSG_READ, peer, number, 4.0, now);
    }

    pub fn mark_conversation_read(&mut self, peer: u32, all: bool, now: f64) -> usize {
        let idx: Vec<usize> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.mine && m.unread && m.to_all == all && (all || m.peer == peer))
            .map(|(i, _)| i)
            .collect();
        for &i in &idx {
            self.mark_read(i, now);
        }
        idx.len()
    }

    /// Cambia quando cambia qualcosa nell'elenco: la web app chiede l'elenco solo allora.
    pub fn stamp(&self) -> u32 {
        let mut h = self.messages.len() as u32;
        for m in &self.messages {
            h = h
                .wrapping_mul(31)
                .wrapping_add(m.number as u32 * 7 + m.status as u32 * 3 + m.tries + m.unread as u32)
                .wrapping_add(m.peer);
        }
        h
    }

    pub fn to_json(&self, now: f64) -> Value {
        json!({
            "stamp": self.stamp(),
            "messages": self.messages.iter().map(|m| json!({
                "mine": m.mine, "all": m.to_all, "peer": format!("{:08X}", m.peer), "status": m.status,
                "unread": m.unread, "age": (now - m.time) as i64, "name": m.peer_name, "text": m.text,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_message_round_trip() {
        let mut rng = Rng::new();
        let (a_id, b_id) = (0xAAAA_0001, 0xBBBB_0002);
        let (mut a, mut b) = (Chat::new(&mut rng), Chat::new(&mut rng));
        let (mut sa, mut sb) = (SeenTable::default(), SeenTable::default());
        a.send(b_id, "B", "ciao", 0.0);
        let pkt = a.next_packet(a_id, "A", 0.0, &mut rng).unwrap();
        assert_eq!(b.receive(b_id, &pkt, &mut sb, 0.0, &mut rng), EVENT_NEW);
        // B conferma "ricevuto" dopo 0,2-0,6 s
        assert!(b.next_packet(b_id, "B", 0.1, &mut rng).is_none());
        let ack = b.next_packet(b_id, "B", 1.0, &mut rng).unwrap();
        assert_eq!(a.receive(a_id, &ack, &mut sa, 1.0, &mut rng), EVENT_STATUS);
        assert_eq!(a.messages[0].status, DELIVERED);
        // B legge: "letto" due volte
        assert_eq!(b.mark_conversation_read(a_id, false, 2.0), 1);
        let read = b.next_packet(b_id, "B", 2.2, &mut rng).unwrap();
        a.receive(a_id, &read, &mut sa, 2.2, &mut rng);
        assert_eq!(a.messages[0].status, READ);
        assert_eq!(a.to_json(3.0)["messages"][0]["status"], 4);
    }

    #[test]
    fn broadcast_sent_twice_then_done() {
        let mut rng = Rng::new();
        let mut a = Chat::new(&mut rng);
        a.send(0, "", "a tutti", 0.0);
        assert!(a.next_packet(1, "A", 0.0, &mut rng).is_some());
        assert!(a.next_packet(1, "A", 9.0, &mut rng).is_some());
        assert!(a.next_packet(1, "A", 20.0, &mut rng).is_none());
        assert_eq!(a.messages[0].status, SENT);
    }
}
