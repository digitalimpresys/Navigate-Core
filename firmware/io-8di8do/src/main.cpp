// Navigate Core Major · firmware della scheda master "8DI8DO" (Waveshare ESP32-S3-POE-ETH-8DI-8DO).
//
// Fa una cosa sola: espone ingressi e uscite al core di Navigate via Ethernet.
//   - server TCP sulla porta 4210, un client alla volta (il core);
//   - righe JSON terminate da \n, in entrambe le direzioni;
//   - le uscite cambiano solo su comando del core (o della seriale); la scheda ricorda il loro
//     stato e lo rimette all'accensione, anche dopo una mancanza di corrente (0.2.0);
//   - se il core si scollega le uscite restano come sono (le luci non si spengono da sole).
//
// Dalla scheda al core:
//   {"t":"hello","board":"8di8do","fw":"0.1.0","mac":"..","ip":".."}
//   {"t":"state","di":"00000000","do":"00000000","up":1234}   a ogni cambio e ogni secondo
//   {"t":"err","msg":".."}
//   C <id esadecimale a 29 bit> <dati esadecimali>              ogni frame NMEA 2000 ricevuto
//
// CAN (NMEA 2000, 250 kbit/s): la scheda RICEVE SOLTANTO. Non trasmette messaggi, non chiede
// un indirizzo sulla rete; il controller dà solo il bit di conferma (ACK) previsto dal CAN,
// come qualsiasi strumento in ascolto. Lo stato del CAN è nel campo "can" dello stato.
// Dal core alla scheda:
//   {"t":"do","ch":1..8,"on":true|false}
//   {"t":"get"}                                               chiede subito lo stato
//
// Dalla 0.3.0 la scheda è anche il ricevitore ESP-NOW di bordo: giroscopio Esp-Now e Heltec V4 "senza fili"
// passano al core sulla porta 4211 (include/hub_espnow.h).
//
// Sulla seriale USB (115200) ci sono i comandi "stato", "ip <ip> <maschera> [gateway]",
// "ip auto" (DHCP), "do <1-8> on|off" per la prova a banco senza core.

#include <Arduino.h>
#include <Ethernet.h>
#include <Preferences.h>
#include <SPI.h>
#include <Wire.h>
#include <driver/twai.h>
#include "hub_espnow.h"

static const char *FW = "0.3.0";
static const uint16_t PORT = 4210;

// Pin della scheda (wiki Waveshare).
static const int ETH_MOSI = 13, ETH_MISO = 14, ETH_SCLK = 15, ETH_CS = 16, ETH_RST = 39;
static const int I2C_SDA = 42, I2C_SCL = 41;
static const int DI_PINS[8] = {4, 5, 6, 7, 8, 9, 10, 11};
static const gpio_num_t CAN_TX = GPIO_NUM_2, CAN_RX = GPIO_NUM_3;
static const uint8_t EXP_ADDR = 0x20;  // TCA9554 che comanda le 8 uscite
// Polarità delle uscite: sulla 8DI8DO un bit BASSO dell'expander accende l'uscita
// (verificato a banco il 02/12: con il registro a 0 tutti i LED DO erano accesi).
#ifndef DO_ACTIVE_HIGH
#define DO_ACTIVE_HIGH 0
#endif

// arduino-esp32 dichiara Server::begin(uint16_t) astratto e la libreria Ethernet non lo
// implementa: questa sottoclasse lo aggiunge.
class NcServer : public EthernetServer {
 public:
  using EthernetServer::EthernetServer;
  void begin(uint16_t = 0) override { EthernetServer::begin(); }
};

Preferences prefs;
NcServer server(PORT);
EthernetClient client;
uint8_t outputs = 0;      // bit n = uscita n+1 accesa
uint8_t inputs = 0;       // bit n = ingresso n+1 attivo
uint8_t lastSent = 0xFF, lastSentDo = 0xFF;
uint32_t lastStateMs = 0;
bool expanderOk = false;
bool canOk = false;
uint32_t canFrames = 0, canDropped = 0;
String line, serialLine;

static bool expWrite(uint8_t reg, uint8_t v) {
  Wire.beginTransmission(EXP_ADDR);
  Wire.write(reg);
  Wire.write(v);
  return Wire.endTransmission() == 0;
}

static void applyOutputs() {
  uint8_t v = DO_ACTIVE_HIGH ? outputs : (uint8_t)~outputs;
  expanderOk = expWrite(0x01, v) && expWrite(0x03, 0x00);  // registro uscite, poi tutti come uscite
}

static uint8_t readInputs() {
  uint8_t v = 0;
  // Ingressi optoisolati con pull-up: attivo = livello basso.
  for (int i = 0; i < 8; i++)
    if (digitalRead(DI_PINS[i]) == LOW) v |= 1 << i;
  return v;
}

static String bits(uint8_t v) {
  String s;
  for (int i = 0; i < 8; i++) s += (v >> i) & 1 ? '1' : '0';
  return s;
}

