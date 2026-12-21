// Modem Heltec · senza fili verso Navigate Core Basic (ESP32-P4), dalla 0.5.0: le righe del modem in UDP nella
// rete WiFi propria del P4 ("Navigate-<nome>", password "navigate", 192.168.4.1). Il P4 non sente l'ESP-NOW
// (il suo chip WiFi C6 non lo offre), la sua rete sì: così la Heltec può avere un alimentatore suo e stare
// lontana dal P4. USB, UART e il collegamento ESP-NOW alla 8DI8DO continuano a funzionare come prima.
//
// Righe: le stesse del cavo. Modem -> P4: un datagramma UDP per ogni scrittura (una o più righe intere) verso
// il gateway della rete (il P4), porta 4211. P4 -> modem: datagrammi con righe di comandi (TX, INFO...) alla
// stessa porta della Heltec. Senza altro da dire il modem manda "# alive" ogni 2 secondi.
//
// Aggancio: con una rete salvata (NVS) il modem entra solo in quella. Senza, cerca da solo una rete il cui nome
// comincia con "Navigate-", dalla più forte, con la password "navigate": se il P4 risponde (un datagramma dal
// gateway entro 10 s) salva la rete, altrimenti prova la prossima. La ricerca automatica si spegne appena
// arriva un comando dalla USB o dalla UART (la Heltec è collegata col cavo) o se è agganciata una 8DI8DO,
// così non disturba l'ascolto del giroscopio Esp-Now.
// Comandi: "NET?" -> "# net on|off <rete|none> <IP> <rssi> <mandati> <ricevuti>";
//          "NET SSID <rete>" (password "navigate"), "NET PASS <password>", "NET OFF" (dimentica la rete).
//
// Il giroscopio Esp-Now trasmette sul canale 1: in rete la radio sta sul canale della rete del P4, che è 1
// finché il P4 non entra nella rete di bordo su un altro canale (conviene mettere il router di bordo sul canale 1).
#pragma once
#include <Arduino.h>
#include <WiFi.h>
#include <WiFiUdp.h>
#include <Preferences.h>

#define NET_PORT 4211
#define NET_DEFAULT_PASS "navigate"
#define NET_PREFIX "Navigate-"
#define NET_JOIN_MS 15000      // tempo per entrare in una rete
#define NET_CONFIRM_MS 10000   // rete non salvata: tempo per una risposta del P4
#define NET_SCAN_EVERY_MS 60000
#define NET_RETRY_MS 30000     // rete salvata ma non trovata: prossimo tentativo
#define NET_TRIED 8

static WiFiUDP netUdp;
static char netSsid[33] = "", netPass[65] = NET_DEFAULT_PASS;
static bool netSaved = false;        // rete salvata in NVS
static bool netWired = false;        // arrivato un comando dal cavo: niente ricerca automatica
static bool netConnected = false, netUdpOpen = false;
static uint32_t netSent = 0, netRecv = 0, netLastSent = 0, netLastRecv = 0;

enum NetState : uint8_t { NET_IDLE, NET_SCAN, NET_JOIN, NET_ON };
static NetState netState = NET_IDLE;
static uint32_t netSince = 0, netNextScan = 0;
static char netTried[NET_TRIED][33];  // reti provate in questo giro della ricerca automatica, senza risposta
static uint8_t netTriedN = 0;

static void netSendText(const char* text) {
  if(!netConnected || !netUdpOpen || !*text) return;
  if(!netUdp.beginPacket(WiFi.gatewayIP(), NET_PORT)) return;
  netUdp.write((const uint8_t*)text, strlen(text));
  if(netUdp.endPacket()) { netSent++; netLastSent = millis(); }
}

static void netStore() {
  Preferences prefs;
  if(!prefs.begin("net", false)) return;
  if(netSaved) { prefs.putString("ssid", netSsid); prefs.putString("pass", netPass); }
  else { prefs.remove("ssid"); prefs.remove("pass"); }
  prefs.end();
}

