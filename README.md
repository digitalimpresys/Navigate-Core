# Navigate Core

Sistema di bordo autonomo per barca: un **core server** che gira in locale su Raspberry Pi
o Linux (Ubuntu/Debian) e un'**interfaccia interamente touch** in stile infotainment
automobilistico, con la barca a vela disegnata al centro dello schermo.

Non dipende da OpenCPN né da SignalK: parser NMEA, modello dati e protocollo verso la UI
sono del progetto.

![Pagina di avvio con le luci di navigazione](docs/screenshots/avvio-notte.png)

![Navigazione, tema notte](docs/screenshots/navigazione-notte.png)

## Stato

- **Fase 0** (completata): architettura, interfaccia touch, pannello elettrico, kiosk su Raspberry Pi.
- **Fase 1** (in corso): core in Rust che legge GPS e strumenti NMEA 0183 (USB/seriale, UDP, TCP)
  e li manda all'interfaccia via WebSocket. Include un simulatore NMEA.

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
gateway UDP o TCP, la Heltec V4/V2 con il firmware modem (righe `GPS <frase>`), con una priorità per sorgente. Senza file di configurazione parte il simulatore.

| Comando | A cosa serve |
|---|---|
| `curl localhost:8080/api/v1/info` | sorgenti collegate, frasi ricevute, errori |
| `curl localhost:8080/api/v1/state` | ogni valore con sorgente ed età |
| `navigate-core parse < log.nmea` | mostra cosa capisce il core di un log NMEA |
| `cargo test` (in `core/`) | prove del parser, del bus e del vento reale |

### Heltec, rete LoRa e web app NavPlotter

Con una Heltec V4/V2 con il firmware modem collegata via USB (`kind = "modem"`), il core fa da
nodo Navigate/NavPlotter: GPS della V4, barche vicine con allarme di collisione, ritrasmissione
mesh, chat. Risponde alla stessa API JSON dei nodi (`/api/state`, `/api/userdata`,
`/api/messages`, `/api/track`, `/meteo`...), quindi la web app NavPlotter è servita così com'è su
`/navplotter/` (pulsante **Rotte** nella plancia): waypoint e rotte, traccia e GPX, MOB, ancora,
meteo e pianificazione con le isocrone. Le stesse API servono l'app Android.

Frasi NMEA 0183 gestite: RMC, GLL, GGA, GSA, VTG, HDT, HDG, HDM, VHW, DPT, DBT, MWV, VWR,
MWD, MTW, MTA, MDA, XDR (rollio, beccheggio, pressione), RSA, ROT, RMB. Il core calcola
vento reale, prua vera da magnetica, profondità con offset ed ETA.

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

## Avvio automatico su Raspberry Pi

Per far partire il Raspberry direttamente sull'infotainment (Raspberry Pi OS Bookworm con desktop):

```bash
git clone https://github.com/digitalimpresys/navigate-core.git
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
| Aggiornare dopo `git pull` | `./deploy/raspberry-pi/install.sh` |
| Uscire dal kiosk (fino al prossimo avvio) | Plancia > Impostazioni > **Esci al desktop**, oppure tieni premuto il logo Navigate per 1,5 s; da SSH `/opt/navigate-core/navigate-kiosk.sh stop` |
| Riaprire il kiosk | menu del desktop > **Navigate Core** |
| Stato del server | `systemctl status navigate-core` · log: `journalctl -u navigate-core -f` |
| Configurare i sensori | `sudo nano /etc/navigate/core.toml` poi `sudo systemctl restart navigate-core` |
| Togliere l'avvio automatico | `./deploy/raspberry-pi/uninstall.sh` |

Parametri utili nell'indirizzo:

| Parametro | Effetto |
|---|---|
| `?theme=day` / `night` / `red` | Tema giorno, notte, notte rossa |
| `nav.html?app=instruments` | Apre direttamente un'app della plancia (`nav`, `instruments`, `cameras`, `energy`, `anchor`, `settings`) |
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
ui/nav.html            plancia: barca, carta, strumenti, energia
ui/panel.html          pannello elettrico: 32 interruttori (2 schede KC868-A16), strumenti, selettore
ui/panel-setup.html    setup del pannello: nomi e simboli dei 32 canali
ui/js/osk.js           tastiera a schermo italiana per il kiosk (disattivabile con ?osk=0)
ui/css/app.css         temi e layout
ui/js/main.js          avvio e collegamento dei dati
ui/js/store.js         stato dei dati (snapshot/delta, scadenza dei valori)
ui/js/mock-source.js   simulatore, stesso formato messaggi del core
ui/js/ws-source.js     collegamento WebSocket al core
ui/navplotter/         web app NavPlotter (copia da Navplotter-Linux): carta, rotte, meteo, chat
ui/js/source.js        scelta automatica della sorgente (core o simulazione nel browser)
ui/js/boat.js          scena della barca a vela vista dall'alto (SVG)
ui/js/boat3d.js        barca a vela 3D e luci COLREG (three.js)
ui/js/home.js          logica della pagina di avvio
ui/js/circuits.js      circuiti del quadro: canali A1–A16 e B1–B16, valori predefiniti
ui/js/electrical-source.js  quadro elettrico simulato (elec.*, lights.nav.*)
ui/vendor/three/       three.js r170 (MIT), incluso per l'uso offline
deploy/raspberry-pi/   installazione, server dell'interfaccia e avvio automatico in modalità kiosk
ui/js/chart.js         carta semplificata (sarà MapLibre in fase 3)
ui/js/world.js         geografia della simulazione
ui/js/units.js         conversioni SI → nodi/gradi/miglia
```

> Navigate Core è un ausilio alla navigazione e non sostituisce le carte ufficiali.
