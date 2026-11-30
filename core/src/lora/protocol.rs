//! Pacchetti LoRa NavPlotter/Navigate, come `traffic_packet.h` e `nav_messages.h`
//! dei firmware (Navplotter-Linux, docs/PROTOCOL.md §2 e §4). Interi little-endian.

pub const MESH_TTL: u8 = 2;
pub const NAME_LEN: usize = 12; // 11 caratteri + terminatore
pub const MSG_TEXT_LEN: usize = 64; // 63 caratteri + terminatore
pub const POS_LEN: usize = 34;
pub const MSG_HEADER_LEN: usize = 27;

pub const FLAG_SIMULATED: u8 = 0x01;
const TYPE_SHIFT: u8 = 1;
const TYPE_MASK: u8 = 0x03;
const SLEEP_SHIFT: u8 = 3;
const SLEEP_MASK: u8 = 0x07;
const SLEEP_MINUTES: [u32; 8] = [0, 1, 2, 5, 10, 15, 30, 60];
pub const NODE_BOAT: u8 = 0;
pub const NODE_OBJECT: u8 = 2;

pub const MSG_TEXT: u8 = 0;
pub const MSG_RECEIVED: u8 = 1;
pub const MSG_READ: u8 = 2;

/// Un nome arrivato via radio: fino al terminatore, solo caratteri stampabili, come fanno i nodi.
pub fn clean_name(raw: &[u8]) -> String {
    let end = raw
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(raw.len())
        .min(NAME_LEN - 1);
    raw[..end]
        .iter()
        .map(|&b| {
            let c = b as char;
            if (' '..='~').contains(&c) && !"\"\\<>&".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// In un messaggio viaggiano solo caratteri stampabili semplici.
pub fn clean_text(text: &str) -> String {
    text.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

fn name_bytes(name: &str) -> [u8; NAME_LEN] {
    let mut out = [0u8; NAME_LEN];
    for (i, c) in name.chars().take(NAME_LEN - 1).enumerate() {
        out[i] = if c.is_ascii() { c as u8 } else { b'?' };
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Position {
    pub ttl: u8,
    pub id: u32,
    pub seq: u8,
    pub flags: u8,
    pub lat: f64,
    pub lon: f64,
    /// gradi
    pub cog: f64,
    /// nodi
    pub sog: f64,
    pub name: String,
}

impl Position {
    pub fn node_type(&self) -> u8 {
        let t = (self.flags >> TYPE_SHIFT) & TYPE_MASK;
        if t <= NODE_OBJECT { t } else { NODE_BOAT }
    }

    pub fn sleep_minutes(&self) -> u32 {
        SLEEP_MINUTES[((self.flags >> SLEEP_SHIFT) & SLEEP_MASK) as usize]
    }

    pub fn flags_for(node_type: u8, simulated: bool) -> u8 {
        ((node_type & TYPE_MASK) << TYPE_SHIFT) | if simulated { FLAG_SIMULATED } else { 0 }
    }

    pub fn pack(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(POS_LEN);
        b.extend_from_slice(b"NP");
        b.push(1);
        b.push(self.ttl);
        b.extend_from_slice(&self.id.to_le_bytes());
        b.push(self.seq);
        b.push(self.flags);
        b.extend_from_slice(&((self.lat * 1e7).round() as i32).to_le_bytes());
        b.extend_from_slice(&((self.lon * 1e7).round() as i32).to_le_bytes());
        b.extend_from_slice(
            &(((self.cog * 10.0).round() as i64).rem_euclid(3600) as u16).to_le_bytes(),
        );
        b.extend_from_slice(&((self.sog * 100.0).round().clamp(0.0, 65535.0) as u16).to_le_bytes());
        b.extend_from_slice(&name_bytes(&self.name));
        b
    }

    /// Un pacchetto posizione, o None: 34 byte, 'N','P', versione 1.
    pub fn unpack(d: &[u8]) -> Option<Self> {
        if d.len() != POS_LEN || &d[..2] != b"NP" || d[2] != 1 {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
        let u16_at = |i: usize| u16::from_le_bytes([d[i], d[i + 1]]);
        Some(Self {
            ttl: d[3],
            id: u32_at(4),
            seq: d[8],
            flags: d[9],
            lat: u32_at(10) as i32 as f64 / 1e7,
            lon: u32_at(14) as i32 as f64 / 1e7,
            cog: u16_at(18) as f64 / 10.0,
            sog: u16_at(20) as f64 / 100.0,
            name: clean_name(&d[22..34]),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub ttl: u8,
    pub id: u32,
    pub seq: u8,
    pub kind: u8,
    pub to: u32,
    pub reference: u8,
    pub name: String,
    pub text: String,
}

impl Message {
    pub fn pack(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(MSG_HEADER_LEN + MSG_TEXT_LEN);
        b.extend_from_slice(b"NM");
        b.push(1);
        b.push(self.ttl);
        b.extend_from_slice(&self.id.to_le_bytes());
        b.push(self.seq);
        b.push(self.kind);
        b.extend_from_slice(&self.to.to_le_bytes());
        b.push(self.reference);
        b.extend_from_slice(&name_bytes(&self.name));
        for c in self.text.chars().take(MSG_TEXT_LEN - 1) {
            b.push(if c.is_ascii() { c as u8 } else { b'?' });
        }
        b.push(0);
        b
    }

    /// Un pacchetto chat, o None: da 28 a 91 byte, 'N','M', versione 1.
    pub fn unpack(d: &[u8]) -> Option<Self> {
        if !(MSG_HEADER_LEN + 1..=MSG_HEADER_LEN + MSG_TEXT_LEN).contains(&d.len())
            || &d[..2] != b"NM"
            || d[2] != 1
        {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
        let body = &d[MSG_HEADER_LEN..];
        let end = body
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(body.len())
            .min(MSG_TEXT_LEN - 1);
        let text: String = body[..end].iter().map(|&b| b as char).collect();
        Some(Self {
            ttl: d[3],
            id: u32_at(4),
            seq: d[8],
            kind: d[9],
            to: u32_at(10),
            reference: d[14],
            name: clean_name(&d[15..27]),
            text: clean_text(&text),
        })
    }
}

/// Lo stesso pacchetto con un altro ttl (byte 3), per la ritrasmissione.
pub fn with_ttl(data: &[u8], ttl: u8) -> Vec<u8> {
    let mut v = data.to_vec();
    v[3] = ttl;
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    // Byte prodotti da Navplotter-Linux (protocol.py) con:
    // Position(2, 0xA7C94F1B, 7, 0x02, 45.4637, 12.1471, 123.4, 5.2, "Pippa").pack()
    const PY_POS: &str = "4e5001021b4fc9a70702c835191b18803d07d2040802506970706100000000000000";
    // Message(2, 0xA7C94F1B, 9, 0, 0, 33, "Pippa", "Ciao a tutti").pack()
    const PY_MSG: &str =
        "4e4d01021b4fc9a7090000000000215069707061000000000000004369616f206120747574746900";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn position_like_python() {
        let p = Position {
            ttl: 2,
            id: 0xA7C94F1B,
            seq: 7,
            flags: 0x02,
            lat: 45.4637,
            lon: 12.1471,
            cog: 123.4,
            sog: 5.2,
            name: "Pippa".into(),
        };
        assert_eq!(p.pack(), hex(PY_POS));
        let back = Position::unpack(&hex(PY_POS)).unwrap();
        assert_eq!(back.name, "Pippa");
        assert_eq!(back.node_type(), 1);
        assert!((back.lat - 45.4637).abs() < 1e-7 && (back.cog - 123.4).abs() < 1e-9);
    }

    #[test]
    fn message_like_python() {
        let m = Message {
            ttl: 2,
            id: 0xA7C94F1B,
            seq: 9,
            kind: MSG_TEXT,
            to: 0,
            reference: 33,
            name: "Pippa".into(),
            text: "Ciao a tutti".into(),
        };
        assert_eq!(m.pack(), hex(PY_MSG));
        assert_eq!(Message::unpack(&hex(PY_MSG)).unwrap(), m);
        assert!(Message::unpack(&hex(PY_POS)).is_none());
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name(b"A<b>\xff\0zz"), "A?b??");
        assert_eq!(clean_name(b"123456789012345"), "12345678901");
    }
}
