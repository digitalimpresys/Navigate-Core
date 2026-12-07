//! Bluetooth: lettura degli apparecchi Victron ("Instant Readout").
//!
//! I caricabatterie Blue Smart IP22, i DC-DC Orion-Tr Smart e i regolatori SmartSolar mandano
//! ogni secondo circa un annuncio Bluetooth con i loro valori, cifrato con una chiave che si legge
//! in VictronConnect (Impostazioni → Info prodotto → "Dati istantanei": mostra la chiave). Il core
//! li ascolta tramite BlueZ (D-Bus di sistema), senza collegarsi agli apparecchi: lo stesso
//! caricabatterie resta usabile da VictronConnect sul telefono.
//!
//! L'ascolto parte solo se c'è almeno una chiave salvata nel Setup, oppure per qualche minuto
//! quando l'amministratore chiede di cercare gli apparecchi: la radio del Raspberry è la stessa
//! del Wi-Fi a cui è collegato il tablet, meglio non tenerla occupata senza motivo.
//!
//! Sul bus: `elec.ble.<mac>.<valore>` (mac in minuscolo senza ":"), per esempio
//! `elec.ble.c0a1b2c3d4e5.v1` = tensione dell'uscita 1 del caricabatterie.
//!
//! Formato preso dalla documentazione Victron "Extra manufacturer data" e dalla libreria
//! victron-ble (anche i vettori di prova dei test vengono da lì).

use crate::bus::{Bus, Source};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Codice costruttore Bluetooth di Victron Energy.
pub const VICTRON: u16 = 0x02E1;
/// Quanto dura una ricerca chiesta dal Setup.
const SEARCH: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------- decodifica Victron

/// Che cosa annuncia l'apparecchio (byte 4 dell'annuncio).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Solar,
    DcDc,
    AcCharger,
    /// tester batteria BM6 (si collega e chiede i dati)
    Bm6,
    /// BMS delle batterie LiTime / Redodo (si collega e chiede i dati)
    LiTime,
    Other(u8),
}

impl Kind {
    fn from(b: u8) -> Self {
        match b {
            0x01 => Kind::Solar,
            0x04 => Kind::DcDc,
            0x08 => Kind::AcCharger,
            x => Kind::Other(x),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Solar => "solar",
            Kind::DcDc => "dcdc",
            Kind::AcCharger => "ac",
            Kind::Bm6 => "bm6",
            Kind::LiTime => "litime",
            Kind::Other(_) => "other",
        }
    }
}

/// Intestazione in chiaro dell'annuncio (dopo il codice costruttore).
#[derive(Debug, PartialEq)]
pub struct Header {
    pub model: u16,
    pub kind: Kind,
}

pub fn header(d: &[u8]) -> Option<Header> {
    // 0x10 = "product advertisement": gli altri tipi non portano dati istantanei
    if d.len() < 9 || d[0] != 0x10 {
        return None;
    }
    Some(Header {
        model: u16::from_le_bytes([d[2], d[3]]),
        kind: Kind::from(d[4]),
    })
}

#[derive(Debug, PartialEq)]
pub enum DecryptError {
    Short,
    /// il primo byte cifrato non coincide con la chiave: chiave sbagliata o cambiata
    WrongKey,
}

/// Decifra la parte dati (AES-128 in modalità CTR, contatore = IV a 16 bit in little endian).
pub fn decrypt(d: &[u8], key: &[u8; 16]) -> Result<Vec<u8>, DecryptError> {
    use aes::cipher::{KeyIvInit, StreamCipher};
    if d.len() < 9 {
        return Err(DecryptError::Short);
    }
    if d[7] != key[0] {
        return Err(DecryptError::WrongKey);
    }
    let mut iv = [0u8; 16];
    iv[0] = d[5];
    iv[1] = d[6];
    let mut buf = d[8..].to_vec();
    let mut c = ctr::Ctr128LE::<aes::Aes128>::new(key.into(), &iv.into());
    c.apply_keystream(&mut buf);
    // i campi si leggono come se il blocco fosse completo
    buf.resize(16.max(buf.len()), 0);
    Ok(buf)
}

/// Legge campi impacchettati a bit, dal bit meno significativo in su.
struct Bits<'a> {
    d: &'a [u8],
    i: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: usize) -> u32 {
        let mut v = 0u32;
        for k in 0..n {
            let byte = self.d.get(self.i >> 3).copied().unwrap_or(0);
            v |= (((byte >> (self.i & 7)) & 1) as u32) << k;
            self.i += 1;
        }
        v
    }
    fn s(&mut self, n: usize) -> i32 {
        let v = self.u(n) as i64;
        (if v & (1 << (n - 1)) != 0 {
            v - (1 << n)
        } else {
            v
        }) as i32
    }
}

