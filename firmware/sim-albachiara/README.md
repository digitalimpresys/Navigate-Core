# Simulatore di barca "Albachiara"

Terza barca simulata, copia di `sim-barca-serpico` (repository `navplotter-tdeck-plus`, commit 5e25168),
con nome diverso e scenari che **girano intorno** al plotter. Serve a provare ricezione LoRa,
visualizzazione e allarme di collisione di Navigate Core Major e dei plotter NavPlotter senza una seconda barca.

Scheda: **Heltec WiFi LoRa 32 V3 (868 MHz)**. I pacchetti sono segnati come **simulati**.

## Come funziona

1. All'accensione cerca un modulo GPS sui pin 47 (TX) e 48 (RX). Il punto di riferimento è il proprio
   fix GPS; senza GPS usa la posizione ricevuta dal plotter (una barca vera, non un altro simulatore).
2. Trasmette ogni 10 secondi nome, posizione, rotta e velocità.

Il tasto **PRG** cambia scenario:

| Scenario | Cosa fa |
|---|---|
| GIRO 0.3 | gira intorno al riferimento a 0,3 miglia, 5 nodi, senso orario (un giro ogni ~23 minuti) |
| GIRO 0.15 | gira intorno a 0,15 miglia, 4 nodi (un giro ogni ~14 minuti) |
| COLLISIONE | parte a 0,6 miglia a sud-est e punta dritto sul plotter a 5 nodi |
| GPS REALE | trasmette posizione, rotta e velocità vere del GPS |

Il cerchio segue il riferimento se questo si sposta.

## Compilare e caricare

```
cd firmware/sim-albachiara
~/.platformio/penv/bin/pio run -t upload
~/.platformio/penv/bin/pio device monitor
```

Potenza: `SIM_TX_POWER_DBM` in cima a `src/main.cpp` (22 dBm; per le prove sul tavolo bastano 2).
Mai trasmettere senza antenna.
