# Firmware 8DI8DO (scheda master)

Per la **Waveshare ESP32-S3-POE-ETH-8DI-8DO**: 8 ingressi optoisolati, 8 uscite Darlington
(assorbono verso massa fino a 500 mA, con diodo di ricircolo), Ethernet W5500 con PoE.
Espone ingressi e uscite al core di Navigate via Ethernet. Le uscite per ora non compaiono nel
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
