# Navigate Core Major — Architettura

> Stato: bozza v0.1 (30 novembre 2026). Documento vivo: si aggiorna a ogni fase.

Navigate Core Major è un sistema di bordo **autonomo**: un server "core" che gira in locale su
Raspberry Pi o su un PC Linux (Ubuntu/Debian), legge direttamente i sensori della barca e
li presenta su un'interfaccia **interamente touch**, in stile infotainment automobilistico.

Scelte di fondo:

- **Nessuna dipendenza da OpenCPN o SignalK.** Parser, modello dati e protocollo verso la UI
  sono nostri. Questo ci dà controllo totale su prestazioni, UX e ciclo di rilascio.
  (Potremo comunque *esportare* verso SignalK/NMEA in futuro, come ponte opzionale.)
- **Tutto offline.** Nessun servizio cloud è necessario per navigare: carte, dati, log e
  interfaccia girano a bordo. La rete esterna serve solo per aggiornamenti e meteo.
- **Un solo processo critico.** Il core deve essere piccolo, robusto, ripartire in < 2 s e
  non perdere dati se la corrente salta.
- **La UI è un client.** Lo schermo di bordo, un tablet o un telefono in pozzetto usano la
  stessa interfaccia web collegata al core via WebSocket.

---

## 1. Vista d'insieme

```
 ┌──────────────────────── Sensori e bus di bordo ────────────────────────┐
 │ GPS USB/seriale   NMEA 0183 (RS-422)   NMEA 2000 (CAN)   AIS   IMU      │
 │ Telecamere IP (RTSP/ONVIF)   Shunt batteria   Sensori serbatoi   1-Wire │
 └──────┬──────────────┬─────────────────┬──────────────┬─────────────────┘
        │              │                 │              │
 ┌──────▼──────────────▼─────────────────▼──────────────▼─────────────────┐
 │                         navigate-core (daemon)                         │
 │                                                                        │
 │  Driver/Input ──► Parser ──► Normalizzatore ──► DATA BUS (pub/sub)     │
 │  (seriale, CAN,   (0183,      (unità SI,          │                    │
 │   UDP/TCP, gpsd)   N2K PGN)    sorgente,          ├─► Stato corrente   │
 │                                priorità)          ├─► Calcoli derivati │
 │                                                   │   (vento reale,    │
 │                                                   │    VMG, ETA, ...)  │
 │                                                   ├─► Allarmi          │
 │                                                   ├─► Logbook (JSONL)  │
 │                                                   └─► API              │
 │                                                        │               │
 │   Servizi: carte (tile server)  rotte/waypoint  telecamere (H.264)     │
 └────────────────────────────────────────────────────────┬───────────────┘
                                                          │ HTTP + WebSocket
                     ┌────────────────────────────────────┼──────────────┐
                     │                                    │              │
              ┌──────▼──────┐                      ┌──────▼─────┐  ┌─────▼─────┐
              │ Schermo di  │                      │  Tablet /  │  │  Output   │
              │ bordo touch │                      │  telefono  │  │ NMEA/AP   │
              │ (kiosk)     │                      │ (browser)  │  │ (opz.)    │
              └─────────────┘                      └────────────┘  └───────────┘
```

---

## 2. Stack tecnologico

### 2.1 Core (backend)