static void netDrop() {
  if(netUdpOpen) { netUdp.stop(); netUdpOpen = false; }
  netConnected = false;
  WiFi.disconnect(false, false);
  // di nuovo sul canale del giroscopio
  esp_wifi_set_channel(IMU_CHANNEL, WIFI_SECOND_CHAN_NONE);
}

static void netJoin(const char* ssid, const char* pass) {
  if(ssid != netSsid) { strncpy(netSsid, ssid, sizeof(netSsid) - 1); netSsid[sizeof(netSsid) - 1] = 0; }
  if(pass != netPass) { strncpy(netPass, pass, sizeof(netPass) - 1); netPass[sizeof(netPass) - 1] = 0; }
  WiFi.begin(netSsid, netPass);
  netState = NET_JOIN;
  netSince = millis();
  hostPrintf("# net joining \"%s\"\n", netSsid);
}

static bool netAutoAllowed() { return !netWired && !linkPaired; }

// Dopo imuBegin(): il WiFi è già in modalità stazione
static void netBegin() {
  WiFi.persistent(false);
  // I nuovi tentativi li fa netLoop(), distanziati: quelli del WiFi, uno dopo l'altro, terrebbero la radio a
  // cercare su tutti i canali e il giroscopio non si sentirebbe più
  WiFi.setAutoReconnect(false);
  Preferences prefs;
  if(prefs.begin("net", true)) {
    String s = prefs.getString("ssid", ""), p = prefs.getString("pass", NET_DEFAULT_PASS);
    prefs.end();
    if(s.length()) {
      strncpy(netSsid, s.c_str(), sizeof(netSsid) - 1);
      strncpy(netPass, p.c_str(), sizeof(netPass) - 1);
      netSaved = true;
    }
  }
  if(netSaved) hostPrintf("# net network \"%s\"\n", netSsid);
  else hostWrite("# net no network saved: looking for a Navigate P4\n");
  netNextScan = millis() + 3000;   // prima un momento per un comando dal cavo
}

static bool netWasTried(const char* ssid) {
  for(uint8_t i = 0; i < netTriedN; i++) if(!strcmp(netTried[i], ssid)) return true;
  return false;
}

static void netGiveUp() {
  if(netTriedN < NET_TRIED) { strncpy(netTried[netTriedN], netSsid, 32); netTried[netTriedN][32] = 0; netTriedN++; }
  netDrop();
  netState = NET_IDLE;
  netNextScan = millis() + 1000;   // subito la prossima candidata
}

