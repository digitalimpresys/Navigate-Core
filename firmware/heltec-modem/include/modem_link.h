// Modem Heltec · "Heltec senza fili": le righe del modem anche via ESP-NOW verso la scheda 8DI8DO.
// La 8DI8DO le passa al core sul cavo di rete, così la Heltec può stare in alto vicino alle antenne con la
// sola alimentazione. La porta USB continua a funzionare come prima: le righe vanno su tutte e due le strade.
//
// Aggancio: la 8DI8DO manda un faro ogni secondo. Senza una 8DI8DO salvata il modem si aggancia al primo
// faro che sente e ne salva il MAC (NVS: resta dopo lo spegnimento); da allora ascolta solo quella.
// "LINK PAIR" dimentica la 8DI8DO e aspetta il prossimo faro; "LINK MAC aa:bb:cc:dd:ee:ff" la imposta;
// "LINK?" risponde "# link on|off <8DI8DO|none> <pezzi mandati> <ripetuti> <persi> <ricevuti> <rotti>".
// Il collegamento è attivo se il faro è arrivato da meno di 6 secondi: senza, il modem non trasmette nulla
// via ESP-NOW (non occupa l'aria per niente). Quando si (ri)collega manda READY: il core sa chi è.
// Le righe del giroscopio (IMU, # imu) non passano di qui: la 8DI8DO lo sente da sola.
#pragma once
#include <Arduino.h>
#include <Preferences.h>
#include "nc_link.h"

void handleLine(String line);   // main.cpp: un comando, da qualsiasi porta arrivi
void printReady();

static NclSender linkTx;
static NclReceiver linkRx;
static uint8_t linkHub[6];
static volatile bool linkPaired = false, linkSaveHub = false;
static volatile uint32_t linkLastBeacon = 0;
static bool linkUp = false;
static uint32_t linkLastSent = 0;

static void linkAddPeer() {
  esp_now_peer_info_t p = {};
  memcpy(p.peer_addr, linkHub, 6);
  p.channel = NCL_CHANNEL;
  p.encrypt = false;
  p.ifidx = WIFI_IF_STA;
  if(esp_now_is_peer_exist(linkHub)) esp_now_del_peer(linkHub);
  esp_now_add_peer(&p);
  memcpy(linkTx.peer, linkHub, 6);
  linkTx.hasPeer = true;
}

// Dal task del WiFi: un pacchetto con l'intestazione del collegamento
static void linkOnFrame(const uint8_t* mac, const uint8_t* d, int n) {
  if(d[3] == NCL_BEACON) {
    if(!linkPaired) { memcpy(linkHub, mac, 6); linkPaired = true; linkSaveHub = true; }
    if(memcmp(mac, linkHub, 6) == 0) linkLastBeacon = millis();
    return;
  }
  if(!linkPaired || memcmp(mac, linkHub, 6) != 0) return;
  linkLastBeacon = millis();      // anche i dati dicono che la 8DI8DO c'è
  linkRx.onRecv(d, n);
}

static void linkOnSent(const uint8_t* mac, esp_now_send_status_t st) { linkTx.onSent(st); }

// Una o più righe complete, come le scrive hostWrite(): vanno alla 8DI8DO se il collegamento è attivo
static void linkSendText(const char* text) {
  if(!linkUp) return;
  const char* p = text;
  while(*p) {
    const char* e = strchr(p, '\n');
    size_t n = e ? (size_t)(e - p) : strlen(p);
    bool imu = (n >= 4 && !strncmp(p, "IMU ", 4)) || (n >= 6 && !strncmp(p, "# imu ", 6));
    if(n && !imu && linkTx.sendLine(p, n)) linkLastSent = millis();
    if(!e) break;
    p = e + 1;
  }
}

static void linkStore(bool keep) {
  Preferences prefs;
  if(!prefs.begin("link", false)) return;
  if(keep) prefs.putBytes("hub", linkHub, 6);
  else prefs.remove("hub");
  prefs.end();
}

// Dopo esp_now_init() (imuBegin)
static void linkBegin() {
  Preferences prefs;
  if(prefs.begin("link", true)) {
    linkPaired = prefs.getBytes("hub", linkHub, 6) == 6;
    prefs.end();
  }
  esp_now_register_send_cb(linkOnSent);
  if(linkPaired) {
    linkAddPeer();
    char m[18];
    nclMacText(linkHub, m);
    hostPrintf("# link ESP-NOW: waiting for 8DI8DO %s\n", m);
  } else {
    hostWrite("# link ESP-NOW: waiting for an 8DI8DO\n");
  }
}

static void linkLoop() {
  if(linkSaveHub) {
    linkSaveHub = false;
    linkStore(true);
    linkAddPeer();
    char m[18];
    nclMacText(linkHub, m);
    hostPrintf("# link paired with 8DI8DO %s\n", m);
  }
  bool up = linkPaired && linkLastBeacon && millis() - linkLastBeacon < NCL_LOST_MS;
  if(up != linkUp) {
    linkUp = up;
    linkTx.clear();
    hostPrintf("# link %s\n", up ? "up" : "lost");
    if(up) printReady();          // il core, dall'altra parte, sa subito chi è
  }
  linkRx.poll([](const char* l) { handleLine(String(l)); });
  if(linkUp && linkTx.empty() && millis() - linkLastSent > 2000) {
    linkTx.sendSmall(NCL_ALIVE, "");
    linkLastSent = millis();
  }
  linkTx.pump();
}

static void linkStatus() {
  char m[18] = "none";
  if(linkPaired) nclMacText(linkHub, m);
  hostPrintf("# link %s %s %lu %lu %lu %lu %lu\n", linkUp ? "on" : "off", m, (unsigned long)linkTx.frames,
             (unsigned long)linkTx.retries, (unsigned long)linkTx.lost, (unsigned long)linkRx.frames,
             (unsigned long)linkRx.broken);
}

static void linkCommand(const String& arg) {
  if(arg == "PAIR") {
    linkPaired = false;
    linkUp = false;
    linkTx.hasPeer = false;
    linkTx.clear();
    linkStore(false);
    hostWrite("# link waiting for an 8DI8DO\n");
  } else if(arg.startsWith("MAC ")) {
    uint8_t m[6];
    if(!nclParseMac(arg.substring(4).c_str(), m)) { hostWrite("# link bad MAC\n"); return; }
    memcpy(linkHub, m, 6);
    linkPaired = true;
    linkSaveHub = true;
  } else {
    hostWrite("# link commands: LINK? | LINK PAIR | LINK MAC aa:bb:cc:dd:ee:ff\n");
  }
}