| Area | Scelta consigliata | Perché |
|---|---|---|
| Linguaggio | **Rust** (runtime `tokio`) | Binario unico, nessun garbage collector, memoria sicura, ottimo su ARM64. Gira 24/7 senza sorprese. |
| Alternativa | Go | Più semplice da imparare, ottimo anch'esso. Scelta valida se il team è più a suo agio. |
| Seriale | `tokio-serial` | NMEA 0183, GPS, AIS su USB/RS-422. |
| CAN / NMEA 2000 | SocketCAN (`socketcan` crate) | Supporto nativo nel kernel Linux, funziona con HAT CAN e adattatori USB. |
| HTTP + WebSocket | `axum` | API REST, WebSocket per dati in tempo reale, file statici della UI. |
| Persistenza | File JSON/JSONL scritti in modo atomico o in sola aggiunta | Giornale di bordo, tracce, rotte, configurazione. Robusti ai blackout, leggibili a mano, nessuna dipendenza in più (SQLite resta un'opzione se i dati crescono). |
| Configurazione | TOML in `/etc/navigate/` | Leggibile e modificabile anche da terminale. |
| Servizio | `systemd` (watchdog attivo) | Riavvio automatico, log su journald. |

### 2.2 Interfaccia (frontend)

| Area | Scelta | Note |
|---|---|---|
| Tecnologia | **Web (HTML/CSS/JS)** | Stessa UI su schermo di bordo, tablet e telefono. |
| Fase 0 (questo starter) | JavaScript puro con moduli ES, SVG | Zero dipendenze, gira aprendo un browser. |
| Fase 1+ | Svelte o SolidJS + Vite | Componenti reattivi leggeri, ideali per Raspberry Pi. |
| Carte | MapLibre GL JS + tile vettoriali offline (PMTiles/MBTiles) | Rendering GPU, rotazione fluida, zoom a due dita. |
| Grafica barca | SVG (fase 0) → WebGL/Three.js (opzionale, più avanti) | La barca al centro dello schermo, come l'auto nelle vetture moderne. |
| Shell di sistema | **Chromium in kiosk** dentro `cage` (compositor Wayland) | Avvio diretto a schermo intero, niente desktop. |

### 2.3 Sistema operativo

- **Raspberry Pi OS Lite 64-bit** (Bookworm o successivo) oppure **Ubuntu Server 24.04 LTS**.
- Root filesystem con `overlayfs` in sola lettura (opzionale) + partizione dati scrivibile:
  così uno spegnimento brusco non corrompe il sistema.
- Aggiornamenti come pacchetto `.deb` o immagine A/B (fase avanzata).

---

## 3. Bus dati sensori

### 3.1 Ingressi supportati

| Sorgente | Collegamento | Driver |
|---|---|---|
| GPS | USB (u-blox) o seriale | Lettura diretta NMEA 0183 (`RMC`, `GGA`, `GSA`, `GSV`, `VTG`); `gpsd` opzionale |
| NMEA 0183 | RS-422 via adattatore USB o HAT, oppure UDP/TCP da gateway Wi-Fi | Parser 0183 nostro (checksum, talker ID) |
| NMEA 2000 | CAN 250 kbit/s via HAT (es. PiCAN-M) o adattatore USB-CAN | SocketCAN + decoder PGN nostro, con supporto Fast Packet |
| AIS | Ricevitore/transponder su 0183 (`!AIVDM`) o N2K (PGN 129038/129039/129794) | Decoder AIS |
| IMU (rollio, beccheggio, bussola) | I²C (es. ICM-20948, BNO085) | Opzionale, utile se manca una bussola N2K |
| Batterie | Shunt (Victron VE.Direct, N2K 127508) | |
| Telecamere | IP RTSP/ONVIF | Vedi §6 |

### 3.2 PGN NMEA 2000 prioritari (prima implementazione)

`126992` ora di sistema · `127250` prua · `127257` assetto · `127245` timone ·
`128259` velocità sull'acqua · `128267` profondità · `129025` posizione rapida ·
`129026` COG/SOG · `129029` GNSS · `130306` vento · `130310/130312/130316` temperature ·
`127488/127489` motore · `127505` serbatoi · `127508` batterie.

### 3.3 Modello dati interno

Ogni valore nel bus è un **percorso** con unità SI, timestamp e sorgente:

```json
{ "path": "nav.sog", "value": 3.21, "ts": 1764498000123, "src": "n2k.gps.0" }
```

Regole:

- **Unità SI nel core** (con l'eccezione delle temperature, in °C): velocità in m/s, angoli in radianti, profondità in m,
  temperature in °C, tensioni in V. La UI converte in nodi e gradi per la visualizzazione.
- **Priorità di sorgente:** se lo stesso dato arriva da due sensori (es. due GPS), vince quello
  a priorità più alta finché è "fresco"; se tace per più di N secondi, subentra il successivo.
- **Scadenza:** ogni percorso ha un timeout; un dato vecchio è mostrato come non disponibile
  (`—`), mai come valore congelato.

Percorsi iniziali (estendibili):

| Gruppo | Percorsi |
|---|---|
| Navigazione | `nav.position` (lat, lon), `nav.cog`, `nav.sog`, `nav.heading`, `nav.stw`, `nav.depth`, `nav.roll`, `nav.pitch`, `nav.rudder` |
| Vento | `wind.awa`, `wind.aws`, `wind.twa`, `wind.tws`, `wind.twd` |
| Ambiente | `env.waterTemp`, `env.airTemp`, `env.pressure` |
| Rotta | `route.active`, `route.nextWp`, `route.dtw`, `route.btw`, `route.xte`, `route.eta` |
| Energia | `elec.battery.house.voltage`, `.current`, `.soc`, `elec.solar.power` |
| Serbatoi | `tank.fuel.level`, `tank.water.level` |
| Quadro elettrico | `elec.selector` (`engine`/`off`/`house`), `elec.circuit.<id>.on`, `.powered`, `.current` (id = `A1`…`A16`, `B1`…`B16`), `elec.battery.engine.voltage`, `elec.load.current` |
| Luci di navigazione | `lights.nav.starboard`, `lights.nav.port`, `lights.nav.stern`, `lights.nav.steaming`, `lights.nav.anchor` (booleani: accesa/spenta) |
| Sistema | `sys.gnss.fix`, `sys.gnss.sats`, `sys.cpu.temp` |

I **valori derivati** (vento reale da apparente + velocità, VMG, ETA, XTE) li calcola il core,
non la UI, così sono identici su tutti gli schermi e finiscono nel logbook.

### 3.4 Protocollo verso la UI (WebSocket)

Endpoint: `ws://<host>:8080/api/v1/stream`

```jsonc
// client → core: sottoscrizione (wildcard ammessi)
{ "type": "subscribe", "paths": ["nav.*", "wind.*", "elec.*"] }

// core → client: istantanea iniziale, poi solo le variazioni
{ "type": "snapshot", "ts": 1764498000000, "values": { "nav.sog": 3.2, "...": "..." } }
{ "type": "delta",    "ts": 1764498000250, "values": { "nav.sog": 3.25, "nav.cog": 0.92 } }

// client → core: comando (es. interruttore del pannello elettrico)
{ "type": "command", "path": "elec.circuit.nav.on", "value": true }

// core → client: allarmi
{ "type": "alarm", "id": "depth.shallow", "level": "warn", "message": "Fondale 2.4 m" }
```

Frequenza: le variazioni sono raggruppate e inviate al massimo a 10 Hz per client.
Lo starter UI di questo repository usa **esattamente questo formato** con un generatore
di dati simulati (`ui/js/mock-source.js`), così il passaggio al core reale è un cambio di URL.

Dalla fase 1 le pagine scelgono da sole: se `GET /api/v1/info` risponde sono servite dal core
e usano il suo WebSocket, altrimenti la simulazione nel browser. Altri endpoint:
`GET /api/v1/state` (ogni valore con sorgente ed età, per diagnostica) e
`POST /api/v1/kiosk/exit` (solo da localhost). La scadenza dei dati nella UI usa l'ora di
ricezione locale, perché l'orologio del Raspberry senza rete può essere sbagliato.

**Rete LoRa e API NavPlotter.** Con la Heltec modem il core è un nodo della rete
Navigate/NavPlotter (stesso protocollo di Navplotter-Linux, docs/PROTOCOL.md): le barche vicine
vanno sul bus come `ais.targets`, l'allarme di collisione come `lora.alarm`. In parallelo il core
espone l'API JSON dei nodi (`/api/state`, `/api/config`, `/api/userdata`, `/api/messages`,
`/api/track`, `/api/track.gpx`, `/meteo`, `/tiles/`), così una web app NavPlotter (non più inclusa in Navigate Core Major dalla fase 10)
e l'app Android funzionano senza modifiche. Waypoint, rotte e traccia restano in
`/var/lib/navigate`.

**AIS.** Il core legge le navi AIS dal ricevitore di bordo (Quark-elec QK-A026+): dalla rete
NMEA 2000 (PGN 129038/129039 posizione, 129794/129809/129810 nome, nominativo e tipo) o da frasi
NMEA 0183 `!AIVDM` (messaggi 1-3, 5, 18, 19, 24) su qualunque sorgente seriale/UDP/TCP
(`core/src/ais.rs`). Le navi entrano nella stessa tabella delle barche LoRa (id = MMSI), con lo
stesso calcolo CPA/TCPA e allarme, e vanno in `ais.targets` con `src: "ais"`. Una barca vista sia
via AIS sia via LoRa (entro 60 m, stessa velocità) compare una volta. `!AIVDO` e l'MMSI del
Setup → Barca (il nostro trasponder) non sono traffico. Setup → Traffico accende o spegne AIS e
LoRa (sezione `traffic`); `GET /api/v1/traffic` dà messaggi ricevuti e bersagli.

**Rete esterna (Meshtastic, poi MeshCore).** `core/src/chimera.rs` interroga in locale
(`127.0.0.1:8095/stato`) il programma separato Navigate Core Chimera, che legge la scheda radio, e dà
nodi e messaggi alle pagine con `GET /api/v1/external`. La rete si sceglie in Setup → Traffico
(sezione `external` di setup.json), una alla volta; solo ricezione. Questi nodi non entrano in
`ais.targets`: la posizione è indicativa e non fa scattare l'allarme di collisione. In carta sono
rombi viola; messaggi e nodi stanno nella pagina LoRa.

**Mappe offline e livelli.** Il core serve la mappa di sfondo in `/tiles/z/x/y.jpg` e i livelli
sopra la mappa in `/layers/<id>/z/x/y.png` (`depth` e `contours` disegnati da `deploy/raspberry-pi/profondita.py`
dalla griglia EMODnet Bathymetry, con colori per acque basse e linee a 2-50 m, perché i livelli
già colorati di EMODnet vanno da 0 a 6000 m; `seamark` scaricato da OpenSeaMap; tutto con
`deploy/raspberry-pi/scarica-livelli.py`). Le cartelle si scelgono
nel Setup → Mappe (sezione `maps` di setup.json; vuote = `/var/lib/navigate/tiles` e
`/var/lib/navigate/layers/<id>`), dove si decide anche quali livelli si possono usare a bordo.
`GET /api/v1/maps` dice per ogni cartella se il core la trova e quali zoom contiene. Si servono
solo nomi numerici z/x/y, e le cartelle in /home non sono leggibili dal servizio (ProtectHome).
Non sono cartografia ufficiale.

Mappa vettoriale: un file PMTiles v3 di Protomaps (dati OpenStreetMap, tasselli MVT) in
`/var/lib/navigate/mappa.pmtiles` (o `maps.vectorFile` nel Setup), ritagliato sulla zona da
`deploy/raspberry-pi/scarica-mappa.py` con il programma `pmtiles extract`. Il core lo legge con
`core/src/pmtiles.rs` (intestazione, directory gzip, indice di Hilbert; riapre il file se cambia)
e serve `/vtiles/z/x/y` così com'è (`Content-Encoding: gzip`); `GET /api/v1/maps` ne dà stato,
zoom e zona. La carta (`ui/js/vector.js`) decodifica i tasselli e li disegna su canvas con
colori da barca; oltre lo zoom massimo del file ingrandisce gli stessi vettori. La mappa a
immagini `/tiles` resta come riserva ("Offline").

I comandi (`command`) non sono ancora eseguiti: il core risponde con un `alarm` di livello
`info`. Arriveranno con le schede KinCony.

---

## 4. Interfaccia touch

### 4.1 Principi

1. **Leggibile a colpo d'occhio**, sotto il sole e di notte: numeri grandi, contrasto alto.
2. **Bersagli touch ≥ 48 px** (meglio 64 px): si usa con le mani bagnate e la barca che rolla.
3. **Tre temi:** giorno, notte, **notte rossa** (preserva la visione notturna).
4. **Due livelli al massimo** di profondità di navigazione: niente menu annidati.
5. **Nessun dato congelato:** se un sensore tace, si vede subito.

### 4.2 Layout

```
┌──────────────────────────────────────────────────────────────────────┐
│ barra di stato: GPS · ora · tensione batteria · tema                 │
├──────────────────────────┬───────────────────────────────────────────┤
│                          │                                           │
│   SOG grande · prua      │                                           │
│                          │            CARTA NAUTICA                  │
│     ╭── bussola ──╮      │      (rotta, traccia, waypoint,           │
│     │   BARCA A   │      │       AIS, linea di prua)                 │
│     │    VELA     │      │                                           │
│     ╰─ vento ─────╯      │   [ prossimo waypoint: DTW · BTW · ETA ]  │
│                          │                                           │
│ profondità · vento · batt│                                           │
├──────────────────────────┴───────────────────────────────────────────┤
│ dock: Navigazione · Strumenti · Telecamere · Energia · Ancora · ⚙    │
└──────────────────────────────────────────────────────────────────────┘
```

La **barca a vela è disegnata al centro** del pannello sinistro, vista dall'alto in prospettiva,
su un anello bussola orientato prua-in-alto. Le vele si orientano sul lato giusto in base al
vento apparente, le frecce mostrano vento reale e apparente, la scia indica la velocità.
È l'equivalente nautico della vettura disegnata al centro dei cruscotti moderni, con grafica
originale del progetto.

### 4.3 Pagina di avvio

All'accensione il kiosk apre la pagina di avvio (`ui/index.html`): la stessa barca a vela,
in **3D** (three.js, incluso nel repository per funzionare offline), che si ruota con un dito e
si ingrandisce a due dita. Quando nessuno la tocca ruota lentamente da sola.

Sulla barca sono montate le luci di navigazione, con i settori previsti dal COLREG:

| Luce | Posizione | Colore | Settore |
|---|---|---|---|
| Fanale di dritta | Prua, lato dritta | Verde | 112,5° (da prua al traverso + 22,5°) |
| Fanale di sinistra | Prua, lato sinistra | Rosso | 112,5° |
| Fanale di coronamento | Poppa | Bianco | 135° verso poppa |
| Fanale di via (motore) | Albero, a mezza altezza, verso prua | Bianco | 225° verso prua |
| Luce di fonda | Testa d'albero | Bianco | 360° |

Ogni luce si mostra **spenta o accesa secondo lo stato reale** (percorsi `lights.nav.*`); se è
accesa brilla solo quando chi guarda è dentro il suo settore, e i settori possono essere
disegnati sull'acqua. Lo stato segue gli interruttori del **pannello elettrico** (`ui/panel.html`, raggiungibile da Home
e Plancia): il circuito *Luci di navigazione* accende fanali laterali e coronamento, *Fanale di via*
e *Luce di fonda* i rispettivi fanali; con il selettore batterie su OFF tutto è spento. Per ora il
quadro è simulato; le combinazioni rapide (a vela, a motore, alla fonda, spente) agiscono sugli
stessi interruttori. Dalla pagina di avvio si entra in plancia.