/// Valore numerico, assente se l'apparecchio manda il codice "non disponibile".
fn num(raw: i64, na: i64, scale: f64) -> Option<f64> {
    (raw != na).then(|| (raw as f64 * scale * 1000.0).round() / 1000.0)
}

/// Valori letti da un annuncio decifrato, con i nomi usati sul bus.
pub fn parse(kind: Kind, p: &[u8]) -> Vec<(&'static str, f64)> {
    let mut b = Bits { d: p, i: 0 };
    let mut out: Vec<(&'static str, Option<f64>)> = Vec::new();
    let state = b.u(8) as i64;
    let error = b.u(8) as i64;
    out.push(("state", num(state, 0xFF, 1.0)));
    out.push(("error", num(error, 0xFF, 1.0)));
    match kind {
        Kind::Solar => {
            out.push(("v", num(b.s(16) as i64, 0x7FFF, 0.01)));
            out.push(("i", num(b.s(16) as i64, 0x7FFF, 0.1)));
            out.push(("yieldWh", num(b.u(16) as i64, 0xFFFF, 10.0)));
            out.push(("pvW", num(b.u(16) as i64, 0xFFFF, 1.0)));
            out.push(("loadI", num(b.u(9) as i64, 0x1FF, 0.1)));
        }
        Kind::DcDc => {
            out.push(("vin", num(b.u(16) as i64, 0xFFFF, 0.01)));
            out.push(("vout", num(b.s(16) as i64, 0x7FFF, 0.01)));
            out.push(("offReason", Some(b.u(32) as f64)));
        }
        Kind::AcCharger => {
            for (vk, ik) in [("v1", "i1"), ("v2", "i2"), ("v3", "i3")] {
                out.push((vk, num(b.u(13) as i64, 0x1FFF, 0.01)));
                out.push((ik, num(b.u(11) as i64, 0x7FF, 0.1)));
            }
            out.push(("temp", num(b.u(7) as i64, 0x7F, 1.0).map(|t| t - 40.0)));
            out.push(("acI", num(b.u(9) as i64, 0x1FF, 0.1)));
        }
        Kind::Bm6 | Kind::LiTime | Kind::Other(_) => {}
    }
    out.into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
}

/// Nome dei modelli che ci interessano (gli altri si riconoscono dal nome Bluetooth).
pub fn model_name(id: u16) -> Option<&'static str> {
    Some(match id {
        0xA324 => "Blue Smart IP22 12|30 (1)",
        0xA325 => "Blue Smart IP22 12|30 (3)",
        0xA330 => "Blue Smart IP22 12/30 (1)",
        0xA331 => "Blue Smart IP22 12/30 (3)",
        0xA3C8 => "Orion Smart 12/12-30",
        0xA3D0 => "Orion Smart 12/12-30 Buck-Boost",
        0xA057 => "SmartSolar MPPT 100/50",
        _ => return None,
    })
}

pub fn parse_key(hex_key: &str) -> Option<[u8; 16]> {
    let v = hex::decode(hex_key.trim()).ok()?;
    v.try_into().ok()
}