static void sendLine(const String &s) {
  if (client && client.connected()) client.print(s + "\n");
}

static const char *canState() {
  if (!canOk) return "off";
  twai_status_info_t st;
  if (twai_get_status_info(&st) != ESP_OK) return "off";
  switch (st.state) {
    case TWAI_STATE_RUNNING: return st.rx_error_counter > 127 ? "passive" : "ok";
    case TWAI_STATE_BUS_OFF: return "bus-off";
    case TWAI_STATE_RECOVERING: return "recovering";
    default: return "off";
  }
}

static void sendState() {
  String s = "{\"t\":\"state\",\"di\":\"" + bits(inputs) + "\",\"do\":\"" + bits(outputs) +
             "\",\"up\":" + String(millis() / 1000) + ",\"can\":\"" + canState() +
             "\",\"canFrames\":" + String(canFrames) + (expanderOk ? "" : ",\"expander\":false") + "}";
  sendLine(s);
  lastSent = inputs;
  lastSentDo = outputs;
  lastStateMs = millis();
}

static void sendHello() {
  uint8_t mac[6];
  Ethernet.MACAddress(mac);
  char m[18];
  snprintf(m, sizeof m, "%02x:%02x:%02x:%02x:%02x:%02x", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
  IPAddress ip = Ethernet.localIP();
  sendLine(String("{\"t\":\"hello\",\"board\":\"8di8do\",\"fw\":\"") + FW + "\",\"mac\":\"" + m +
           "\",\"ip\":\"" + ip.toString() + "\"}");
}

static void setOutput(int ch, bool on) {
  if (ch < 1 || ch > 8) return;
  uint8_t before = outputs;
  if (on) outputs |= 1 << (ch - 1);
  else outputs &= ~(1 << (ch - 1));
  applyOutputs();
  // Stato ricordato nella flash (NVS, con livellamento dell'usura): si scrive solo se cambia.
  if (outputs != before) prefs.putUChar("do", outputs);
}

// Lettura minima dei comandi del core: non serve un parser JSON completo.
static void handleCoreLine(const String &l) {
  if (l.indexOf("\"t\":\"get\"") >= 0) { sendState(); return; }
  if (l.indexOf("\"t\":\"do\"") < 0) { sendLine("{\"t\":\"err\",\"msg\":\"comando sconosciuto\"}"); return; }
  int c = l.indexOf("\"ch\":");
  int ch = c >= 0 ? l.substring(c + 5).toInt() : 0;
  bool on = l.indexOf("\"on\":true") >= 0;
  bool off = l.indexOf("\"on\":false") >= 0;
  if (ch < 1 || ch > 8 || on == off) { sendLine("{\"t\":\"err\",\"msg\":\"comando do non valido\"}"); return; }
  setOutput(ch, on);
  sendState();
}

static void startCan() {
  twai_general_config_t g = TWAI_GENERAL_CONFIG_DEFAULT(CAN_TX, CAN_RX, TWAI_MODE_NORMAL);
  g.rx_queue_len = 64;
  g.tx_queue_len = 0;  // nessuna coda di trasmissione: la scheda non manda messaggi
  twai_timing_config_t t = TWAI_TIMING_CONFIG_250KBITS();
  twai_filter_config_t f = TWAI_FILTER_CONFIG_ACCEPT_ALL();
  canOk = twai_driver_install(&g, &t, &f) == ESP_OK && twai_start() == ESP_OK;
  Serial.printf("CAN 250 kbit/s: %s\n", canOk ? "attivo (solo ricezione)" : "NON PARTITO");
}

static void pollCan() {
  if (!canOk) return;
  twai_message_t m;
  char buf[40];
  int n = 0;
  while (n++ < 64 && twai_receive(&m, 0) == ESP_OK) {
    if (!m.extd || m.rtr) continue;  // NMEA 2000 usa solo identificatori estesi
    canFrames++;
    if (!(client && client.connected())) { canDropped++; continue; }
    int k = snprintf(buf, sizeof buf, "C %08lX ", (unsigned long)m.identifier);
    for (int i = 0; i < m.data_length_code && i < 8; i++) k += snprintf(buf + k, sizeof buf - k, "%02X", m.data[i]);
    buf[k++] = '\n';
    client.write((const uint8_t *)buf, k);
  }
  // Dopo un bus-off il controller riparte da solo.
  twai_status_info_t st;
  if (twai_get_status_info(&st) == ESP_OK && st.state == TWAI_STATE_BUS_OFF) twai_initiate_recovery();
  static uint32_t lastRecover = 0;
  if (twai_get_status_info(&st) == ESP_OK && st.state == TWAI_STATE_STOPPED && millis() - lastRecover > 1000) {
    lastRecover = millis();
    twai_start();
  }
}

static void printStatus() {
  Serial.printf("8DI8DO fw %s  ip %s  link %s  core %s  expander %s\n", FW,
                Ethernet.localIP().toString().c_str(),
                Ethernet.linkStatus() == LinkON ? "si" : "no",
                client && client.connected() ? "collegato" : "no", expanderOk ? "ok" : "NON RISPONDE");
  Serial.printf("  ingressi %s   uscite %s\n", bits(inputs).c_str(), bits(outputs).c_str());
  Serial.printf("  CAN %s, %lu frame ricevuti (%lu senza core collegato)\n", canState(),
                (unsigned long)canFrames, (unsigned long)canDropped);
  hubPrintStatus();
}

static void handleSerialLine(String l) {
  l.trim();
  if (l == "stato") { printStatus(); return; }
  if (l == "ip auto") {
    prefs.putString("ip", "");
    Serial.println("DHCP: riavvio...");
    delay(200); ESP.restart();
  }
  if (l.startsWith("ip ")) {
    prefs.putString("ip", l.substring(3));
    Serial.println("IP salvato: riavvio...");
    delay(200); ESP.restart();
  }
  if (l.startsWith("do ")) {
    int ch = l.substring(3).toInt();
    setOutput(ch, l.endsWith("on"));
    printStatus();
    sendState();
    return;
  }
  Serial.println("comandi: stato | ip <ip> <maschera> [gateway] | ip auto | do <1-8> on|off");
}

static void startEthernet() {
  pinMode(ETH_RST, OUTPUT);
  digitalWrite(ETH_RST, LOW); delay(10);
  digitalWrite(ETH_RST, HIGH); delay(200);
  SPI.begin(ETH_SCLK, ETH_MISO, ETH_MOSI, ETH_CS);
  Ethernet.init(ETH_CS);

  // MAC dall'ESP32 (unico per scheda), con il bit "amministrato localmente".
  uint64_t efuse = ESP.getEfuseMac();
  uint8_t mac[6];
  for (int i = 0; i < 6; i++) mac[i] = (efuse >> (8 * i)) & 0xFF;
  mac[0] = (mac[0] | 0x02) & 0xFE;

  String cfg = prefs.isKey("ip") ? prefs.getString("ip") : String("192.168.50.10 255.255.255.0");
  if (cfg.length() == 0) {
    Serial.println("Ethernet: DHCP...");
    if (Ethernet.begin(mac, 10000, 2000) == 0) Serial.println("DHCP non risponde");
  } else {
    IPAddress ip, mask(255, 255, 255, 0), gw;
    int a = cfg.indexOf(' '), b = a >= 0 ? cfg.indexOf(' ', a + 1) : -1;
    ip.fromString(a >= 0 ? cfg.substring(0, a) : cfg);
    if (a >= 0) mask.fromString(b >= 0 ? cfg.substring(a + 1, b) : cfg.substring(a + 1));
    if (b < 0 || !gw.fromString(cfg.substring(b + 1))) gw = IPAddress(ip[0], ip[1], ip[2], 1);
    Ethernet.begin(mac, ip, gw, gw, mask);
  }
  if (Ethernet.hardwareStatus() == EthernetNoHardware) Serial.println("W5500 non trovato!");
  server.begin();
}

void setup() {
  Serial.begin(115200);
  prefs.begin("io", false);
  for (int p : DI_PINS) pinMode(p, INPUT_PULLUP);
  Wire.begin(I2C_SDA, I2C_SCL, 100000);
  // All'accensione si rimettono le uscite com'erano (prima volta: tutte spente).
  outputs = prefs.isKey("do") ? prefs.getUChar("do", 0) : 0;
  applyOutputs();
  startEthernet();
  hubBegin();
  startCan();
  inputs = readInputs();
  delay(500);
  printStatus();
}

void loop() {
  // Antirimbalzo semplice: un cambio conta se resta uguale per 20 ms.
  static uint8_t candidate = 0;
  static uint32_t since = 0;
  uint8_t now = readInputs();
  if (now != candidate) { candidate = now; since = millis(); }
  else if (now != inputs && millis() - since >= 20) inputs = now;

  EthernetClient incoming = server.accept();  // solo le connessioni nuove
  if (incoming) {
    if (client && client.connected()) client.stop();  // vince l'ultimo arrivato
    client = incoming;
    line = "";
    sendHello();
    sendState();
  }
  while (client && client.available()) {
    char c = client.read();
    if (c == '\n') { handleCoreLine(line); line = ""; }
    else if (c != '\r' && line.length() < 200) line += c;
  }
  if (client && !client.connected()) client.stop();

  pollCan();
  hubLoop();
  if (inputs != lastSent || outputs != lastSentDo || millis() - lastStateMs >= 1000) sendState();

  while (Serial.available()) {
    char c = Serial.read();
    if (c == '\n' || c == '\r') { if (serialLine.length()) handleSerialLine(serialLine); serialLine = ""; }
    else if (serialLine.length() < 80) serialLine += c;
  }
  Ethernet.maintain();
  delay(1);
}