**Cielo vero.** Attorno alla barca c'è una cupola con il cielo del momento, calcolato senza
internet dalla posizione GPS e dall'ora (`ui/js/sky.js`, con astronomy-engine, MIT, e il catalogo
stellare di d3-celestial, BSD-3, fino alla magnitudine 6, entrambi in `ui/vendor/`): stelle e
costellazioni, Sole, Luna con la sua fase e pianeti. La cupola è orientata con la **prua vera**
(rotta magnetica o COG se manca la prua vera; nord a prua se non c'è nessuna delle tre), e la tacca
rossa N indica il nord. Luci e colore del mare seguono l'altezza del Sole: giorno, crepuscolo,
notte. Sotto il saluto una riga riporta alba, tramonto e la Luna. Senza posizione si usa l'ultima
nota (o Trieste) e lo si scrive. Le **barche vicine** (`ais.targets`, AIS e LoRa, entro 20 NM, al
massimo 12) compaiono come sagome trasparenti nel loro rilevamento rispetto alla prua, con nome e
distanza; quelle in allarme in rosso. La distanza in scena è compressa: è un'indicazione, non un radar.

### 4.4 Applicazioni (dock)

| App | Contenuto | Fase |
|---|---|---|
| Navigazione | Barca + carta + prossimo waypoint | 0 (mock) → 1 |
| Strumenti | Griglia di strumenti configurabile | 0 (mock) → 1 |
| Telecamere | Griglia e vista singola, video diretto a bassa latenza | 4 |
| Energia | Batterie, solare, consumi, serbatoi | 0 (mock) → 2 |
| Ancora | Allarme ancora con raggio di brandeggio | 5 |
| Impostazioni | Temi, unità, sorgenti dati, rete | 1 |
| Pannello elettrico | Amperometro, voltmetro, selettore batterie (motore / OFF / servizi) e 32 interruttori (16 per lato); comanda le luci di navigazione. Pagina Setup per nominare i canali | 0 (mock) → 2 (schede KC868-A16) |

---

### 4.5 Giornale di bordo

`core/src/logbook.rs` e la voce **Giornale** della plancia. Un file per giorno
(`<data_dir>/logbook/AAAA-MM-GG.jsonl`, ora locale), una riga per voce, solo aggiunte: le voci non
si cancellano né si modificano (una correzione è una nuova nota). Ogni voce porta i dati del
momento: posizione, rotta e velocità, prua, vento reale, fondale, pressione, temperature, e le
miglia percorse dalla voce precedente (sommate dal core ogni 5 s, salti del GPS esclusi).

- **Automatiche:** partenza (sopra 1,5 nodi per un minuto), arrivo (sotto 0,5 nodi per dieci
  minuti), ogni ora piena in navigazione, ancora giù e su, uomo a mare. Dopo un riavvio in
  navigazione non si scrive una nuova partenza.
- **A mano:** nota, partenza, arrivo, motore acceso e spento, vele su e giù, terzarolo, meteo,
  equipaggio, manovra, con testo facoltativo.
- Le voci con la posizione del simulatore sono segnate "simulazione".
- `GET /api/v1/logbook/days`, `GET /api/v1/logbook?day=`, `GET /api/v1/logbook.csv?day=`,
  `POST /api/v1/logbook {ev, text}`.

Il giornale aiuta, ma non sostituisce quello di carta richiesto a bordo.

## 5. Carte nautiche

- **Formato:** tile vettoriali **PMTiles** (un file, servito dal core via HTTP range request).
- **Fonti:** OpenStreetMap (costa) + OpenSeaMap (segnalamenti) per partire;
  conversione di carte **S-57** (ENC) in tile vettoriali con GDAL in una fase successiva.
- **Rendering:** MapLibre GL nella UI, stile nautico nostro (colori diurni/notturni).
- **Sovrapposizioni:** traccia, rotta attiva, AIS, cerchio ancora, vettore COG.

---

## 6. Telecamere

- Telecamere IP con RTSP/ONVIF (pozzetto, prua, albero, sala macchine, termica).
- **Prima versione (fatta):** `core/src/cameras.rs`. Le telecamere si aggiungono da Setup →
  Telecamere (nome, indirizzo IP, qualità). Utente e password dell'"account telecamera" (per le
  Tapo si crea nell'app, Impostazioni avanzate) si mandano a parte con
  `PUT /api/v1/setup/camera-login`, restano in `setup.json` e nessuna chiamata li restituisce.
  Per ogni telecamera il core avvia **un solo ffmpeg** (RTSP su TCP → JPEG a 8 fotogrammi al
  secondo), condiviso da tutti gli schermi, e lo ferma 15 s dopo che l'ultimo ha smesso di
  guardare. La UI riceve `GET /api/v1/cameras/{id}/live` (MJPEG multipart) e
  `.../snapshot.jpg`; `GET /api/v1/cameras` dà stato, errori e se l'accesso c'è. Tapo: `/stream2`
  qualità leggera, `/stream1` piena (circa 70% di un core del Pi 5 mentre la si guarda).
  Con utente e password ffmpeg non si collega direttamente: passa da un ponte RTSP locale del core
  (`core/src/rtspauth.rs`, su 127.0.0.1) che risponde da solo alla richiesta di accesso (Digest o
  Basic). Così la password non compare negli argomenti del processo, che ogni utente del Raspberry
  può leggere con `ps`.
- **Video diretto (fatto, `core/src/camvideo.rs`):** al posto del ri-streamer WebRTC previsto
  all'inizio. `GET /api/v1/cameras/{id}/video.mp4` manda l'H.264 della telecamera **così com'è**:
  ffmpeg cambia solo il contenitore (`-c:v copy`, MP4 a frammenti da 250 ms), quindi il Raspberry
  quasi non lavora e il ritardo resta sotto il secondo. Prima arriva l'inizio del file (ftyp+moov),
  poi i frammenti dal primo fotogramma chiave; l'intestazione `X-Codec` dà il codec
  (`avc1.…`). Anche qui un solo ffmpeg per telecamera, condiviso, fermato 15 s dopo l'ultimo
  schermo. La pagina lo mostra con `MediaSource` (`ManagedMediaSource` su iPad) in un `<video>`,
  tenendosi sempre al presente (salta avanti se resta indietro più di 1,5 s). Se il browser non
  lo regge o la telecamera manda H.265, la pagina passa da sola alle immagini MJPEG di `/live`.
  Niente servizi esterni (go2rtc e simili non servono).
- **Brandeggio (fatto, `core/src/camptz.rs`):** in Setup → Telecamere la spunta "Ha il
  brandeggio" e l'angolo di installazione (gradi dalla prua: 0 prua, 90 dritta, 180 poppa).
  Comandi ONVIF (Tapo: porta 2020, stesso account telecamera, accesso WS-Security con impronta
  SHA-1, ora allineata a quella della telecamera): `GET /api/v1/cameras/{id}/ptz` (posizione,
  direzione stimata dalla prua = installazione + pan × 180°, posizioni salvate nella telecamera) e
  `POST` con `move` (velocità, la telecamera si ferma da sola dopo 1 s), `stop`, `home`, `preset`.
  Nella pagina: frecce da tenere premute, "Centro", le posizioni salvate e una barchetta con il
  cono di dove guarda. Taratura: Setup → Telecamere → "Questa è la prua" (`setcenter`, solo
  amministratore) ricorda la posizione attuale come dritto avanti con l'orizzonte a metà (`bowX`,
  `horizonY`); da lì "Centro", la direzione stimata e gli allarmi usano quella. Serve perché la Tapo
  non ha una posizione "casa" ONVIF e il suo centro ha il tilt alto di circa 30°. "Gira al contrario"
  (`panReverse`) per le telecamere che contano la x ONVIF verso sinistra (la Tapo C510W di prua).
