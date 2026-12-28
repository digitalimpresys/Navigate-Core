# Modem Heltec per Navigate Core Major

Firmware per **Heltec WiFi LoRa 32 V4** (ESP32-S3 + SX1262, GPS L76K) e **V2** (ESP32 + SX1276), collegata
via USB al Raspberry Pi. La scheda fa da radio per Navigate Core Major: riceve ogni pacchetto LoRa sul canale delle
barche (869,525 MHz, SF9, BW 125 kHz, sync 0x4E, compatibile con i nodi NavPlotter) e trasmette i byte che le
manda il core. Mesh, chat, allarme di collisione e interfaccia girano nel core (`core/src/lora`).

Origine: il modem di NavPlotter Linux (versione 0.3.2), ora mantenuto qui. Navigate Core Major non dipende da
NavPlotter.

## Seriale verso il Raspberry

USB a 115200 baud, righe di testo terminate da `\n`, pacchetti in esadecimale.

| Direzione | Riga | Significato |
|---|---|---|
| modem → core | `READY <versione> <id> <MHz> <SF> <dBm>` | all'avvio e in risposta a `INFO` |
| modem → core | `RX <esadecimale> <rssi> <snr>` | pacchetto LoRa ricevuto con CRC buono |
| modem → core | `TXOK` / `TXERR <motivo>` / `BUSY` / `DUTY` | esito di una trasmissione |
| modem → core | `GPS <frase NMEA>` | solo V4: frasi RMC e GGA del modulo GPS |
| modem → core | `IMU <frase NMEA>` | frasi del giroscopio Esp-Now ricevute in ESP-NOW (HDM, XDR, ROT, PNVIMU) |
| modem → core | `N2K <frase NMEA>` | strumenti e navi AIS dal ponte NMEA 2000, ricevuti in ESP-NOW (dalla 0.6.0) |
| modem → core | `# <testo>` | diagnostica, da ignorare |
| core → modem | `TX <esadecimale>` | trasmetti questi byte (1–255) |
| core → modem | `INFO` | ripeti `READY` |
| core → modem | `DUTY?` | tempo di trasmissione usato nell'ultima ora |
| core → modem | `IMU?` | `# imu on <MAC giroscopio\|none> <frasi> <perse> <scartate> <altri trasmettitori>` |
| core → modem | `IMU PAIR` / `IMU MAC aa:bb:cc:dd:ee:ff` | dimentica il giroscopio agganciato / aggancia quello |
| core → modem | `N2K?` | `# n2k on\|off <MAC ponte\|none> <frasi> <perse> <scartate> <altri ponti>` (dalla 0.6.0) |
| core → modem | `N2K PAIR` / `N2K MAC aa:bb:cc:dd:ee:ff` | dimentica il ponte agganciato / aggancia quello |
| core → modem | `LINK?` | `# link on\|off <MAC 8DI8DO\|none> <mandati> <ripetuti> <persi> <ricevuti> <rotti>` (dalla 0.4.0) |
| core → modem | `LINK PAIR` / `LINK MAC aa:bb:cc:dd:ee:ff` | dimentica la 8DI8DO agganciata / aggancia quella |
| core → modem | `NET?` | `# net on\|off <rete\|none> <IP> <rssi> <mandati> <ricevuti>` (dalla 0.5.0) |
| core → modem | `NET SSID <rete>` / `NET PASS <password>` / `NET OFF` | entra in quella rete del P4 / cambia password / dimentica la rete |

- Limite di legge: oltre il 10% di tempo in aria nell'ultima ora il modem risponde `DUTY` e non trasmette.
- L'id del nodo è calcolato dal MAC, come sugli altri nodi ESP32.

## Giroscopio Esp-Now

Il modem ascolta il giroscopio **Esp-Now** (repository Esp-Now, `giroscopio-bno08x`: ESP32 + BNO08x in ESP-NOW
broadcast sul canale WiFi 1) e passa al core ogni frase con checksum buono come riga `IMU <frase>`. Il core le
usa per prua magnetica, beccheggio, rollio e accostata.

Il modem accetta **un solo giroscopio**: al primo avvio si aggancia al primo trasmettitore che manda `$PNVIMU`
e ne salva il MAC (`# imu paired with gyro <MAC>`). Da allora ignora gli altri dispositivi ESP-NOW. Per
cambiare giroscopio: `IMU PAIR` oppure `IMU MAC <MAC>`.

## Ponte NMEA 2000 (dalla 0.6.0)

Senza la 8DI8DO gli strumenti della barca arrivano dal **ponte NMEA 2000** (repository Esp-Now,
`ponte-nmea2000`: ESP32 + SN65HVD230, solo ascolto). Il ponte manda in ESP-NOW, canale 1, profondità, velocità
sull'acqua, vento, temperature, pressione, batteria, prua e navi AIS come frasi NMEA 0183; il modem le passa al
core come righe `N2K <frase>`. Fino alla 0.5.0 le scartava.

- **Aggancio** a un solo ponte: il primo che manda `$PNVN2K` viene salvato (`# n2k paired with bridge <MAC>`),
  così i dati di una barca vicina non finiscono sugli schermi. Per cambiarlo: `N2K PAIR` o `N2K MAC`, o il
  tasto in Setup → Configurazione → NMEA 2000.
