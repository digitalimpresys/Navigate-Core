// Ponte NMEA 2000 (repository Esp-Now, cartella ponte-nmea2000, dalla 0.6.0): un ESP32 con un transceiver CAN
// ascolta la rete NMEA 2000 della barca senza trasmettere nulla e manda in ESP-NOW broadcast, canale 1, quello
// che legge come frasi NMEA 0183 con checksum:
//   $IIDPT $IIVHW $IIMWV $IIMWD $IIMTW $IIXDR   una volta al secondo: strumenti
//   $PNVN2K,<contatore>,<messaggi al secondo>   una volta al secondo: "ci sono"
//   !AIVDM,...                                  navi AIS, appena arrivano
//   $HCHDM $IIXDR $TIROT $PNVIMU                10 volte al secondo, se in rete c'è la prua: come un giroscopio
// Il modem le passa al core come righe "N2K <frase>" ($PNVIMU no: il ponte non è un giroscopio).
// Aggancio, come per il giroscopio: il primo che manda $PNVN2K viene salvato (NVS) e da allora si ascolta solo
// lui, così il ponte di una barca vicina non finisce sugli schermi. "N2K PAIR" lo dimentica e aspetta il
// prossimo, "N2K MAC aa:bb:cc:dd:ee:ff" lo imposta, "N2K?" risponde
// "# n2k on|off <mac|none> <frasi> <perse> <scartate> <altri ponti>".
// Un ponte manda anche $PNVIMU: modem_imu.h non deve agganciarlo come giroscopio (imuNotGyro).
#pragma once
#include <Arduino.h>
#include <Preferences.h>
#include "modem_imu.h"

#define N2K_QUEUE 24          // un pacchetto ne porta fino a 8

static char n2kQueue[N2K_QUEUE][IMU_LINE];
static volatile uint8_t n2kHead = 0, n2kTail = 0;
static volatile uint32_t n2kSentences = 0, n2kDropped = 0, n2kBad = 0, n2kForeign = 0;
static portMUX_TYPE n2kMux = portMUX_INITIALIZER_UNLOCKED;
static uint8_t n2kMac[6];             // il ponte agganciato
static volatile bool n2kPaired = false, n2kSaveMac = false;

static bool n2kWanted(const char* s) {
  if(strncmp(s, "$PNVN2K,", 8) == 0 || strncmp(s, "!AIVDM,", 7) == 0) return true;
  if(s[0] != '$' || strlen(s) < 7 || s[6] != ',') return false;
  static const char* const kinds[] = {"DPT", "VHW", "MWV", "MWD", "MTW", "XDR", "HDM", "ROT"};
  for(const char* k : kinds) if(strncmp(s + 3, k, 3) == 0) return true;
  return false;
}

static void n2kPush(const char* line) {
  portENTER_CRITICAL(&n2kMux);
  uint8_t next = (n2kHead + 1) % N2K_QUEUE;
  if(next == n2kTail) {
    n2kDropped++;
  } else {
    strcpy(n2kQueue[n2kHead], line);
    n2kHead = next;
    n2kSentences++;
  }
  portEXIT_CRITICAL(&n2kMux);
}

// Dal task del WiFi, prima di imuOnRecv: vero se il pacchetto è di un ponte NMEA 2000 (e quindi non va
// guardato come giroscopio). I pacchetti "bussola" di un ponte ancora sconosciuto non si riconoscono: li
// ferma modem_imu.h, che prima di agganciare un giroscopio aspetta di essere sicuro.
static bool n2kOnRecv(const uint8_t* mac, const uint8_t* data, int len) {
  if(len <= 0) return false;
  const bool mine = n2kPaired && memcmp(mac, n2kMac, 6) == 0;
  char buf[251];
  len = min(len, 250);
  memcpy(buf, data, len);
  buf[len] = '\0';
  if(!mine) {
    // La frase $PNVN2K dice che è un ponte: deve essere intera e col checksum buono
    const char* p = strstr(buf, "$PNVN2K,");
    if(!p) return false;
    char id[40];
    size_t n = strcspn(p, "\r\n");
    if(n >= sizeof(id)) return false;
    memcpy(id, p, n);
    id[n] = '\0';
    if(!imuChecksumOk(id)) return false;
    imuNotGyro(mac);
    if(n2kPaired) { n2kForeign++; return true; }
    memcpy(n2kMac, mac, 6);
    n2kPaired = true;
    n2kSaveMac = true;
  }
  char* save = nullptr;
  for(char* line = strtok_r(buf, "\r\n", &save); line; line = strtok_r(nullptr, "\r\n", &save)) {
    if(strncmp(line, "$PNVIMU,", 8) == 0) continue;
    if(strlen(line) >= IMU_LINE || !imuChecksumOk(line) || !n2kWanted(line)) { n2kBad++; continue; }
    n2kPush(line);
  }
  return true;
}

static void n2kBegin() {
  Preferences prefs;
  if(!prefs.begin("n2k", true)) return;
  n2kPaired = prefs.getBytes("mac", n2kMac, 6) == 6;
  prefs.end();
  if(n2kPaired) imuNotGyro(n2kMac);
}

static void n2kStore(bool keep) {
  Preferences prefs;
  if(!prefs.begin("n2k", false)) return;
  if(keep) prefs.putBytes("mac", n2kMac, 6);
  else prefs.remove("mac");
  prefs.end();
}

// Da loop(): ogni frase in una riga intera
static void n2kLoop() {
  if(n2kSaveMac) {
    n2kSaveMac = false;
    n2kStore(true);
    char m[18];
    imuFormatMac(n2kMac, m);
    hostPrintf("# n2k paired with bridge %s\n", m);
  }
  while(n2kTail != n2kHead) {
    char line[IMU_LINE];
    portENTER_CRITICAL(&n2kMux);
    strcpy(line, n2kQueue[n2kTail]);
    n2kTail = (n2kTail + 1) % N2K_QUEUE;
    portEXIT_CRITICAL(&n2kMux);
    hostPrintf("N2K %s\n", line);
  }
}

static void n2kStatus() {
  char m[18] = "none";
  if(n2kPaired) imuFormatMac(n2kMac, m);
  hostPrintf("# n2k %s %s %lu %lu %lu %lu\n", imuOk ? "on" : "off", m, (unsigned long)n2kSentences,
             (unsigned long)n2kDropped, (unsigned long)n2kBad, (unsigned long)n2kForeign);
}

static void n2kCommand(const String& arg) {
  if(arg == "PAIR") {
    n2kPaired = false;
    n2kSaveMac = false;
    n2kStore(false);
    hostWrite("# n2k waiting for a bridge\n");
  } else if(arg.startsWith("MAC ")) {
    uint8_t m[6];
    if(!imuParseMac(arg.substring(4), m)) { hostWrite("# n2k bad MAC\n"); return; }
    n2kPaired = false;
    memcpy(n2kMac, m, 6);
    n2kPaired = true;
    n2kSaveMac = true;
    imuNotGyro(m);
  } else {
    hostWrite("# n2k commands: N2K? | N2K PAIR | N2K MAC aa:bb:cc:dd:ee:ff\n");
  }
}