- **Riconoscimento oggetti (fatto, `core/src/camvision.rs` + `vision/navigate_vision.py`):** portato da
  NavPlotter Linux ma autonomo. Un servizio a parte, `navigate-vision` (Python, acceleratore Hailo-8 con
  YOLO + NMS), chiede al core le telecamere con "Riconoscimento oggetti" acceso nel Setup, ne legge le immagini da
  `/live` (senza password) e rimanda gli oggetti con `POST /api/v1/cameras/{id}/objects` (accettato solo dal
  Raspberry stesso). Modello: il `.hef` più nuovo in `/var/lib/navigate-vision/models` con il suo `.json`
  di classi, altrimenti quello standard di hailo-models (COCO). La pagina disegna i riquadri sopra il video
  (rossi le classi "important"), con i tasti Riconoscimento, Vista notte (solo filtro sullo schermo) e
  Registra. Diviso così, il riconoscimento può passare su un'altra macchina (architettura a due macchine).
  È un aiuto a vedere, non un sistema di sicurezza.
- **Registrazioni per l'addestramento:** un fotogramma al secondo in `<dati>/recordings/` (al massimo
  un'ora, si ferma sotto i 500 MB liberi), elenco, zip ed eliminazione in Setup → Telecamere. Il percorso
  di addestramento (etichette, Colab, compilazione per Hailo) è in `training/README.md`.