/// "C0:A1:..." → "c0a1..." (come compare nei percorsi del bus).
pub fn mac_id(mac: &str) -> String {
    mac.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

// ---------------------------------------------------------------- apparecchi visti

#[derive(Clone)]
struct Seen {
    mac: String,
    name: String,
    rssi: Option<i16>,
    model: u16,
    kind: Kind,
    last: Instant,
    /// "ok", "nokey" (nessuna chiave salvata), "wrongkey"
    key: &'static str,
    values: Vec<(&'static str, f64)>,
    /// tester e BMS: perché l'ultima lettura non è riuscita
    error: Option<String>,
}

struct Shared {
    seen: HashMap<String, Seen>,
    search_until: Option<Instant>,
    /// motivo per cui l'ascolto non va (nessun adattatore, permessi...)
    problem: Option<String>,
    listening: bool,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let mut g = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(|| Shared {
        seen: HashMap::new(),
        search_until: None,
        problem: None,
        listening: false,
    }))
}

fn wanted() -> bool {
    crate::hardware::power_allowed()
        && (!crate::setup::victron_keys().is_empty()
            || !crate::setup::ble_targets().is_empty()
            || with(|s| s.search_until.is_some_and(|t| t > Instant::now())))
}

/// Un annuncio Victron ricevuto: decifra, pubblica sul bus e aggiorna l'elenco.
fn handle(bus: &Bus, src: &Source, mac: &str, name: &str, rssi: Option<i16>, d: &[u8]) {
    let Some(h) = header(d) else { return };
    let id = mac_id(mac);
    let keys = crate::setup::victron_keys();
    let (key, values) = match keys.get(&id) {
        None => ("nokey", Vec::new()),
        Some(k) => match decrypt(d, k) {
            Ok(p) => ("ok", parse(h.kind, &p)),
            Err(_) => ("wrongkey", Vec::new()),
        },
    };
    if !values.is_empty() {
        bus.publish(
            src,
            values
                .iter()
                .map(|(k, v)| (format!("elec.ble.{id}.{k}"), json!(v))),
        );
    }
    with(|s| {
        let e = s.seen.entry(id.clone()).or_insert_with(|| Seen {
            mac: mac.to_uppercase(),
            name: String::new(),
            rssi: None,
            model: h.model,
            kind: h.kind,
            last: Instant::now(),
            key,
            values: Vec::new(),
            error: None,
        });
        if !name.is_empty() {
            e.name = name.to_string();
        }
        if rssi.is_some() {
            e.rssi = rssi;
        }
        e.model = h.model;
        e.kind = h.kind;
        e.last = Instant::now();
        e.key = key;
        if key == "ok" || key == "nokey" {
            e.values = values;
        }
    });
}

/// Elenco per il Setup: apparecchi Victron visti negli ultimi 10 minuti (le chiavi mai).
pub fn status() -> Value {
    let keys = crate::setup::victron_keys();
    with(|s| {
        let now = Instant::now();
        s.seen
            .retain(|_, e| now.duration_since(e.last) < Duration::from_secs(600));
        let mut list: Vec<&Seen> = s.seen.values().collect();
        list.sort_by(|a, b| a.mac.cmp(&b.mac));
        let devices: Vec<Value> = list
            .iter()
            .map(|e| {
                let id = mac_id(&e.mac);
                json!({
                    "mac": e.mac,
                    "id": id,
                    "name": e.name,
                    "rssi": e.rssi,
                    "model": format!("{:04X}", e.model),
                    "modelName": model_name(e.model),
                    "kind": e.kind.label(),
                    "ageS": now.duration_since(e.last).as_secs(),
                    "key": match e.kind {
                        Kind::Bm6 | Kind::LiTime => e.key,
                        _ if keys.contains_key(&id) => e.key,
                        _ => "nokey",
                    },
                    "error": e.error,
                    "values": e.values.iter().map(|(k, v)| (k.to_string(), json!(v)))
                        .collect::<serde_json::Map<_, _>>(),
                })
            })
            .collect();
        json!({
            "listening": s.listening,
            "searching": s.search_until.is_some_and(|t| t > now),
            "searchLeftS": s.search_until.map(|t| t.saturating_duration_since(now).as_secs()),
            "problem": s.problem,
            "keys": keys.keys().collect::<Vec<_>>(),
            "devices": devices,
        })
    })
}

/// Chiesto dal Setup: ascolta per qualche minuto anche senza chiavi, per trovare gli apparecchi.
pub fn search() {
    with(|s| s.search_until = Some(Instant::now() + SEARCH));
}

// ---------------------------------------------------------------- BlueZ (D-Bus)

pub fn spawn(bus: Arc<Bus>) {
    tokio::spawn(async move {
        let src = Source::new("ble", 5);
        let mut last_err = String::new();
        loop {
            if !wanted() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            match listen(&bus, &src).await {
                Ok(()) => {
                    with(|s| s.problem = None);
                }
                Err(e) => {
                    let msg = explain(&e);
                    if msg != last_err {
                        warn!("Bluetooth: {msg}");
                        last_err = msg.clone();
                    }
                    with(|s| s.problem = Some(msg));
                    tokio::time::sleep(Duration::from_secs(20)).await;
                }
            }
            with(|s| s.listening = false);
        }
    });
}

fn explain(e: &zbus::Error) -> String {
    let t = e.to_string();
    if t.contains("AccessDenied") || t.contains("not allowed") {
        "il core non ha il permesso di usare il Bluetooth (gruppo bluetooth)".into()
    } else if t.contains("ServiceUnknown") || t.contains("org.bluez was not provided") {
        "il servizio Bluetooth (bluetoothd) non è attivo".into()
    } else if t.contains("NotReady") || t.contains("Powered") {
        "l'adattatore Bluetooth è spento".into()
    } else {
        t
    }
}

type Props = HashMap<String, zbus::zvariant::OwnedValue>;

/// Ascolta finché serve; torna quando non serve più o se BlueZ si interrompe.
async fn listen(bus: &Bus, src: &Source) -> zbus::Result<()> {
    use futures_util::StreamExt;
    use zbus::zvariant::{OwnedObjectPath, Value as ZValue};

    let conn = zbus::Connection::system().await?;
    let om = zbus::fdo::ObjectManagerProxy::builder(&conn)
        .destination("org.bluez")?
        .path("/")?
        .build()
        .await?;
    let objects = om.get_managed_objects().await?;
    let Some(adapter_path) = objects
        .iter()
        .find(|(_, ifs)| ifs.keys().any(|i| i.as_str() == "org.bluez.Adapter1"))
        .map(|(p, _)| p.clone())
    else {
        return Err(zbus::Error::Failure(
            "nessun adattatore Bluetooth trovato".into(),
        ));
    };
    let adapter = zbus::Proxy::new(
        &conn,
        "org.bluez",
        adapter_path.as_str().to_string(),
        "org.bluez.Adapter1",
    )
    .await?;
    let mut filter: HashMap<&str, ZValue> = HashMap::new();
    filter.insert("Transport", ZValue::from("le"));
    filter.insert("DuplicateData", ZValue::from(true));
    adapter
        .call_method("SetDiscoveryFilter", &(filter,))
        .await?;
    if let Err(e) = adapter.call_method("StartDiscovery", &()).await {
        // già in corso (per esempio aperta da un altro programma): va bene lo stesso
        if !e.to_string().contains("InProgress") {
            return Err(e);
        }
    }
    with(|s| {
        s.listening = true;
        s.problem = None;
    });
    info!("Bluetooth: ascolto degli apparecchi (Victron, tester, BMS)");

    // nome e indirizzo di ogni apparecchio, perché le variazioni portano solo ciò che cambia
    let mut names: HashMap<OwnedObjectPath, (String, String)> = HashMap::new();
    let on_device = |path: &OwnedObjectPath, props: &Props, names: &mut HashMap<_, _>| {
        let entry: &mut (String, String) = names.entry(path.clone()).or_default();
        if let Some(a) = props
            .get("Address")
            .and_then(|v| String::try_from(v.clone()).ok())
        {
            entry.0 = a;
        }
        if let Some(n) = props
            .get("Name")
            .and_then(|v| String::try_from(v.clone()).ok())
        {
            entry.1 = n;
        }
        if entry.0.is_empty() {
            entry.0 = mac_from_path(path.as_str()).unwrap_or_default();
        }
        let rssi = props
            .get("RSSI")
            .and_then(|v| i16::try_from(v.clone()).ok());
        if let Some(d) = props
            .get("ManufacturerData")
            .and_then(|md| manufacturer(md, VICTRON))
        {
            handle(bus, src, &entry.0, &entry.1, rssi, &d);
        } else if let Some(k) = kind_from_name(&entry.1) {
            note_seen(&entry.0, &entry.1, rssi, k);
        }
    };

    for (path, ifs) in &objects {
        if !path.as_str().starts_with(adapter_path.as_str()) {
            continue;
        }
        if let Some((_, props)) = ifs.iter().find(|(i, _)| i.as_str() == "org.bluez.Device1") {
            on_device(path, props, &mut names);
        }
    }

    let changed = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.bluez")?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .build();
    let added = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.bluez")?
        .interface("org.freedesktop.DBus.ObjectManager")?
        .member("InterfacesAdded")?
        .build();
    let s1 = zbus::MessageStream::for_match_rule(changed, &conn, Some(256)).await?;
    let s2 = zbus::MessageStream::for_match_rule(added, &conn, Some(64)).await?;
    let mut stream = futures_util::stream::select(s1, s2);
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            m = stream.next() => {
                let Some(m) = m else { return Ok(()) };
                let m = m?;
                let h = m.header();
                let member = h.member().map(|x| x.as_str().to_string()).unwrap_or_default();
                if member == "PropertiesChanged" {
                    let Some(path) = h.path().map(|p| OwnedObjectPath::from(p.to_owned())) else { continue };
                    let Ok((iface, props, _)) = m.body().deserialize::<(String, Props, Vec<String>)>() else { continue };
                    if iface == "org.bluez.Device1" {
                        on_device(&path, &props, &mut names);
                    }
                } else if let Ok((path, ifs)) = m.body().deserialize::<(OwnedObjectPath, HashMap<String, Props>)>()
                    && let Some(props) = ifs.get("org.bluez.Device1")
                {
                    on_device(&path, props, &mut names);
                }
            }
            _ = tick.tick() => {
                if !wanted() {
                    let _ = adapter.call_method("StopDiscovery", &()).await;
                    info!("Bluetooth: ascolto fermato (nessun apparecchio da leggere)");
                    return Ok(());
                }
            }
        }
    }
}

