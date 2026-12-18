# Firmware 8DI8DO (scheda master)

Per la **Waveshare ESP32-S3-POE-ETH-8DI-8DO**: 8 ingressi optoisolati, 8 uscite Darlington
(assorbono verso massa fino a 500 mA, con diodo di ricircolo), Ethernet W5500 con PoE.
Espone ingressi e uscite al core di Navigate via Ethernet; dalla 0.3.0 riceve anche giroscopio e Heltec in ESP-NOW. Le uscite per ora non compaiono nel
pannello elettrico.

## Comportamento

- Le uscite cambiano solo su comando del core (o dalla seriale, per la prova a banco).
- Dalla 0.2.0 la scheda **ricorda lo stato delle uscite** (flash NVS, scritta solo quando cambia)
  e lo rimette all'accensione, anche dopo una mancanza di corrente e con il Raspberry spento:
  router, switch e altre parti vitali restano accese. La prima volta partono tutte spente.
- Se il core si scollega le uscite **restano come sono**.
- Ingressi con antirimbalzo di 20 ms.

## Rete

IP fisso predefinito `192.168.50.10/24` (rete a parte sul cavo diretto verso il Raspberry, che prende `192.168.50.1`), porta TCP **4210**. Si cambia dalla seriale USB
(115200): `ip 10.10.0.2 255.255.255.0`, oppure `ip auto` per il DHCP. La scheda si riavvia e
ricorda l'indirizzo.

## Ricevitore ESP-NOW: giroscopio e Heltec senza fili (dalla 0.3.0)

La scheda ascolta in **ESP-NOW** sul canale 1, con la radio WiFi del suo ESP32-S3 (nessuna rete WiFi):

- il **giroscopio Esp-Now** (ESP32 + BNO08x, frasi HDM, XDR, ROT, PNVIMU);
- la **Heltec V4/V2** con il firmware modem 0.4.0 o successivo, che le manda via radio le righe che manderebbe
  sul cavo USB (GPS, pacchetti LoRa) e riceve i comandi del core.

Tutto passa al core su una **seconda porta TCP, la 4211**, con lo stesso protocollo a righe della USB del modem
(`firmware/heltec-modem/README.md`): il core la vede come una Heltec collegata. Nel Setup, alla Heltec,
**"Senza fili: ESP-NOW tramite la 8DI8DO"** (si usa l'IP della 8DI8DO impostato nella sua scheda).

| Riga sulla 4211 | Significato |
|---|---|
| `READY`, `RX`, `TXOK`, `GPS ...` | dalla Heltec, tali e quali |
| `IMU <frase>` | dal giroscopio |
| `# hub 8di8do espnow on heltec <MAC> up\|down gyro <MAC>` | alla connessione del core |
| `# hub: Heltec linked` / `# hub: Heltec lost` | la Heltec si sente / non si sente più (6 s) |
| `TX`, `INFO`, `DUTY?` dal core | vanno alla Heltec; senza Heltec a un `TX` si risponde subito `TXERR link` |
| `IMU?`, `IMU PAIR`, `IMU MAC <mac>` dal core | il giroscopio della scheda (risposte `# imu ...`) |
| `LINK?`, `LINK PAIR`, `LINK MAC <mac>` dal core | la Heltec agganciata (`# link on\|off ...`) |

**Aggancio**: la prima volta la scheda si aggancia al primo giroscopio che manda `$PNVIMU` e alla prima Heltec
che si fa sentire, e li ricorda (NVS); da allora ascolta solo loro. La scheda manda un faro ogni secondo: è così
che la Heltec la trova. Il comando `stato` sulla seriale USB mostra giroscopio e Heltec.

**Antenna**: quella sul circuito dell'ESP32-S3. Chiusa in una scatola di metallo la portata ESP-NOW cala molto:
meglio una scatola di plastica, o la scheda fuori dal quadro metallico.

## CAN (NMEA 2000)

Il CAN isolato della scheda (TX GPIO2, RX GPIO3) legge la rete NMEA 2000 a 250 kbit/s e passa
ogni frame al core sulla stessa connessione, come riga `C <id> <dati>`. Così il Raspberry non ha
più bisogno della HAT CAN. **Solo ricezione:** la scheda non trasmette messaggi e non chiede un
indirizzo; dà solo il bit di conferma (ACK) previsto dal CAN, come ogni strumento in ascolto.

Collegamento: CANH con CANH, CANL con CANL, più la massa. La rete va chiusa ai due capi con
120 Ω (circa 60 Ω misurati tra CANH e CANL a tutto spento).

## Protocollo (righe JSON)

Dalla scheda:

```
{"t":"hello","board":"8di8do","fw":"0.1.0","mac":"..","ip":".."}
{"t":"state","di":"00000000","do":"00000000","up":1234,"can":"ok","canFrames":5120}
C 09FD0223 018A02FCE002FFFF
```

`can` vale `ok`, `passive`, `bus-off`, `recovering` oppure `off`.

`di` e `do` sono 8 caratteri, il primo è il canale 1. Lo stato arriva a ogni cambio e ogni secondo.

Dal core:

```
{"t":"do","ch":3,"on":true}
{"t":"get"}
```

## Seriale

`stato`, `do <1-8> on|off`, `ip ...`, `ip auto`.

## Compilare e caricare

```
pio run -d firmware/io-8di8do -t upload
```

Collegare la USB-C all'iMac. Prima di sovrascrivere il programma che c'è sulla scheda, salvarne
una copia completa (16 MB).

Polarità delle uscite verificata a banco: sull'expander un bit basso accende l'uscita
(`DO_ACTIVE_HIGH=0`, il valore predefinito). Con la polarità sbagliata, all'accensione tutte le
uscite sarebbero attive.
