# Navigate Core

Sistema di bordo autonomo per barca: un **core server** che gira in locale su Raspberry Pi
o Linux (Ubuntu/Debian) e un'**interfaccia interamente touch** in stile infotainment
automobilistico, con la barca a vela disegnata al centro dello schermo.

Non dipende da OpenCPN né da SignalK: parser NMEA, modello dati e protocollo verso la UI
sono del progetto.

![Navigazione, tema notte](docs/screenshots/navigazione-notte.png)

## Stato

**Fase 0** — architettura e starter dell'interfaccia con dati simulati.
Vedi [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) per stack, bus dati, hardware e fasi.

## Provare l'interfaccia

Non servono dipendenze: basta un server HTTP statico (i moduli ES non si aprono da `file://`).

```bash
cd ui
python3 -m http.server 8080
# poi aprire http://localhost:8080
```

Parametri utili nell'indirizzo:

| Parametro | Effetto |
|---|---|
| `?theme=day` / `night` / `red` | Tema giorno, notte, notte rossa |
| `?app=instruments` | Apre direttamente un'app (`nav`, `instruments`, `cameras`, `energy`, `anchor`, `settings`) |
| `?ws=ws://host:8080/api/v1/stream` | Usa il core reale invece della simulazione (fase 1) |

La simulazione è accelerata (1 s reale = 30 s di navigazione) e usa una geografia
inventata: una barca percorre una rotta attorno all'"Isola Grande", con vento, profondità,
energia e due bersagli AIS.

## Struttura

```
docs/ARCHITECTURE.md   architettura e piano di sviluppo
ui/index.html          shell dell'interfaccia touch
ui/css/app.css         temi e layout
ui/js/main.js          avvio e collegamento dei dati
ui/js/store.js         stato dei dati (snapshot/delta, scadenza dei valori)
ui/js/mock-source.js   simulatore, stesso formato messaggi del core
ui/js/ws-source.js     collegamento WebSocket al core
ui/js/boat.js          scena della barca a vela (SVG)
ui/js/chart.js         carta semplificata (sarà MapLibre in fase 3)
ui/js/world.js         geografia della simulazione
ui/js/units.js         conversioni SI → nodi/gradi/miglia
```

> Navigate Core è un ausilio alla navigazione e non sostituisce le carte ufficiali.
