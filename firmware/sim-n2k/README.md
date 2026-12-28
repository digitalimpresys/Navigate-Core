# Simulatore NMEA 2000 (ESP32 + SN65HVD230)

Una ESP32 che trasmette sulla rete CAN gli stessi messaggi NMEA 2000 che manderebbero gli
strumenti di una barca a vela: vento apparente, profondità, velocità sull'acqua, prua,
angolo di barra, temperatura dell'acqua, batteria, sbandamento. Serve per provare a banco la
lettura NMEA 2000 di Navigate Core Major e il ponte NMEA 2000 → ESP-NOW del nodo Heltec (repository
Esp-Now, cartella `ponte-nmea2000`), prima di avere gli strumenti veri.

> **Solo per prove a banco.** Non collegarlo mai alla rete NMEA 2000 o SeaTalk ng della barca:
> manderebbe dati finti agli strumenti e al pilota automatico. Sulla rete si presenta come
> "SIMULATORE N2K".

## Collegamenti

| ESP32 | SN65HVD230 |
|---|---|
| 3V3 | 3V3 |
| GND | GND |
| GPIO5 | CTX (D) |
| GPIO4 | CRX (R) |

Non usare i piedini marcati **RX** e **TX** (RX0/TX0) della scheda: sono la seriale dell'USB e
con il modulino collegato lì la ESP32 non si avvia e non si riesce a caricarla. Sulla
ESP32-WROOM-32 di AZ-Delivery i piedini giusti sono marcati **D5** e **D4**.

Dal modulino al Raspberry (Waveshare RS485 CAN HAT): **CANH con H**, **CANL con L** e un
**GND in comune**. Servono 120 Ω a ciascun capo del cavo: a tutto spento, tra CANH e CANL si
devono misurare circa 60 Ω. Velocità 250 kbit/s.

## Compilare e caricare

```bash
pio run -d firmware/sim-n2k -t upload
pio device monitor -b 115200
```

Per un'altra scheda o altri piedini basta aggiungere un ambiente in `platformio.ini` con i
propri `ESP32_CAN_TX_PIN` e `ESP32_CAN_RX_PIN`.

## Stato del CAN

Ogni 5 secondi, sotto i valori, il simulatore scrive una riga `CAN:` con lo stato del cavo:
`ok`, `nessuno risponde` (nessuna scheda conferma i messaggi: fili CAN-H/CAN-L, GND comune,
resistenze da 120 Ω), `errori sul cavo` o `BUS OFF`. Dopo un bus off riparte da solo (dalla
0.2.0), senza staccare l'USB. Se dopo un bus off la trasmissione resta bloccata per 5 secondi, la
ESP32 si riavvia (dalla 0.3.1): posizione e navi AIS tornano spente, come all'accensione.

## Comandi dal monitor seriale

| Comando | Effetto |
|---|---|
| `stato` | scrive i valori che sta trasmettendo |
| `calma` / `vento` | poco vento (3 nodi) oppure vento normale (12 nodi con raffiche) |
| `pos on` / `pos off` | accende o spegne posizione, COG e SOG (spenti all'avvio) |
| `ais <lat> <lon>` | accende due navi AIS finte attorno a quel punto (es. `ais 45.4370 12.3330`, la posizione della propria barca): una nave classe A che arriva da ovest a 12 nodi e passa sul punto, e una barca a vela classe B che gli gira attorno a 0,8 miglia |
| `ais on` / `ais off` | accende (attorno all'ultimo punto dato) o spegne le navi AIS (spente all'avvio) |

La posizione è spenta all'avvio per non mescolarsi con il GPS vero del plotter; quando è
accesa è una posizione inventata, lontana da ogni costa.

## Messaggi trasmessi

| PGN | Contenuto | Frequenza |
|---|---|---|
| 130306 | vento apparente | 10 Hz |
| 127250 | prua magnetica | 10 Hz |
| 127251 | velocità di accostata | 10 Hz |
| 127257 | sbandamento e beccheggio | 10 Hz |
| 127245 | angolo di barra | 10 Hz |
| 128267 | profondità (offset 0,4 m) | 1 Hz |
| 128259 | velocità sull'acqua | 1 Hz |
| 130316 | temperatura dell'acqua | 1 Hz |
| 127508 | batteria | 1 Hz |
| 130316, 130314 | temperatura dell'aria, pressione atmosferica | 1 Hz |
| 129038, 129039 | navi AIS, posizione classe A e B (solo con `ais`) | ogni 3 s |
| 129794, 129809, 129810 | navi AIS, dati statici (solo con `ais`) | ogni 30 s |
| 129025, 129026 | posizione, COG e SOG (solo con `pos on`) | 10 Hz |
