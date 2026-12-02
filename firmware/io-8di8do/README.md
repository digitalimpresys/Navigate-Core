# Firmware 8DI8DO (scheda master)

Per la **Waveshare ESP32-S3-POE-ETH-8DI-8DO**: 8 ingressi optoisolati, 8 uscite Darlington
(assorbono verso massa fino a 500 mA, con diodo di ricircolo), Ethernet W5500 con PoE.
Espone ingressi e uscite al core di Navigate via Ethernet. Le uscite per ora non compaiono nel
pannello elettrico.

## Comportamento

- All'accensione **tutte le uscite sono spente**. Cambiano solo su comando del core
  (o dalla seriale, per la prova a banco).
- Se il core si scollega le uscite **restano come sono**.
- Ingressi con antirimbalzo di 20 ms.

## Rete

IP fisso predefinito `192.168.50.10/24` (rete a parte sul cavo diretto verso il Raspberry, che prende `192.168.50.1`), porta TCP **4210**. Si cambia dalla seriale USB
(115200): `ip 10.10.0.2 255.255.255.0`, oppure `ip auto` per il DHCP. La scheda si riavvia e
ricorda l'indirizzo.

## Protocollo (righe JSON)

Dalla scheda:

```
{"t":"hello","board":"8di8do","fw":"0.1.0","mac":"..","ip":".."}
{"t":"state","di":"00000000","do":"00000000","up":1234}
```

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

Da verificare a banco: la polarità delle uscite (se `do 1 on` spegne il LED invece di accenderlo,
si compila con `-DDO_ACTIVE_HIGH=0`).
