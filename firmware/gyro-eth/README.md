# Firmware giroscopio via cavo (gyro-eth)

Per la **Waveshare ESP32-S3-ETH** (anche la versione PoE, ESP32-S3-POE-ETH) con un sensore
**BNO08x** (BNO085/BNO086, GY-BNO08X) su I2C. Fa le stesse cose del "Giroscopio Esp-Now"
(repository Esp-Now, `giroscopio-bno08x`), ma manda i dati al core col **cavo di rete** invece
che senza fili attraverso la Heltec. Calcoli e frasi sono gli stessi: il montaggio si regola
dalla pagina Setup → Giroscopio come per l'altro.

## Collegamenti

| BNO08x | ESP32-S3-ETH |
|--------|--------------|
| VIN    | 3V3          |
| GND    | GND          |
| SDA    | GPIO16       |
| SCL    | GPIO17       |

GPIO16 e 17 sono sul connettore e non hanno altri ruoli (W5500 su GPIO 9-14, scheda SD su 4-7,
telecamera su 1-3, 15, 18, 38-48, LED RGB su 21). Il sensore risponde a 0x4A (Adafruit) o
0x4B (SparkFun): il firmware prova entrambi e, se non lo trova, scrive sulla seriale cosa c'è
sul bus I2C; lo cerca di nuovo ogni 3 secondi senza fermare l'Ethernet.

LED RGB: **rosso** sensore assente, **blu** sensore ok e nessuno collegato, **verde** trasmette.

## Rete

IP fisso predefinito `192.168.50.12/24` (la rete di bordo sul cavo: Raspberry `.1`, 8DI8DO
`.10`, relè 16 `.11`), server TCP sulla porta **10110**, fino a 3 client insieme (il core e,
per esempio, un portatile con OpenCPN). Si cambia dalla seriale USB (115200):
`ip 192.168.50.20 255.255.255.0`, oppure `ip auto` per il DHCP; la scheda si riavvia e ricorda
l'indirizzo. `stato` scrive IP, collegamento, sensore e calibrazione.

## Frasi (NMEA 0183, 10 volte al secondo)

```
$HCHDM,231.4,M*hh                       prua magnetica
$IIXDR,A,2.3,D,PITCH,A,-12.1,D,ROLL*hh  beccheggio e rollio (gradi)
$TIROT,35.2,A*hh                        accostata (gradi al minuto, + = a dritta)
$PNVIMU,1234,3*hh                       contatore, calibrazione 0-3
$PNVETH,0.1.0,<mac>,<ip>,<1|0>*hh       a ogni collegamento e ogni 2 s: scheda e sensore (1 = trovato)
```

## Nel core

Setup → Configurazione → Giroscopio: **Sì**, poi **ESP32-S3-ETH (cavo Ethernet)** e l'IP
della scheda. Il core si collega da solo (sorgente `giroscopio`); con il giroscopio via cavo
scelto, quello senza fili ricevuto dalla Heltec non conta. La pagina Giroscopio mostra solo
l'allineamento (l'associazione serve solo alla Heltec).

## Compilare e caricare

```
pio run -d firmware/gyro-eth -t upload
```

Collegare la USB-C all'iMac.