/// "/org/bluez/hci0/dev_C0_A1_B2_C3_D4_E5" → "C0:A1:B2:C3:D4:E5"
fn mac_from_path(p: &str) -> Option<String> {
    let d = p.rsplit('/').next()?.strip_prefix("dev_")?;
    Some(d.replace('_', ":"))
}

/// Dati del costruttore `company` dentro ManufacturerData (a{qv}).
fn manufacturer(v: &zbus::zvariant::OwnedValue, company: u16) -> Option<Vec<u8>> {
    use zbus::zvariant::Value as ZValue;
    fn bytes(v: &ZValue) -> Option<Vec<u8>> {
        match v {
            ZValue::Value(inner) => bytes(inner),
            ZValue::Array(a) => a
                .iter()
                .map(|x| match x {
                    ZValue::U8(b) => Some(*b),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }
    let ZValue::Dict(d) = &**v else { return None };
    d.iter().find_map(|(k, val)| match k {
        ZValue::U16(c) if *c == company => bytes(val),
        _ => None,
    })
}

/// Toglie dal bus i valori di un apparecchio quando si cancella la sua chiave.
pub fn forget(id: &str) {
    with(|s| {
        if let Some(e) = s.seen.get_mut(id) {
            e.values.clear();
            e.key = "nokey";
        }
    });
}

// ---------------------------------------------------------------- tester BM6 e BMS LiTime

/// Chiave fissa del BM6 (uguale per tutti: il "cifrato" serve solo a nascondere il protocollo).
/// Protocollo da github.com/jeffwdh/bm6-battery-monitor e dal lavoro sul BM2 di haxrob e KrystianD.
const BM6_KEY: [u8; 16] = *b"leagend\xff\xfe0100009";
/// Richiesta di tensione e temperatura del BM6.
const BM6_ASK: [u8; 16] = [0xd1, 0x55, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// Richiesta di stato delle batterie LiTime/Redodo (protocollo da aiobmsble, Apache-2.0).
const LITIME_ASK: [u8; 8] = [0x00, 0x00, 0x04, 0x01, 0x13, 0x55, 0xaa, 0x17];
/// Ogni quanto si interroga ciascun tester o BMS. Tra una lettura e l'altra resta scollegato,
/// così l'app sul telefono può collegarsi.
const POLL: Duration = Duration::from_secs(20);

fn bm6_cipher(block: &mut [u8; 16], enc: bool) {
    use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
    // CBC con vettore iniziale a zero su un solo blocco = ECB
    let c = aes::Aes128::new(&BM6_KEY.into());
    let b = aes::Block::from_mut_slice(block);
    if enc {
        c.encrypt_block(b)
    } else {
        c.decrypt_block(b)
    }
}

pub fn bm6_request() -> [u8; 16] {
    let mut b = BM6_ASK;
    bm6_cipher(&mut b, true);
    b
}

/// Risposta del BM6 (16 byte cifrati) → tensione, carica stimata, temperatura.
pub fn bm6_parse(data: &[u8]) -> Option<Vec<(&'static str, f64)>> {
    let mut b: [u8; 16] = data.get(..16)?.try_into().ok()?;
    bm6_cipher(&mut b, false);
    if b[..3] != [0xd1, 0x55, 0x07] {
        return None;
    }
    let temp = if b[3] == 1 {
        -(b[4] as f64)
    } else {
        b[4] as f64
    };
    let v = (((b[7] & 0x0f) as u32) << 8 | b[8] as u32) as f64 / 100.0;
    Some(vec![("v", v), ("soc", b[6] as f64), ("temp", temp)])
}

/// Risposta completa del BMS LiTime: 00 00 <lunghezza> ... <somma>.
pub fn litime_parse(d: &[u8]) -> Option<Vec<(&'static str, f64)>> {
    if d.len() < 4 || d[0] != 0 || d[1] != 0 || d.len() != d[2] as usize + 4 {
        return None;
    }
    let sum = d[..d.len() - 1].iter().fold(0u8, |a, x| a.wrapping_add(*x));
    if sum != d[d.len() - 1] || d.len() < 100 {
        return None;
    }
    let u16_ = |p: usize| u16::from_le_bytes([d[p], d[p + 1]]) as f64;
    let i16_ = |p: usize| i16::from_le_bytes([d[p], d[p + 1]]) as f64;
    let u32_ = |p: usize| u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as f64;
    let i32_ = |p: usize| i32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as f64;
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let mut out = vec![
        ("v", r3(u16_(12) / 1000.0)),
        ("i", r3(i32_(48) / 1000.0)),
        ("soc", u16_(90)),
        ("soh", u32_(92)),
        ("ah", r3(u16_(62) / 100.0)),
        ("capAh", (u32_(64) / 100.0).floor()),
        ("cycles", u32_(96)),
        ("temp", i16_(52)),
        (
            "problem",
            if d[76..84].iter().any(|x| *x != 0) {
                1.0
            } else {
                0.0
            },
        ),
        ("heater", if u32_(68) != 0.0 { 1.0 } else { 0.0 }),
    ];
    const CELLS: [&str; 16] = [
        "cell1", "cell2", "cell3", "cell4", "cell5", "cell6", "cell7", "cell8", "cell9", "cell10",
        "cell11", "cell12", "cell13", "cell14", "cell15", "cell16",
    ];
    for (n, name) in CELLS.iter().enumerate() {
        let mv = u16_(16 + 2 * n);
        if mv > 0.0 {
            out.push((name, r3(mv / 1000.0)));
        }
    }
    Some(out)
}

/// Il nome Bluetooth dice se è un tester BM6 o una batteria LiTime.
pub fn kind_from_name(name: &str) -> Option<Kind> {
    if name == "BM6" {
        return Some(Kind::Bm6);
    }
    const LITIME: [&str; 7] = ["L-12", "L-24", "L-51", "LT-12", "LT-24", "LT-51", "SS-"];
    LITIME
        .iter()
        .any(|p| name.starts_with(p))
        .then_some(Kind::LiTime)
}

/// Annota un tester o BMS visto durante la ricerca (senza dati: quelli arrivano collegandosi).
fn note_seen(mac: &str, name: &str, rssi: Option<i16>, kind: Kind) {
    let id = mac_id(mac);
    with(|s| {
        let e = s.seen.entry(id).or_insert_with(|| Seen {
            mac: mac.to_uppercase(),
            name: String::new(),
            rssi: None,
            model: 0,
            kind,
            last: Instant::now(),
            key: "nokey",
            values: Vec::new(),
            error: None,
        });
        e.name = name.to_string();
        if rssi.is_some() {
            e.rssi = rssi;
        }
        e.kind = kind;
        e.last = Instant::now();
    });
}

fn store_values(mac: &str, kind: Kind, values: Vec<(&'static str, f64)>, problem: Option<String>) {
    let id = mac_id(mac);
    with(|s| {
        let e = s.seen.entry(id.clone()).or_insert_with(|| Seen {
            mac: mac.to_uppercase(),
            name: String::new(),
            rssi: None,
            model: 0,
            kind,
            last: Instant::now(),
            key: "nokey",
            values: Vec::new(),
            error: None,
        });
        e.kind = kind;
        e.last = Instant::now();
        if problem.is_none() {
            e.values = values;
            e.key = "ok";
        }
        e.error = problem;
    });
}

/// Interroga a turno i tester e i BMS abbinati nel Setup.
pub fn spawn_poller(bus: Arc<Bus>) {
    tokio::spawn(async move {
        let src = Source::new("ble", 5);
        loop {
            let targets = crate::setup::ble_targets();
            if targets.is_empty() || !crate::hardware::power_allowed() {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
            for (mac, monitor) in targets {
                let kind = if monitor == "bms" {
                    Kind::LiTime
                } else {
                    Kind::Bm6
                };
                let r = tokio::time::timeout(Duration::from_secs(40), poll_one(&mac, kind)).await;
                match r {
                    Ok(Ok(values)) => {
                        let id = mac_id(&mac);
                        bus.publish(
                            &src,
                            values
                                .iter()
                                .map(|(k, v)| (format!("elec.ble.{id}.{k}"), json!(v))),
                        );
                        store_values(&mac, kind, values, None);
                    }
                    Ok(Err(e)) => store_values(&mac, kind, Vec::new(), Some(explain_gatt(&e))),
                    Err(_) => store_values(&mac, kind, Vec::new(), Some("non risponde".into())),
                }
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

fn explain_gatt(e: &zbus::Error) -> String {
    let t = e.to_string();
    if t.contains("UnknownObject") || t.contains("DoesNotExist") {
        "non trovato: deve essere acceso e vicino al Raspberry".into()
    } else if t.contains("InProgress")
        || t.contains("AlreadyConnected")
        || t.contains("le-connection-abort")
    {
        "occupato (forse è collegata l'app sul telefono)".into()
    } else {
        explain(e)
    }
}

/// Si collega, chiede i dati, aspetta la risposta e si scollega.
async fn poll_one(mac: &str, kind: Kind) -> zbus::Result<Vec<(&'static str, f64)>> {
    use futures_util::StreamExt;
    use zbus::zvariant::{OwnedObjectPath, Value as ZValue};

    let conn = zbus::Connection::system().await?;
    let om = zbus::fdo::ObjectManagerProxy::builder(&conn)
        .destination("org.bluez")?
        .path("/")?
        .build()
        .await?;
    let objects = om.get_managed_objects().await?;
    let want = mac.to_uppercase();
    let Some(dev_path) = objects.iter().find_map(|(p, ifs)| {
        let props = ifs
            .iter()
            .find(|(i, _)| i.as_str() == "org.bluez.Device1")?
            .1;
        let addr = props
            .get("Address")
            .and_then(|v| String::try_from(v.clone()).ok())?;
        (addr.to_uppercase() == want).then(|| p.clone())
    }) else {
        return Err(zbus::Error::Failure("UnknownObject".into()));
    };
    let dev = zbus::Proxy::new(
        &conn,
        "org.bluez",
        dev_path.as_str().to_string(),
        "org.bluez.Device1",
    )
    .await?;
    let result = async {
        dev.call_method("Connect", &()).await?;
        // aspetta che BlueZ abbia letto i servizi dell'apparecchio
        for _ in 0..40 {
            if dev.get_property::<bool>("ServicesResolved").await.unwrap_or(false) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let (rx_uuid, tx_uuid) = match kind {
            Kind::Bm6 => ("0000fff4", "0000fff3"),
            _ => ("0000ffe1", "0000ffe2"),
        };
        let objects = om.get_managed_objects().await?;
        let find = |uuid: &str| -> Option<OwnedObjectPath> {
            objects.iter().find_map(|(p, ifs)| {
                if !p.as_str().starts_with(dev_path.as_str()) {
                    return None;
                }
                let props = ifs.iter().find(|(i, _)| i.as_str() == "org.bluez.GattCharacteristic1")?.1;
                let u = props.get("UUID").and_then(|v| String::try_from(v.clone()).ok())?;
                u.to_lowercase().starts_with(uuid).then(|| p.clone())
            })
        };
        let (Some(rx), Some(tx)) = (find(rx_uuid), find(tx_uuid)) else {
            return Err(zbus::Error::Failure("servizio Bluetooth non trovato: è il modello giusto?".into()));
        };
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.bluez")?
            .path(rx.as_str().to_string())?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .build();
        let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(32)).await?;
        let rxp = zbus::Proxy::new(&conn, "org.bluez", rx.as_str().to_string(), "org.bluez.GattCharacteristic1").await?;
        let txp = zbus::Proxy::new(&conn, "org.bluez", tx.as_str().to_string(), "org.bluez.GattCharacteristic1").await?;
        rxp.call_method("StartNotify", &()).await?;
        let ask: Vec<u8> = match kind {
            Kind::Bm6 => bm6_request().to_vec(),
            _ => LITIME_ASK.to_vec(),
        };
        let opts: HashMap<&str, ZValue> = HashMap::new();
        txp.call_method("WriteValue", &(ask, opts)).await?;
        let mut buf: Vec<u8> = Vec::new();
        let deadline = tokio::time::sleep(Duration::from_secs(8));
        tokio::pin!(deadline);
        let out = loop {
            tokio::select! {
                _ = &mut deadline => break None,
                m = stream.next() => {
                    let Some(Ok(m)) = m else { break None };
                    let Ok((_, props, _)) = m.body().deserialize::<(String, Props, Vec<String>)>() else { continue };
                    let Some(v) = props.get("Value").and_then(|v| Vec::<u8>::try_from(v.clone()).ok()) else { continue };
                    match kind {
                        Kind::Bm6 => if let Some(r) = bm6_parse(&v) { break Some(r) },
                        _ => {
                            // la risposta può arrivare a pezzi: una nuova inizia con 00 00 .. .. .. 55 aa
                            if v.len() >= 7 && v[..2] == [0, 0] && v[5..7] == [0x55, 0xaa] {
                                buf.clear();
                            }
                            if buf.len() > 512 {
                                buf.clear();
                            }
                            buf.extend_from_slice(&v);
                            if let Some(r) = litime_parse(&buf) { break Some(r) }
                        }
                    }
                }
            }
        };
        let _ = rxp.call_method("StopNotify", &()).await;
        out.ok_or_else(|| zbus::Error::Failure("non risponde".into()))
    }
    .await;
    let _ = dev.call_method("Disconnect", &()).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(h: &str) -> [u8; 16] {
        parse_key(h).unwrap()
    }

    fn get(v: &[(&str, f64)], k: &str) -> Option<f64> {
        v.iter().find(|(n, _)| *n == k).map(|(_, x)| *x)
    }

    #[test]
    fn solar_end_to_end() {
        let d = hex::decode("100242a0016207adceb37b605d7e0ee21b24df5c").unwrap();
        let h = header(&d).unwrap();
        assert_eq!(h.kind, Kind::Solar);
        assert_eq!(h.model, 0xA042);
        let p = decrypt(&d, &key("adeccb947395801a4dd45a2eaa44bf17")).unwrap();
        let v = parse(h.kind, &p);
        assert_eq!(get(&v, "state"), Some(4.0)); // assorbimento
        assert_eq!(get(&v, "v"), Some(13.88));
        assert_eq!(get(&v, "i"), Some(1.4));
        assert_eq!(get(&v, "yieldWh"), Some(30.0));
        assert_eq!(get(&v, "pvW"), Some(19.0));
        assert_eq!(get(&v, "loadI"), Some(0.0));
    }

    #[test]
    fn solar_mppt100_no_load_output() {
        let p = hex::decode("0300fb09650032000901ffff31bc45ad").unwrap();
        let v = parse(Kind::Solar, &p);
        assert_eq!(get(&v, "state"), Some(3.0));
        assert_eq!(get(&v, "v"), Some(25.55));
        assert_eq!(get(&v, "i"), Some(10.1));
        assert_eq!(get(&v, "pvW"), Some(265.0));
        assert_eq!(get(&v, "yieldWh"), Some(500.0));
        assert_eq!(get(&v, "loadI"), None);
    }

    #[test]
    fn dcdc_end_to_end() {
        let d = hex::decode("1000c0a304121d64ca8d442b90bbdf6a8cba").unwrap();
        let h = header(&d).unwrap();
        assert_eq!(h.kind, Kind::DcDc);
        let p = decrypt(&d, &key("64ba49f1a8562e45197a8e1fe50d7658")).unwrap();
        let v = parse(h.kind, &p);
        assert_eq!(get(&v, "state"), Some(0.0));
        assert_eq!(get(&v, "error"), Some(0.0));
        assert_eq!(get(&v, "vin"), Some(13.15));
        assert_eq!(get(&v, "vout"), None);
        assert_eq!(get(&v, "offReason"), Some(0x80 as f64)); // motore spento
    }

    #[test]
    fn ip22_end_to_end() {
        let d = hex::decode("100030a308f926c1b5170a0d2280335bf12d5ed083").unwrap();
        let h = header(&d).unwrap();
        assert_eq!(h.kind, Kind::AcCharger);
        assert_eq!(model_name(h.model), Some("Blue Smart IP22 12/30 (1)"));
        let p = decrypt(&d, &key("c129cf8f75c3fe5a1655b481e205fb7d")).unwrap();
        let v = parse(h.kind, &p);
        assert_eq!(get(&v, "state"), Some(6.0)); // mantenimento lungo (storage)
        assert_eq!(get(&v, "v1"), Some(13.49));
        assert_eq!(get(&v, "i1"), Some(0.4));
        assert_eq!(get(&v, "i2"), None);
        assert_eq!(get(&v, "temp"), Some(21.0));
        assert_eq!(get(&v, "acI"), None);
    }

    #[test]
    fn wrong_key_is_detected() {
        let d = hex::decode("100030a308f926c1b5170a0d2280335bf12d5ed083").unwrap();
        let k = key("00112233445566778899aabbccddeeff");
        assert_eq!(decrypt(&d, &k), Err(DecryptError::WrongKey));
    }

    #[test]
    fn not_instant_readout() {
        assert!(header(&hex::decode("0102030405060708090a").unwrap()).is_none());
        assert!(header(&[0x10, 0, 0x30]).is_none());
    }

    #[test]
    fn bm6_request_and_reply() {
        // cifrati con openssl (aes-128-ecb, chiave del BM6)
        assert_eq!(
            hex::encode(bm6_request()),
            "697ea0b5d54cf024e794772355554114"
        );
        // in chiaro: d15507 00 12 00 55 05 0f → 18 °C, 85 %, 12,95 V
        let r = bm6_parse(&hex::decode("aedc791a460dd3f68d12137143164c49").unwrap()).unwrap();
        assert_eq!(get(&r, "v"), Some(12.95));
        assert_eq!(get(&r, "soc"), Some(85.0));
        assert_eq!(get(&r, "temp"), Some(18.0));
        assert!(bm6_parse(&[0u8; 16]).is_none());
    }

    #[test]
    fn litime_reply() {
        // risposta di prova di aiobmsble (batteria Redodo/LiTime 24 V)
        let d = hex::decode(concat!(
            "000065019355aa0046660000bc670000f50cf70cfc0cfb0cf80cf20cfa0cf50c0000000000000000",
            "000000000000000065faffff17001600feff00000000e91a04290000000000000000000000000000",
            "00000000000000000000410064000000030000005f010000a2"
        ))
        .unwrap();
        let r = litime_parse(&d).unwrap();
        assert_eq!(get(&r, "v"), Some(26.556));
        assert_eq!(get(&r, "i"), Some(-1.435));
        assert_eq!(get(&r, "soc"), Some(65.0));
        assert_eq!(get(&r, "soh"), Some(100.0));
        assert_eq!(get(&r, "ah"), Some(68.89));
        assert_eq!(get(&r, "capAh"), Some(105.0));
        assert_eq!(get(&r, "cycles"), Some(3.0));
        assert_eq!(get(&r, "temp"), Some(23.0));
        assert_eq!(get(&r, "cell1"), Some(3.317));
        assert_eq!(get(&r, "cell8"), Some(3.317));
        assert_eq!(get(&r, "cell9"), None);
        let mut bad = d.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(litime_parse(&bad).is_none());
        assert!(litime_parse(&d[..50]).is_none());
    }

    #[test]
    fn names() {
        assert_eq!(kind_from_name("BM6"), Some(Kind::Bm6));
        assert_eq!(kind_from_name("L-12320BNNA70"), Some(Kind::LiTime));
        assert_eq!(kind_from_name("SmartSolar HQ"), None);
    }

    #[test]
    fn mac_helpers() {
        assert_eq!(mac_id("C0:A1:b2:C3:D4:E5"), "c0a1b2c3d4e5");
        assert_eq!(
            mac_from_path("/org/bluez/hci0/dev_C0_A1_B2_C3_D4_E5").as_deref(),
            Some("C0:A1:B2:C3:D4:E5")
        );
        assert!(parse_key("zz").is_none());
        assert!(parse_key("c129cf8f75c3fe5a1655b481e205fb7d").is_some());
    }
}