- **Telecamera verso l'allarme (fatto, `core/src/camalarm.rs`):** con "Si gira da sola verso gli
  allarmi" e l'escursione del brandeggio (Setup → Telecamere, per esempio da −270° a +90° rispetto
  all'installazione), quando c'è un allarme con un punto (uomo a mare, rischio di collisione AIS/LoRa,
  ancora che ara) il core gira la telecamera che ci arriva verso quel punto (rilevamento vero − prua,
  o rotta se manca la prua) e pubblica `alarm.camera`. Ogni schermo mostra un riquadro col video e
  "Tacita" (`POST /api/v1/camalarm/silence`): la telecamera torna dov'era, come a fine allarme. Fuori
  escursione: riquadro con "fuori campo". Girata a mano durante l'allarme: vince la mano. Puntamento
  con ONVIF AbsoluteMove, o a piccoli passi guardando la posizione se la telecamera non lo accetta.
- Snapshot periodici salvati nel logbook (opzionale), registrazione su evento allarme.
- Qui prenderemo spunto da NavPlotter Linux per layout e interazioni.

---

## 7. Hardware consigliato

### 7.1 Configurazione base (Raspberry Pi)

| Componente | Consigliato | Note |
|---|---|---|
| Computer | **Raspberry Pi 5, 8 GB** | Con dissipatore attivo |
| Disco | SSD **NVMe** 256 GB (HAT M.2) | Molto più affidabile della microSD |
| Interfaccia marina | **HAT con CAN + RS-422** (es. PiCAN-M) | NMEA 2000 + NMEA 0183 in una scheda, con alimentazione dal bus |
| GPS | Ricevitore u-blox serie M9/M10 USB con antenna esterna | Indipendente dagli strumenti di bordo |
| Orologio | RTC del Pi 5 con batteria tampone | Ora corretta anche senza GPS |
| Alimentazione | Convertitore DC-DC **isolato** 12/24 V → 5 V 5 A | Con filtro e protezione da inversione |
| Schermo | Touch capacitivo 10–15", **≥ 1000 nit**, IP65 sul fronte | Leggibile al sole; HDMI + USB touch |
| Contenitore | Box IP65 ventilato, lontano dal sale diretto | |

