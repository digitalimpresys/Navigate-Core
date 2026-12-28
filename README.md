# Navigate Core Major

Sistema di bordo autonomo per barca: un **core server** che gira in locale su Raspberry Pi
o Linux (Ubuntu/Debian) e un'**interfaccia interamente touch** in stile infotainment
automobilistico, con la barca a vela disegnata al centro dello schermo.

Non dipende da OpenCPN né da SignalK: parser NMEA, modello dati e protocollo verso la UI
sono del progetto.

![Pagina di avvio con le luci di navigazione](docs/screenshots/avvio-notte.png)

![Navigazione, tema notte](docs/screenshots/navigazione-notte.png)

## Stato

- **Fase 0** (completata): architettura, interfaccia touch, pannello elettrico, kiosk su Raspberry Pi.
- **Fase 1** (quasi completa, manca la prova a bordo): core in Rust che legge GPS e strumenti
  NMEA 0183 (USB/seriale, UDP, TCP) e la Heltec con il firmware modem (GPS, rete LoRa,
  giroscopio), e li manda all'interfaccia via WebSocket. Include un simulatore NMEA. La plancia
  ha navigazione, rotte, meteo e pianificazione, barche LoRa, ancora, MOB, italiano e inglese.

Vedi [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) per stack, bus dati, hardware e fasi.

## Il core di bordo

```bash
cd core
cargo run -- --ui ../ui --sim
# poi aprire http://localhost:8080
```

Il core serve l'interfaccia e i dati sulla stessa porta. Le pagine capiscono da sole se
sono servite dal core (in alto compare **CORE**, oppure **CORE · SIM** con il simulatore)
o da un server statico (compare **SIMULAZIONE**, dati generati nel browser).

I sensori si configurano in `/etc/navigate/core.toml` (esempio commentato in
[core/core.example.toml](core/core.example.toml)): GPS USB, adattatori seriali NMEA 0183,
gateway UDP o TCP, la Heltec V4/V2 con il firmware modem (righe `GPS <frase>`), con una priorità per sorgente. Senza file di configurazione il core parte senza sorgenti. Le simulazioni si accendono solo dalla **modalità dimostrazione** (Setup → Sistema, con l'accesso dell'amministratore): su ogni schermo compare DEMO e si spegne da sola a ogni riavvio.

| Comando | A cosa serve |
|---|---|
| `curl localhost:8080/api/v1/info` | sorgenti collegate, frasi ricevute, errori |
| `curl localhost:8080/api/v1/state` | ogni valore con sorgente ed età |
| `navigate-core parse < log.nmea` | mostra cosa capisce il core di un log NMEA |
| `cargo test` (in `core/`) | prove del parser, del bus e del vento reale |

### Heltec e rete LoRa

Con una Heltec V4/V2 con il firmware modem (`firmware/heltec-modem`) collegata via USB
(`kind = "modem"`), il core fa da nodo della rete LoRa Navigate/NavPlotter: GPS della Heltec,
barche vicine con allarme di collisione, ritrasmissione mesh, chat, giroscopio BNO08x ricevuto
via ESP-NOW (prua e sbandamento). Risponde alla stessa API JSON dei nodi (`/api/state`,
`/api/userdata`, `/api/messages`, `/api/track`, `/meteo`...), usata dalla plancia e dall'app
Android. Navigate Core Major non ha bisogno di NavPlotter per funzionare.

### NMEA 2000

Con un'interfaccia CAN di Linux (per esempio il modulo **Waveshare RS485 CAN HAT**) il core
legge la rete NMEA 2000 o SeaTalk ng: vento, profondità, velocità sull'acqua, prua, assetto,
barra, posizione, COG e SOG, temperature, batteria. **Legge soltanto**: non trasmette nulla
sulla rete e non comanda il pilota automatico.

1. Attivare il modulo (una volta sola), aggiungendo in fondo a `/boot/firmware/config.txt` la
   riga adatta al quarzo della scheda (12 MHz nel modulo Waveshare recente, 8 MHz nei vecchi):
   `dtoverlay=mcp2515-can0,oscillator=12000000,interrupt=25,spimaxfrequency=2000000`,
   poi riavviare.
2. Rilanciare `./deploy/raspberry-pi/install.sh`: se trova `can0` lo accende a 250 kbit/s a
   ogni avvio (servizio `navigate-can0`).
