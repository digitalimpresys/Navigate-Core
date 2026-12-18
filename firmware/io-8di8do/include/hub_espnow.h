// 8DI8DO · ricevitore ESP-NOW di bordo ("Heltec senza fili", dalla 0.3.0).
//
// La scheda ascolta in ESP-NOW, sul canale 1:
//   - il giroscopio Esp-Now (ESP32 + BNO08x, frasi NMEA HDM, XDR, ROT, PNVIMU in broadcast);
//   - il modem Heltec V4/V2 (firmware/heltec-modem dalla 0.4.0), che le manda via radio le stesse righe che
//     manderebbe sul cavo USB e riceve i comandi del core (include/nc_link.h).
// e passa tutto al core su una seconda porta TCP, la 4211, con lo stesso protocollo a righe del cavo USB del
// modem (firmware/heltec-modem/README.md): READY, RX, TXOK, GPS... dal modem; "IMU <frase>" dal giroscopio.
// Per il core è come avere la Heltec sulla USB: nel Setup, alla porta della Heltec, "ESP-NOW tramite la 8DI8DO".
//
// Comandi sulla porta 4211, oltre a quelli che vanno al modem (TX, INFO, DUTY?):
//   IMU?  IMU PAIR  IMU MAC <mac>     il giroscopio, come li conosce il modem (risposte "# imu ...")
//   LINK? LINK PAIR LINK MAC <mac>    la Heltec agganciata ("# link on|off <mac|none> <ricevuti> <mandati>
//                                     <ripetuti> <persi> <rotti>")
// Senza Heltec collegata, a un TX la scheda risponde subito "TXERR link" (il core non resta ad aspettare).
//
// Aggancio, la prima volta: il primo giroscopio che manda $PNVIMU e la prima Heltec che si fa sentire vengono
// salvati (NVS) e da allora la scheda ascolta solo loro. La scheda manda un faro ogni secondo: è così che la
// Heltec la trova. Antenna: quella sul circuito della scheda; in una scatola di metallo la portata cala molto.
#pragma once
#include <Arduino.h>
#include <WiFi.h>
#include <esp_wifi.h>
#include <esp_now.h>
#include <Preferences.h>
#include <Ethernet.h>
#include "nc_link.h"

#define HUB_PORT 4211
#define HUB_GYRO_Q 24
#define HUB_GYRO_LINE 100

class HubServer : public EthernetServer {
 public:
  using EthernetServer::EthernetServer;
  void begin(uint16_t = 0) override { EthernetServer::begin(); }
};