- Il ponte manda la prua con le stesse frasi del giroscopio: il modem lo riconosce da `$PNVN2K` e non lo
  aggancia come giroscopio (prima di agganciarne uno ascolta per 2,5 secondi). Giroscopio e ponte possono
  stare accesi insieme: nel core la prua del giroscopio passa davanti.

## Senza fili, tramite la 8DI8DO (dalla 0.4.0)

Le stesse righe viaggiano anche in **ESP-NOW** (canale 1) verso la scheda **8DI8DO** (firmware `io-8di8do`
0.3.0 o successivo), che le passa al core sul cavo di rete, porta TCP **4211**. Così la Heltec può stare in
alto vicino alle antenne con la sola alimentazione (5 V); nel Setup del core, alla Heltec, si sceglie
**"Senza fili: ESP-NOW tramite la 8DI8DO"**. La USB continua a funzionare come prima.

- **Aggancio**: la 8DI8DO manda un faro ogni secondo; la prima volta il modem si aggancia al primo faro che
  sente e ne salva il MAC (`# link paired with 8DI8DO <MAC>`). Per cambiare scheda: `LINK PAIR` o `LINK MAC`.
- **Collegamento attivo** se il faro è arrivato da meno di 6 s (`# link up` / `# link lost`); senza, il modem
  non trasmette nulla in ESP-NOW. Quando si collega manda `READY`.
- Le righe lunghe (un `RX` di 255 byte sono ~530 caratteri) viaggiano in pezzi da 240 byte, numerati e
  ricomposti; ogni pezzo è confermato e ripetuto fino a 3 volte (`include/nc_link.h`, lo stesso file del
  firmware della 8DI8DO).
- Il giroscopio la 8DI8DO lo sente da sola: le righe `IMU` del modem non passano per l'ESP-NOW.

## Senza fili verso Navigate Core Basic ESP32-P4 (dalla 0.5.0)

Il P4 non sente l'ESP-NOW (il suo chip WiFi C6 non lo offre), ma ha una rete WiFi propria
(`Navigate-<nome>`, password `navigate`, 192.168.4.1). Il modem ci entra come stazione e si scambia le stesse
righe in **UDP, porta 4211**: un datagramma per ogni scrittura verso il gateway (il P4), i comandi del P4
nell'altro senso. Senza altro da dire manda `# alive` ogni 2 s. Così la Heltec può avere un alimentatore suo.

- **Aggancio**: senza una rete salvata il modem cerca le reti che cominciano con `Navigate-`, dalla più forte,
  con la password `navigate`; se il P4 risponde entro 10 s salva la rete (`# net paired with "<rete>"`),
  altrimenti prova la prossima. Per sceglierla a mano: `NET SSID <rete>`; per dimenticarla: `NET OFF`.
- La ricerca automatica si spegne appena arriva un comando dalla USB o dalla UART, o con una 8DI8DO agganciata.
- Rete salvata ma assente: nuovo tentativo ogni 30 s.
- Il giroscopio Esp-Now trasmette sul canale 1: in rete la Heltec sta sul canale della rete del P4, che è 1
  finché il P4 non entra nella rete di bordo su un altro canale. Conviene mettere il router di bordo sul canale 1.

## Caricare il firmware

Le immagini già compilate (`heltec-v4-modem.bin`, `heltec-v2-modem.bin`, da scrivere all'indirizzo 0) sono
nella pre-release `modem-<ramo>` di questo repository, prodotta dal workflow *Firmware*.

Dal Raspberry, con il servizio navigate-core fermo (la porta si apre in esclusiva):

```
python3 -m venv ~/heltec-flash/venv && ~/heltec-flash/venv/bin/pip install esptool
P=$(ls /dev/serial/by-id/*Espressif* | head -1)
sudo systemctl stop navigate-core
~/heltec-flash/venv/bin/esptool.py --chip esp32s3 -p "$P" write_flash 0x0 heltec-v4-modem.bin
sudo systemctl start navigate-core
```

Oppure da un computer con PlatformIO: `pio run -d firmware/heltec-modem -e heltec_wifi_lora_32_V4 -t upload`.
Se la V4 non si fa programmare, tieni premuto **BOOT** (PRG) mentre la colleghi.

## Note sulla V4

- Amplificatore riconosciuto da solo (GC1109 sulla V4.2, KCT8103L sulla V4.3), 22 dBm all'antenna. Mai
  trasmettere senza antenna.
- Sul Raspberry compare come `/dev/ttyACM0` (`/dev/serial/by-id/usb-Espressif...`); il core la trova da solo
  con `device = "auto"`.
- "Permission denied" sulla porta: il sistema l'ha data a un gruppo diverso da `dialout` (OpenPlotter: `plugdev`).
  `install.sh` mette la regola udev `99-navigate-heltec.rules`; su un'installazione di prima basta rilanciarlo.
- Aprire la porta può riavviare la V4: il core manda `INFO` e aspetta `READY`.
- Il core Arduino 2.0.14 ha un difetto nella USB dell'ESP32-S3: un comando arrivato durante un riavvio poteva
  bloccare per sempre la ricezione (la scheda mandava dati ma non accettava più `INFO` né `TX`). Dalla 0.3.2 il
  modem se ne accorge e legge da sé i byte rimasti (`# usb rx rescued ...`); il core in più ha un tempo massimo
  di 2 s per ogni scrittura e in caso di blocco riapre la porta.