### 7.2 Configurazione potenziata (PC x86)

Mini PC fanless **Intel N100/N150** a 12 V con Ubuntu 24.04: più potenza per carte 3D,
più flussi video e decodifica hardware delle telecamere. Stesso software, stessa UI.

### 7.3 Attuazione: luci e utenze (pannello elettrico)

Aggiornato il 2 dicembre 2026. A bordo ci sono due schede, entrambe ESP32 con Ethernet:

| Scheda | Ruolo | Canali | Percorsi |
|---|---|---|---|
| **Waveshare ESP32-S3-POE-ETH-8DI-8DO** ("8DI8DO") | master, sempre presente: le sue uscite M1…M8 le comanda l'amministratore dal Setup e può metterle nel pannello di guida | 8 uscite Darlington (assorbono fino a 500 mA), 8 ingressi optoisolati, CAN, RS485 | `io.master.do1…8`, `io.master.di1…8` |
| **Waveshare Modbus POE ETH Relay 16CH** ("modbus16relays") | estensione servizi: gli interruttori A1…A16 del pannello. Sorgente `servizi`, `kind = "modbus"` | 16 relè 10 A (NA e NC), nessun ingresso, 2 porte LAN, PoE o 7…36 V | `io.servizi.do1…16` |
| **Waveshare ESP32-S3-ETH** + BNO08x (giroscopio via cavo, `firmware/gyro-eth`) | alternativa al giroscopio Esp-Now, scelta in Setup → Configurazione → Giroscopio; IP predefinito 192.168.50.12, sorgente `giroscopio` | frasi HDM/XDR/ROT/PNVIMU su TCP 10110, corrette col montaggio come quelle della Heltec | `nav.headingMagnetic`, `nav.pitch`, `nav.roll`, `nav.rateOfTurn` |
| KinCony KC868-A16 | estensione alternativa, non collegata al core (le sue uscite restano simulate) | 16 uscite, 16 ingressi | — |

La modbus16relays (unità 1) si usa in modo trasparente: protocollo "None", porta 4196, cioè quello
di fabbrica, e il core parla Modbus RTU (con CRC) dentro la connessione TCP. Legge le 16 bobine
ogni secondo (funzione 01) e scrive una bobina quando si comanda un relè (funzione 05). Di fabbrica
la scheda sta a 192.168.1.200 (pagina web, password vuota): basta cambiarle IP (192.168.50.11/24,
gateway 192.168.50.1). Va bene anche "Modbus TCP to RTU" con la porta 502 (multi-host sì,
"Instruction Time out" 256 ms): il core sceglie RTU per ogni porta diversa dalla 502.

Il processore dei relè ha un bootloader: se all'accensione SWDIO è a massa (connettore SWD sulla
scheda; a Gianni è capitato per una sbavatura di stagno) resta nel menu "Main Menu … Execute the
user application ---- 4" e risponde "Invalid Number" a ogni richiesta. In modo trasparente il core
lo riconosce e manda "4". Il contatto DEF invece ripristina solo la parte di rete (IP 192.168.1.254).
Collegare il Pi alla scheda con uno switch: col cavo diretto Pi 5 ↔ scheda si perdeva il 40-50%
dei pacchetti. Il core scarta le risposte arrivate in ritardo e considera la scheda scollegata solo
dopo 20 s senza risposte. Le uscite A1…A16 nel pannello
diventano vere solo quando il core ha la sorgente `servizi` nel core.toml; prima restano simulate.
Da verificare sulla scheda vera: se dopo un'interruzione di corrente i relè tornano allo stato di prima.

- **Collegamento:** cavo Ethernet (più affidabile del Wi-Fi). Finché a bordo non c'è uno switch,
  si collega al Raspberry una scheda alla volta, con un cavo diretto.
- **Firmware:** un firmware nostro per ogni scheda (come quello della Heltec), senza ESPHome né
  broker MQTT: il core apre una connessione TCP verso la scheda e si scambiano righe JSON
  (stato degli ingressi e delle uscite dalla scheda, comandi dal core). Niente servizi in più sul Pi.
- **CAN della 8DI8DO:** la scheda ha un'interfaccia CAN isolata, quindi in futuro potrà leggere la
  rete NMEA 2000 al posto della HAT sul Raspberry (sempre solo in lettura).
- **Stato reale:** lo stato mostrato a schermo è quello confermato dalla scheda, non il comando
  inviato. Se una scheda non risponde, i suoi 16 canali appaiono "non disponibili".
- **Ingressi:** i 16 ingressi di ogni scheda possono leggere la conferma dei carichi (per esempio
  un sensore di corrente o un contatto ausiliario) o pulsanti fisici di riserva.
- **Da verificare sull'hardware:** il tipo di uscita della propria versione di scheda (relè a bordo
  oppure uscite a transistor per pilotare relè esterni) e la corrente massima per canale. Utenze
  forti (pompa acqua, frigorifero, proiettori) vanno su **relè di potenza dimensionati, con fusibile
  o interruttore magnetotermico per ogni circuito**, come nel quadro attuale.