static HubServer hubServer(HUB_PORT);
static EthernetClient hubClient;
static String hubIn;
static bool hubOk = false;
static const uint8_t HUB_BCAST[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
static uint32_t hubLastBeacon = 0;

// ---- Uscita verso il core (porta 4211) ----
static void hubWrite(const char* text) {
  if(hubClient && hubClient.connected()) hubClient.write((const uint8_t*)text, strlen(text));
}
static void hubPrintf(const char* fmt, ...) {
  char buf[200];
  va_list a;
  va_start(a, fmt);
  vsnprintf(buf, sizeof buf, fmt, a);
  va_end(a);
  hubWrite(buf);
}

// ---- Giroscopio ----
static char gyroQ[HUB_GYRO_Q][HUB_GYRO_LINE];
static volatile uint8_t gyroHead = 0, gyroTail = 0;
static portMUX_TYPE gyroMux = portMUX_INITIALIZER_UNLOCKED;
static uint8_t gyroMac[6];
static volatile bool gyroPaired = false, gyroSave = false;
static volatile uint32_t gyroSentences = 0, gyroDropped = 0, gyroBad = 0, gyroForeign = 0, gyroLast = 0;

static bool gyroWanted(const char* s) {
  if(strncmp(s, "$PNVIMU,", 8) == 0) return true;
  if(strlen(s) < 7 || s[6] != ',') return false;
  return strncmp(s + 3, "HDM", 3) == 0 || strncmp(s + 3, "XDR", 3) == 0 || strncmp(s + 3, "ROT", 3) == 0;
}

static bool gyroChecksumOk(const char* s) {
  if(*s != '$') return false;
  uint8_t ck = 0;
  const char* p = s + 1;
  while(*p && *p != '*') ck ^= (uint8_t)*p++;
  if(*p != '*' || !isxdigit((unsigned char)p[1]) || !isxdigit((unsigned char)p[2])) return false;
  return (uint8_t)strtoul(p + 1, nullptr, 16) == ck;
}

static void gyroOnRecv(const uint8_t* mac, const uint8_t* data, int len) {
  if(len <= 0) return;
  if(gyroPaired && memcmp(mac, gyroMac, 6) != 0) { gyroForeign++; return; }
  char buf[251];
  len = min(len, 250);
  memcpy(buf, data, len);
  buf[len] = '\0';
  char* save = nullptr;
  for(char* line = strtok_r(buf, "\r\n", &save); line; line = strtok_r(nullptr, "\r\n", &save)) {
    if(strlen(line) >= HUB_GYRO_LINE || !gyroChecksumOk(line) || !gyroWanted(line)) { gyroBad++; continue; }
    if(!gyroPaired) {
      if(strncmp(line, "$PNVIMU,", 8) != 0) continue;
      memcpy(gyroMac, mac, 6);
      gyroPaired = true;
      gyroSave = true;
    }
    portENTER_CRITICAL(&gyroMux);
    uint8_t next = (gyroHead + 1) % HUB_GYRO_Q;
    if(next == gyroTail) gyroDropped++;
    else { strcpy(gyroQ[gyroHead], line); gyroHead = next; gyroSentences++; }
    portEXIT_CRITICAL(&gyroMux);
    gyroLast = millis();
  }
}

static void gyroStore(bool keep) {
  Preferences p;
  if(!p.begin("hub", false)) return;
  if(keep) p.putBytes("gyro", gyroMac, 6);
  else p.remove("gyro");
  p.end();
}

static void gyroStatus() {
  char m[18] = "none";
  if(gyroPaired) nclMacText(gyroMac, m);
  hubPrintf("# imu %s %s %lu %lu %lu %lu\n", hubOk ? "on" : "off", m, (unsigned long)gyroSentences,
            (unsigned long)gyroDropped, (unsigned long)gyroBad, (unsigned long)gyroForeign);
}

static void gyroCommand(const String& arg) {
  if(arg == "PAIR") {
    gyroPaired = false;
    gyroStore(false);
    hubWrite("# imu waiting for a gyro\n");
  } else if(arg.startsWith("MAC ")) {
    uint8_t m[6];
    if(!nclParseMac(arg.substring(4).c_str(), m)) { hubWrite("# imu bad MAC\n"); return; }
    memcpy(gyroMac, m, 6);
    gyroPaired = true;
    gyroSave = true;
  } else {
    hubWrite("# imu commands: IMU? | IMU PAIR | IMU MAC aa:bb:cc:dd:ee:ff\n");
  }
}

// ---- Heltec ----
static NclSender heltecTx;
static NclReceiver heltecRx;
static uint8_t heltecMac[6];
static volatile bool heltecPaired = false, heltecSave = false;
static volatile uint32_t heltecLast = 0;
static bool heltecUp = false;

static void heltecAddPeer() {
  esp_now_peer_info_t p = {};
  memcpy(p.peer_addr, heltecMac, 6);
  p.channel = NCL_CHANNEL;
  p.encrypt = false;
  p.ifidx = WIFI_IF_STA;
  if(esp_now_is_peer_exist(heltecMac)) esp_now_del_peer(heltecMac);
  esp_now_add_peer(&p);
  memcpy(heltecTx.peer, heltecMac, 6);
  heltecTx.hasPeer = true;
}

static void heltecOnFrame(const uint8_t* mac, const uint8_t* d, int n) {
  if(d[3] == NCL_BEACON) return;          // il faro di un'altra 8DI8DO
  if(!heltecPaired) { memcpy(heltecMac, mac, 6); heltecPaired = true; heltecSave = true; }
  if(memcmp(mac, heltecMac, 6) != 0) return;
  heltecLast = millis();
  if(d[3] == NCL_DATA) heltecRx.onRecv(d, n);
}

static void heltecStore(bool keep) {
  Preferences p;
  if(!p.begin("hub", false)) return;
  if(keep) p.putBytes("heltec", heltecMac, 6);
  else p.remove("heltec");
  p.end();
}

static void heltecStatus() {
  char m[18] = "none";
  if(heltecPaired) nclMacText(heltecMac, m);
  hubPrintf("# link %s %s %lu %lu %lu %lu %lu\n", heltecUp ? "on" : "off", m, (unsigned long)heltecRx.frames,
            (unsigned long)heltecTx.frames, (unsigned long)heltecTx.retries, (unsigned long)heltecTx.lost,
            (unsigned long)heltecRx.broken);
}

static void heltecCommand(const String& arg) {
  if(arg == "PAIR") {
    heltecPaired = false;
    heltecUp = false;
    heltecTx.hasPeer = false;
    heltecTx.clear();
    heltecStore(false);
    hubWrite("# link waiting for a Heltec\n");
  } else if(arg.startsWith("MAC ")) {
    uint8_t m[6];
    if(!nclParseMac(arg.substring(4).c_str(), m)) { hubWrite("# link bad MAC\n"); return; }
    memcpy(heltecMac, m, 6);
    heltecPaired = true;
    heltecSave = true;
  } else {
    hubWrite("# link commands: LINK? | LINK PAIR | LINK MAC aa:bb:cc:dd:ee:ff\n");
  }
}

// ---- ESP-NOW ----
static void hubOnRecv(const uint8_t* mac, const uint8_t* data, int len) {
  if(nclIsFrame(data, len)) heltecOnFrame(mac, data, len);
  else gyroOnRecv(mac, data, len);
}
static void hubOnSent(const uint8_t* mac, esp_now_send_status_t st) {
  if(memcmp(mac, HUB_BCAST, 6) != 0) heltecTx.onSent(st);
}

static void hubBeacon() {
  static uint8_t f[NCL_HDR + 6] = {'N', 'L', 1, NCL_BEACON, 0, 0, 1, '8', 'd', 'i', '8', 'd', 'o'};
  esp_now_send(HUB_BCAST, f, sizeof f);
}

// Un comando del core: alcuni sono della scheda, gli altri vanno alla Heltec
static void hubCoreLine(String l) {
  l.trim();
  if(!l.length()) return;
  if(l == "IMU?") { gyroStatus(); return; }
  if(l.startsWith("IMU ")) { gyroCommand(l.substring(4)); return; }
  if(l == "LINK?") { heltecStatus(); return; }
  if(l.startsWith("LINK ")) { heltecCommand(l.substring(5)); return; }
  if(!heltecUp) {
    if(l.startsWith("TX ")) hubWrite("TXERR link\n");
    else hubWrite("# hub: Heltec not linked over ESP-NOW\n");
    return;
  }
  if(!heltecTx.sendLine(l.c_str(), l.length()) && l.startsWith("TX ")) hubWrite("BUSY\n");
}

static void hubHello() {
  char g[18] = "none", h[18] = "none";
  if(gyroPaired) nclMacText(gyroMac, g);
  if(heltecPaired) nclMacText(heltecMac, h);
  hubPrintf("# hub 8di8do espnow %s heltec %s %s gyro %s\n", hubOk ? "on" : "off", h, heltecUp ? "up" : "down", g);
}

static void hubBegin() {
  Preferences p;
  if(p.begin("hub", true)) {
    gyroPaired = p.getBytes("gyro", gyroMac, 6) == 6;
    heltecPaired = p.getBytes("heltec", heltecMac, 6) == 6;
    p.end();
  }
  // Radio WiFi come stazione sul canale 1, senza risparmio energetico (perderebbe pacchetti); nessuna rete WiFi
  WiFi.mode(WIFI_STA);
  WiFi.setSleep(false);
  esp_wifi_set_channel(NCL_CHANNEL, WIFI_SECOND_CHAN_NONE);
  if(esp_now_init() == ESP_OK) {
    esp_now_register_recv_cb(hubOnRecv);
    esp_now_register_send_cb(hubOnSent);
    esp_now_peer_info_t b = {};
    memcpy(b.peer_addr, HUB_BCAST, 6);
    b.channel = NCL_CHANNEL;
    b.ifidx = WIFI_IF_STA;
    esp_now_add_peer(&b);
    if(heltecPaired) heltecAddPeer();
    hubOk = true;
  }
  hubServer.begin();
  Serial.printf("ESP-NOW canale %d: %s, porta %d per la Heltec senza fili\n", NCL_CHANNEL, hubOk ? "attivo" : "NON PARTITO", HUB_PORT);
}

static void hubLoop() {
  EthernetClient incoming = hubServer.accept();
  if(incoming) {
    if(hubClient && hubClient.connected()) hubClient.stop();
    hubClient = incoming;
    hubIn = "";
    hubHello();
  }
  while(hubClient && hubClient.available()) {
    char c = hubClient.read();
    if(c == '\n') { hubCoreLine(hubIn); hubIn = ""; }
    else if(c != '\r' && hubIn.length() < NCL_LINE) hubIn += c;
  }
  if(hubClient && !hubClient.connected()) hubClient.stop();
  if(!hubOk) return;

  if(gyroSave) {
    gyroSave = false;
    gyroStore(true);
    char m[18];
    nclMacText(gyroMac, m);
    hubPrintf("# imu paired with gyro %s\n", m);
    Serial.printf("giroscopio agganciato: %s\n", m);
  }
  while(gyroTail != gyroHead) {
    char line[HUB_GYRO_LINE];
    portENTER_CRITICAL(&gyroMux);
    strcpy(line, gyroQ[gyroTail]);
    gyroTail = (gyroTail + 1) % HUB_GYRO_Q;
    portEXIT_CRITICAL(&gyroMux);
    hubPrintf("IMU %s\n", line);
  }

  if(heltecSave) {
    heltecSave = false;
    heltecStore(true);
    heltecAddPeer();
    char m[18];
    nclMacText(heltecMac, m);
    hubPrintf("# link paired with Heltec %s\n", m);
    Serial.printf("Heltec agganciata: %s\n", m);
  }
  bool up = heltecPaired && heltecLast && millis() - heltecLast < NCL_LOST_MS;
  if(up != heltecUp) {
    heltecUp = up;
    heltecTx.clear();
    hubWrite(up ? "# hub: Heltec linked\n" : "# hub: Heltec lost\n");
    Serial.printf("Heltec %s\n", up ? "collegata" : "persa");
    if(up) heltecTx.sendLine("INFO", 4);   // il READY arriva al core
  }
  heltecRx.poll([](const char* l) {
    if(!strncmp(l, "IMU ", 4) || !strncmp(l, "# imu ", 6)) return;   // il giroscopio lo sentiamo da soli
    hubWrite(l);
    hubWrite("\n");
  });
  heltecTx.pump();
  if(millis() - hubLastBeacon >= 1000) { hubLastBeacon = millis(); hubBeacon(); }
}

// Per il comando "stato" sulla seriale
static void hubPrintStatus() {
  char g[18] = "nessuno", h[18] = "nessuna";
  if(gyroPaired) nclMacText(gyroMac, g);
  if(heltecPaired) nclMacText(heltecMac, h);
  Serial.printf("  ESP-NOW %s, core sulla %d: %s\n", hubOk ? "attivo" : "NO", HUB_PORT, hubClient && hubClient.connected() ? "collegato" : "no");
  Serial.printf("  giroscopio %s: %lu frasi, ultima %lu ms fa\n", g, (unsigned long)gyroSentences, gyroLast ? (unsigned long)(millis() - gyroLast) : 0UL);
  Serial.printf("  Heltec %s %s: ricevuti %lu, mandati %lu, ripetuti %lu, persi %lu\n", h, heltecUp ? "collegata" : "non collegata",
                (unsigned long)heltecRx.frames, (unsigned long)heltecTx.frames, (unsigned long)heltecTx.retries, (unsigned long)heltecTx.lost);
}