3. Aggiungere la sorgente in `/etc/navigate/core.toml` (`kind = "can"`, vedi l'esempio) e
   riavviare il core.

Per vedere cosa capisce il core: `candump can0 | /opt/navigate-core/bin/navigate-core n2k`
(`candump` è nel pacchetto `can-utils`).

Per le prove a banco c'è un simulatore per ESP32 in [firmware/sim-n2k](firmware/sim-n2k):
quando è collegato, in alto compare **CORE · N2K SIM**. Non va mai collegato alla rete della barca.

Frasi NMEA 0183 gestite: RMC, GLL, GGA, GSA, VTG, HDT, HDG, HDM, VHW, DPT, DBT, MWV, VWR,
MWD, MTW, MTA, MDA, XDR (rollio, beccheggio, pressione), RSA, ROT, RMB. Il core calcola
vento reale, prua vera da magnetica, profondità con offset ed ETA.

## La plancia

| Sezione | Cosa mostra |
|---|---|
| **Navigazione** | Tre viste a scelta: **Bussola** (barca dall'alto, vento, sbandamento), **Strada** (barca vista da poppa e barche LoRa davanti) e **Radar LoRa**. Con una rotta attiva, in Bussola e Strada un triangolino arancione lungo il bordo in alto indica la direzione del waypoint. |
| **Rotte** | Carta con waypoint, rotte, traccia e mappe offline. La scheda **Meteo** mostra vento, corrente e temporali di Open-Meteo sulla carta; **Pianifica** simula una rotta con le previsioni, a motore o a vela con isocrone e polare della barca. |
| **Barche** | Barche sentite via LoRa, chat e allarmi. |
| **Strumenti, Energia, Telecamere, Ancora, Pannello** | Strumenti, batterie, telecamere, allarme ancora e quadro elettrico. |
| **Impostazioni** | Tema (giorno, notte, notte rossa), lingua (italiano o inglese, scelta per schermo), giroscopio, **versione installata**. |

Tre avvertenze valgono sempre:

- Strada e Radar LoRa mostrano **solo le barche che trasmettono via LoRa**. Non sono un radar:
  uno schermo vuoto non vuol dire mare libero.
- Le previsioni meteo e la pianificazione sono un aiuto e **non sostituiscono bollettini e carte
  ufficiali** né il giudizio del comandante. Servono internet per scaricarle; senza rete restano
  le ultime, con la loro data.
- Il tasto **MOB** va provato solo senza persone in acqua.

## Provare l'interfaccia

Non servono dipendenze: basta un server HTTP statico (i moduli ES non si aprono da `file://`).

```bash
cd ui
python3 -m http.server 8080
# poi aprire http://localhost:8080
```

Si apre la **pagina di avvio** con la barca 3D (trascina per ruotare, pizzica per lo zoom)
e le luci di navigazione; il pulsante **Plancia** porta alla schermata di navigazione
(`nav.html`). Da un tablet sulla stessa rete Wi-Fi: `http://<ip-del-raspberry>:8080`.

## Attivazione con codice (vendita)

Navigate Core Major parte in **modalità dimostrazione** finché non ha un codice di attivazione valido.
Il cliente legge il **codice del Pi** in Setup → Attivazione e lo manda a chi vende; chi vende crea
il codice sul suo computer con `python3 tools/licenza.py crea --pi ABCD-EFGH --mesi 12 --cliente "…"`
(la prima volta `python3 tools/licenza.py nuova-chiave`, poi la chiave pubblica va in
`core/src/licenza.rs`). Il cliente incolla il codice, accetta le condizioni d'uso e conferma le
impostazioni della barca. Il codice è firmato e si controlla sul Pi anche senza Internet; alla
scadenza la navigazione continua e si blocca solo il salvataggio del Setup. Finché nel core non c'è
una chiave pubblica l'attivazione è spenta (dal 6 dic 2026 c'è quella di Gianni).

## Avvio automatico su Raspberry Pi

Per far partire il Raspberry direttamente sull'infotainment (Raspberry Pi OS Bookworm con desktop):

```bash
git clone https://github.com/digitalimpresys/navigate-core.git   # se è privato chiede utente e token
cd navigate-core
./deploy/raspberry-pi/install.sh
sudo reboot
```

Lo script compila e installa il core come servizio `navigate-core` (sensori e interfaccia sulla porta 8080, parte al boot, con il comando locale "esci al desktop").
Serve Rust, che si installa una volta sola senza sudo:
`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y` (poi chiudere e riaprire il terminale).
Senza Rust lo script installa il server semplice della fase 0 (`navigate-ui`, dati simulati nel browser).
Inoltre attiva il login automatico al desktop, tiene lo schermo sempre acceso e apre Chromium a
schermo intero sulla pagina di avvio a ogni accensione. Se Chromium va in crash si riapre da solo; se lo chiudi con Alt+F4 resta chiuso e torni al desktop.

| Operazione | Comando |
|---|---|
| Aggiornare senza compilare | Setup → Sistema → Aggiornamenti, oppure `sudo navigate-aggiorna` |
| Repository privato: chiave per gli aggiornamenti | `sudo navigate-aggiorna --chiave` (incolla un token GitHub fine-grained di sola lettura: solo questo repository, permesso *Contents: Read-only*); `--chiave togli` la cancella |
| Aggiornare da sorgente (a barca ferma) | `cd ~/navigate-core && git pull --ff-only && ./deploy/raspberry-pi/install.sh` |
| Sapere che versione è installata | Plancia > Impostazioni > **Versione installata** (la scrive `install.sh`) |
| Uscire dal kiosk (fino al prossimo avvio) | Plancia > Impostazioni > **Esci al desktop**, oppure tieni premuto il logo Navigate per 1,5 s; da SSH `/opt/navigate-core/navigate-kiosk.sh stop` |
| Riaprire il kiosk | menu del desktop > **Navigate Core Major** |
| Stato del server | `systemctl status navigate-core` · log: `journalctl -u navigate-core -f` |
| Configurare i sensori | `sudo nano /etc/navigate/core.toml` poi `sudo systemctl restart navigate-core` |
| Togliere l'avvio automatico | `./deploy/raspberry-pi/uninstall.sh` |

Parametri utili nell'indirizzo:

| Parametro | Effetto |
|---|---|
| `?theme=day` / `night` / `red` | Tema giorno, notte, notte rossa |
| `nav.html?app=instruments` | Apre direttamente un'app della plancia (`nav`, `routes`, `boats`, `instruments`, `cameras`, `energy`, `anchor`, `settings`) |
| `?mode=sail` / `motor` / `anchor` / `off` | Pagina di avvio: combinazione di luci simulata |
| `?view=90` | Pagina di avvio: guarda la barca da quel rilevamento (0 = prua, 90 = dritta) |
| `?ws=ws://host:8080/api/v1/stream` | Usa un core su un altro indirizzo |
| `?mock=1` | Forza la simulazione nel browser anche se c'è il core |

La simulazione nel browser è accelerata (1 s reale = 30 s di navigazione) e usa una geografia
inventata: una barca percorre una rotta attorno all'"Isola Grande", con vento, profondità,
energia e due bersagli AIS.

## Struttura

```
docs/ARCHITECTURE.md   architettura e piano di sviluppo
core/                  core di bordo in Rust: NMEA 0183, bus dati, WebSocket, simulatore
core/core.example.toml configurazione d'esempio (sensori, simulatore)
core/src/lora/         nodo LoRa: protocollo, mesh, chat, allarme di collisione, traccia
ui/index.html          pagina di avvio (barca 3D e luci di navigazione)
ui/nav.html            plancia: navigazione, rotte, barche, strumenti, energia, ancora, impostazioni
ui/panel.html          pannello elettrico: 32 interruttori (2 schede KC868-A16), strumenti, selettore
ui/panel-setup.html    setup del pannello: nomi e simboli dei 16 canali
ui/js/osk.js           tastiera a schermo italiana, spenta di default (Impostazioni > Tastiera a schermo, o ?osk=1)
ui/js/orient.js        orientamento di carta e radar: nord, prua o rotta in alto
ui/css/app.css         temi e layout
ui/js/main.js          avvio e collegamento dei dati
ui/js/store.js         stato dei dati (snapshot/delta, scadenza dei valori)
ui/js/mock-source.js   simulatore, stesso formato messaggi del core
ui/js/ws-source.js     collegamento WebSocket al core
ui/js/navviews.js      viste Strada e Radar LoRa, sbandamento
ui/js/sternview.js     barca 3D vista da poppa per la Strada
ui/js/routes.js        vista Rotte: waypoint, rotte, traccia, mappe
ui/js/map.js           carta con mappe offline
ui/js/meteo.js         meteo Open-Meteo sulla carta e pianificazione (isocrone, polare)
ui/js/boats.js         barche LoRa e chat
ui/js/anchor.js        allarme ancora
ui/js/safety.js        MOB e allarmi
ui/js/i18n.js          lingua: italiano (base) e inglese (i18n-en.js)
firmware/heltec-modem/ firmware modem per la Heltec (GPS, LoRa, giroscopio via ESP-NOW)
firmware/gyro-eth/     giroscopio via cavo: ESP32-S3-ETH + BNO08x, NMEA su TCP 10110
firmware/sim-albachiara/ barca simulata LoRa per le prove a banco
firmware/sim-n2k/       simulatore NMEA 2000 per ESP32 (prove a banco)
core/src/nmea2000.rs   decodifica NMEA 2000 (solo lettura, via SocketCAN)
ui/js/source.js        scelta automatica della sorgente (core o simulazione nel browser)
ui/js/boat.js          scena della barca a vela vista dall'alto (SVG)
ui/js/boat3d.js        barca a vela 3D e luci COLREG (three.js)
ui/js/home.js          logica della pagina di avvio
ui/js/circuits.js      circuiti del quadro: canali A1–A16 e B1–B16, valori predefiniti
ui/js/electrical-source.js  quadro elettrico simulato (elec.*, lights.nav.*)
ui/vendor/three/       three.js r170 (MIT), incluso per l'uso offline
deploy/raspberry-pi/   installazione, server dell'interfaccia e avvio automatico in modalità kiosk
ui/js/chart.js         carta semplificata della simulazione
ui/js/world.js         geografia della simulazione
ui/js/units.js         conversioni SI → nodi/gradi/miglia
```

> Navigate Core Major è un ausilio alla navigazione: non sostituisce le carte ufficiali, i bollettini
> meteo, gli strumenti di sicurezza né la vigilanza a vista.