- **Sicurezza:** all'avvio le uscite restano nello stato salvato; le luci di navigazione devono
  restare comandabili anche se il Raspberry si spegne (pulsanti fisici in parallelo o firmware
  della scheda che mantiene l'ultimo stato).
- **Nomi:** la pagina **Setup** del pannello assegna nome, descrizione, simbolo, ruolo (luci di
  navigazione, fanale di via, fonda) e assorbimento a ogni canale.

### 7.3.1 Impianto elettrico e Bluetooth

Nel Setup → Impianto elettrico l'amministratore descrive batterie e apparecchi di carica. I Victron
con "Dati istantanei" (Blue Smart IP22, Orion-Tr Smart, SmartSolar) si leggono senza collegarsi:
il core ascolta i loro annunci Bluetooth tramite BlueZ (D-Bus di sistema, gruppo `bluetooth`),
li decifra (AES-128 CTR) con la chiave copiata da VictronConnect e pubblica `elec.ble.<mac>.*`.
Le chiavi stanno in `setup.json` sotto `victronKeys`, si scrivono con
`PUT /api/v1/setup/victron-key` (solo amministratore) e non escono mai dal core;
`GET /api/v1/ble` dà gli apparecchi visti e i valori. L'ascolto è acceso solo se c'è almeno una
chiave o durante una ricerca dal Setup (3 minuti): la radio è la stessa del Wi-Fi del tablet.
Da verificare a bordo: permessi D-Bus del servizio, convivenza con il Wi-Fi, portata dalla
posizione del Raspberry. Tester BM6 e BMS LiTime/Redodo (protocolli non ufficiali, da progetti
open source) non trasmettono da soli: il core si collega ogni 20 secondi (GATT), chiede i dati e si
scollega, così l'app del telefono può ancora collegarsi. L'indirizzo sta nella batteria (`mac`).

### 7.4 Opzionali

Ricevitore AIS (o transponder classe B), IMU 9 assi, adattatore VE.Direct per Victron,
sensori 1-Wire per temperature, switch PoE per le telecamere, router 4G/5G.

### 7.5 Scenari di dotazione di bordo

| Scenario | Cosa c'è a bordo | Come arriva al core |
|---|---|---|
| **1. Barca senza strumenti** | Raspberry Pi + Heltec WiFi LoRa 32 V4 (GPS L76K e LoRa) via USB; facoltativo il "Giroscopio Esp-Now" (ESP32 + BNO08x, repository Esp-Now) | Heltec con firmware modem: `GPS <frase>` e pacchetti LoRa (`kind = "modem"`). Il giroscopio trasmette in ESP-NOW frasi HDM/XDR/ROT/PNVIMU: il Raspberry non sente ESP-NOW, quindi il ricevitore va aggiunto al firmware modem della V4 (da `nav_imu.h` del nodo Heltec), che le passerà come righe `IMU <frase>` (il core le gestisce già). Senza giroscopio la prua è la rotta GPS, valida solo in movimento. |
| 2. Strumenti NMEA 0183 | ecoscandaglio, log, anemometro su 0183 | adattatore USB-RS422 o gateway Wi-Fi (`serial`, `udp`, `tcp`) |
| 3. NMEA 2000 | strumenti e plotter su rete N2K | HAT CAN (fase 2) |

---

## 8. Affidabilità e sicurezza

- **Watchdog** systemd e watchdog hardware del Pi.
- **SQLite in modalità WAL** + filesystem di sistema in sola lettura.
- **Degrado elegante:** se manca un sensore, la UI lo mostra; il resto continua a funzionare.
- **Rete:** il core ascolta solo sulla LAN di bordo; accesso remoto solo via VPN (WireGuard).
- **Nessun comando attivo** (relè) senza conferma esplicita sullo schermo. Pilota automatico: i tasti vanno subito come su un telecomando (scelta di Gianni, 5 dic 2026), ma solo con i comandi accesi nel Setup e il pilota collegato; la virata va tenuta premuta 1 s.
- Navigate Core Major è un **ausilio alla navigazione**: non sostituisce le carte ufficiali né la
  guardia.

---

## 9. Struttura del repository (prevista)

```
navigate-core/
├── docs/                  documentazione (questo file)
├── ui/                    interfaccia touch (web)
│   ├── index.html
│   ├── css/
│   └── js/                moduli: store, sorgente dati, barca, carta, app
├── core/                  daemon Rust (dalla fase 1)
│   ├── core.example.toml  configurazione d'esempio (/etc/navigate/core.toml)
│   └── src/
│       ├── sources.rs     ingressi seriale/USB, UDP, TCP con riconnessione
│       ├── nmea0183.rs    parser NMEA 0183 (checksum, conversione in unità SI)
│       ├── bus.rs         ultimo valore, priorità sorgenti, scadenze
│       ├── derived.rs     vento reale, prua vera, profondità con offset, ETA
│       ├── sim.rs         simulatore NMEA (stesse frasi dei sensori veri)
│       ├── api.rs         HTTP + WebSocket, file della UI, uscita dal kiosk
│       ├── lora/          nodo LoRa Navigate/NavPlotter via Heltec modem: protocollo,
│       │                  mesh, chat, allarme CPA/TCPA, traccia
│       └── navplotter_api.rs  API JSON dei nodi NavPlotter (web app, app Android)
│                          (in seguito: nmea2000, ais, logbook)
└── deploy/                systemd, kiosk, immagine di sistema
```

---

## 10. Fasi di sviluppo

| Fase | Obiettivo | Risultato verificabile |
|---|---|---|
| **0** | Architettura + starter UI con dati simulati | Questo documento; UI navigabile nel browser |
| **1** | Core minimo: GPS + NMEA 0183 (seriale, UDP, TCP), bus dati, WebSocket, UI collegata, simulatore NMEA; Heltec modem con rete LoRa e API NavPlotter (waypoint, rotte, traccia, meteo) | Posizione, COG/SOG, prua e profondità reali sullo schermo (core e simulatore pronti; manca la prova con i sensori di bordo) |
| **2** | NMEA 2000 via SocketCAN, priorità sorgenti, vento reale calcolato, energia | Strumenti N2K di bordo visibili; vento reale corretto (**chiusa a banco il 4 dic 2026**: simulatore N2K 0.2.0 senza errori; prova in barca nella fase 6) |
| **3** | Carte offline (PMTiles + MapLibre), waypoint e rotte, giornale di bordo | Navigazione su rotta con DTW/BTW/ETA/XTE (**chiusa a banco il 4 dic 2026**; prova in mare nella fase 6) |
| **4** | Telecamere: video diretto H.264 (MP4 a frammenti, ripiego MJPEG), vista griglia e singola | Video a bassa latenza sullo schermo touch (**chiusa a banco il 4 dic 2026**; telecamere montate in barca nella fase 6) |
| **5** | Allarmi (fondale, ancora, AIS CPA/TCPA, batteria, GPS perso, arrivo al waypoint), AIS su carta con scheda al tocco; soglie in Setup → Allarmi (`core/src/alarms.rs`) | Allarme ancora funzionante in rada (**chiusa a banco il 4 dic 2026**: campanella e pagina Allarmi con Visto/Tacita/Standby/Elimina, voci nel giornale, AIS e LoRa separati nel dock; prova in rada nella fase 6; vento forte, temperatura motore e sentina rimandati) |
| **6** | **Prove a bordo e in mare** di tutto quanto fatto nelle fasi 1–5 (decisione di Gianni, 4 dic 2026) | Elenco qui sotto, spuntato in barca |
| **7** | Kiosk di produzione: overlayfs, aggiornamenti, immagine di sistema (l'avvio diretto in kiosk su Raspberry Pi OS desktop è già in `deploy/raspberry-pi/`) | Accensione → UI in < 30 s, robusto ai blackout (**chiusa a banco il 5 dic 2026**: schermo a 23 s dalla SD, core con cane da guardia, aggiornamenti da GitHub con ritorno automatico, sistema in sola lettura con dati in `/data`, copia su SD/disco USB anche dal Setup, 19 blackout dal disco USB senza danni; da rifare su SSD USB e in barca nella fase 6) |
| **8** | Integrazioni: polare (`core/src/polar.rs`), meteo Open-Meteo e file GRIB nel core (`meteo.rs`, `grib.rs`), laylines, rotta col meteo (isocrone), pilota automatico SeaTalk 1 (`autopilot.rs`) | Strumenti di prestazione e rotta col meteo sullo schermo, pilota comandabile (**chiusa a banco il 5 dic 2026**: polare in Setup → Barca con velocità obiettivo/VMG/%, previsione scaricata da sola sul Pi, GRIB1/GRIB2, laylines, isocrone anche offline; pagina e finestrella Pilota provate col pilota finto, stato anche da NMEA 2000 Raymarine. Restano: interfaccia comandi verso l'ST4000 da scegliere dopo l'adattatore Raymarine, modo Track, prova in mare nella fase 6) |
| **9** | Stato del sistema e allarmi rimasti: pagina Setup → Stato (`core/src/sysinfo.rs`: processore, temperatura, memoria, dischi, alimentazione e rallentamenti, Hailo, chi consuma, 24 ore ed eventi salvati in `<dati>/sistema.json`); allarmi vento forte (vento NMEA 2000), temperatura motore (PGN 127489 da un convertitore motore, già letti anche giri e carburante), ingressi I1…I8 della 8DI8DO con nome, soglia di intervento e tipo "pompa" (sentina); tasto Prova per ogni allarme | Capire fin dove arriva il Raspberry man mano che il core cresce; sentina e vento che suonano sugli schermi (**chiusa a banco il 5 dic 2026**: ingresso I1 sentina e tasto Prova provati da Gianni sul Pi; pompa col relè, vento vero e motore nella fase 6) |
| **10** | Prodotto separato dalle simulazioni: modalità dimostrazione (`core/src/demo.rs`) solo dall'amministratore in Setup → Sistema, spenta a ogni riavvio; fuori demo niente dati inventati (quadro elettrico "scheda non collegata", pilota finto e Prova rotta rifiutati). Demo nel Golfo di Trieste (`sim.rs`): bora, traffico AIS, barche amiche LoRa, collisione, rotta demo modificabile che diventa la rotta attiva, guida col giroscopio vero, allarme fuori rotta (`alarm.xte`), telecamere finte di prua e poppa con sagome di ogni nave. Nel prodotto: tasto 📷 Guarda nelle schede nave (carta, AIS, radar), riconoscimento Hailo solo con la telecamera a schermo, MOB una persona per volta, selettore batterie (`selector.rs`), luci della Home sulle uscite vere, testi tradotti in inglese | Demo presentabile e prodotto senza simulazioni (**chiusa a banco il 6 dic 2026**: rotta demo, fuori rotta, arrivo a Miramare e Guarda verso Albachiara/Serpico provati da Gianni sul Pi; luci della Home da provare col modulo relè; telecamera demo sulla collisione e video della demo da fare) |

Le fasi 1–5 si chiudono a banco: con simulatori (NMEA 0183, NMEA 2000, AIS, schede finte) e con
l'hardware disponibile in casa. Tutte le prove in barca e in mare sono raccolte nella fase 6:

- Sensori di bordo NMEA 0183 e GPS reale (fase 1).
- Rete NMEA 2000 vera con il convertitore Raymarine SeaTalk 1 → SeaTalk ng: vento, velocità,
  profondità (fase 2); AIS QK-A026+ sulla dorsale.
- Bluetooth vero: Victron (chiavi da VictronConnect), BM6, LiTime.
- Giroscopio montato a bordo: Setup → Giroscopio → prova, poi "Verificato".
- Estensione modbus16relays e uscite 8DI8DO collegate alle utenze vere.
- Navigazione su rotta con DTW/BTW/ETA/XTE (fase 3).
- Telecamere montate in barca, anche più di una insieme (fase 4).
- Allarme ancora in rada e allarmi di fondale, batteria, GPS perso, arrivo al waypoint e AIS (fase 5).
- Avvio del Raspberry con l'impianto di bordo (accensione, spegnimento, blackout); la versione
  definitiva del kiosk (fase 7, sistema protetto su SSD USB) si riprova in barca.
- Allarmi vento forte col vento vero, sentina col contatto del relè della pompa sulla 8DI8DO,
  temperatura motore quando ci sarà il convertitore NMEA 2000 (fase 9).
- Pilota automatico ST4000 collegato davvero (stato e comandi), laylines e rotta col meteo in
  navigazione (fase 8).
- Luci della Home (A vela, motore, fonda) sui fanali veri tramite modbus16relays (fase 10).