static void netLoop() {
  uint32_t now = millis();
  bool wifiUp = WiFi.status() == WL_CONNECTED;

  switch(netState) {
    case NET_IDLE:
      if((long)(now - netNextScan) < 0) break;
      if(netSaved) { netJoin(netSsid, netPass); break; }
      if(netAutoAllowed()) {
        WiFi.scanNetworks(true);    // senza fermare il loop: la radio LoRa continua
        netState = NET_SCAN;
        netSince = now;
      }
      break;

    case NET_SCAN: {
      int n = WiFi.scanComplete();
      if(n == WIFI_SCAN_RUNNING) { if(now - netSince > 10000) { WiFi.scanDelete(); netState = NET_IDLE; } break; }
      int best = -1;
      for(int i = 0; i < n; i++) {
        String s = WiFi.SSID(i);
        if(!s.startsWith(NET_PREFIX) || s.length() > 32 || netWasTried(s.c_str())) continue;
        if(best < 0 || WiFi.RSSI(i) > WiFi.RSSI(best)) best = i;
      }
      if(best >= 0) {
        String s = WiFi.SSID(best);
        WiFi.scanDelete();
        netJoin(s.c_str(), NET_DEFAULT_PASS);
      } else {
        if(n >= 0) WiFi.scanDelete();
        netTriedN = 0;              // nuovo giro fra un minuto
        netState = NET_IDLE;
        netNextScan = now + NET_SCAN_EVERY_MS;
        esp_wifi_set_channel(IMU_CHANNEL, WIFI_SECOND_CHAN_NONE);
      }
      break;
    }

    case NET_JOIN:
      if(wifiUp) {
        netConnected = true;
        netUdpOpen = netUdp.begin(NET_PORT);
        netState = NET_ON;
        netSince = now;
        netLastRecv = 0;
        hostPrintf("# net on \"%s\", %s, P4 %s, channel %d\n", netSsid, WiFi.localIP().toString().c_str(),
                   WiFi.gatewayIP().toString().c_str(), WiFi.channel());
        printReady();
      } else if(now - netSince > NET_JOIN_MS) {
        hostPrintf("# net \"%s\" not joined\n", netSsid);
        if(!netSaved) netGiveUp();
        else { netDrop(); netState = NET_IDLE; netNextScan = now + NET_RETRY_MS; }
      }
      break;

    case NET_ON:
      if(!wifiUp) {
        if(netUdpOpen) { netUdp.stop(); netUdpOpen = false; }
        netConnected = false;
        hostPrintf("# net lost \"%s\"\n", netSsid);
        if(!netSaved) netGiveUp();
        else { netDrop(); netState = NET_IDLE; netNextScan = now + 1000; }
        break;
      }
      if(!netSaved && !netLastRecv && now - netSince > NET_CONFIRM_MS) {
        hostPrintf("# net \"%s\": no Navigate P4 answers\n", netSsid);
        netGiveUp();
      }
      break;
  }

  if(!netConnected || !netUdpOpen) return;

  // Comandi dal P4
  int size;
  while((size = netUdp.parsePacket()) > 0) {
    static char buf[LINE_MAX + 2];
    int n = netUdp.read((uint8_t*)buf, sizeof(buf) - 1);
    if(netUdp.remoteIP() != WiFi.gatewayIP() || n <= 0) continue;
    buf[n] = 0;
    netRecv++;
    netLastRecv = now;
    if(!netSaved) {
      netSaved = true;
      netStore();
      hostPrintf("# net paired with \"%s\"\n", netSsid);
    }
    char* save = nullptr;
    for(char* l = strtok_r(buf, "\r\n", &save); l; l = strtok_r(nullptr, "\r\n", &save)) handleLine(String(l));
  }

  if(now - netLastSent > 2000) netSendText("# alive\n");
}

static void netStatus() {
  hostPrintf("# net %s %s %s %d %lu %lu\n", netConnected ? "on" : "off", netSsid[0] ? netSsid : "none",
             netConnected ? WiFi.localIP().toString().c_str() : "-", netConnected ? (int)WiFi.RSSI() : 0,
             (unsigned long)netSent, (unsigned long)netRecv);
}

static void netCommand(const String& arg) {
  if(arg.startsWith("SSID ")) {
    String s = arg.substring(5);
    s.trim();
    if(!s.length() || s.length() > 32) { hostWrite("# net bad network name\n"); return; }
    netDrop();
    strncpy(netSsid, s.c_str(), sizeof(netSsid) - 1);
    netSsid[s.length()] = 0;
    netSaved = true;
    netStore();
    netJoin(netSsid, netPass);
  } else if(arg.startsWith("PASS ")) {
    String p = arg.substring(5);
    if(p.length() > 64) { hostWrite("# net bad password\n"); return; }
    strncpy(netPass, p.c_str(), sizeof(netPass) - 1);
    netPass[p.length()] = 0;
    if(netSaved) { netStore(); netDrop(); netJoin(netSsid, netPass); }
    hostWrite("# net password set\n");
  } else if(arg == "OFF") {
    netDrop();
    netSaved = false;
    netSsid[0] = 0;
    strcpy(netPass, NET_DEFAULT_PASS);
    netStore();
    netState = NET_IDLE;
    netTriedN = 0;
    netNextScan = millis() + NET_SCAN_EVERY_MS;
    hostWrite("# net forgotten\n");
  } else {
    hostWrite("# net commands: NET? | NET SSID <name> | NET PASS <password> | NET OFF\n");
  }
}
