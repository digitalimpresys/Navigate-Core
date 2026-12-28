// Navigate Core Major · giroscopio via cavo: Waveshare ESP32-S3-ETH + BNO08x.
//
// Stessi calcoli e stesse frasi del "Giroscopio Esp-Now" (repository Esp-Now, giroscopio-bno08x),
// ma via Ethernet invece che senza fili: il core applica lo stesso montaggio (Setup → Giroscopio).
//
//   - server TCP sulla porta 10110 (quella abituale per NMEA), fino a 3 client insieme
//     (il core, più per esempio un portatile con OpenCPN);
//   - 10 volte al secondo, righe NMEA 0183 terminate da \r\n:
//       $HCHDM,231.4,M*hh                       prua magnetica
//       $IIXDR,A,2.3,D,PITCH,A,-12.1,D,ROLL*hh  beccheggio e rollio (gradi)
//       $TIROT,35.2,A*hh                        accostata (gradi al minuto, + = a dritta)
//       $PNVIMU,1234,3*hh                       contatore, calibrazione 0-3
//   - a ogni nuovo client e poi ogni 2 secondi (anche senza sensore, così il core sa che la
//     scheda c'è), una riga $PNVETH,<fw>,<mac>,<ip>,<sensore 0|1>*hh che identifica la scheda.
//
// Collegamenti BNO08x -> ESP32-S3-ETH (pin del connettore, senza ruoli all'avvio):
//   VIN -> 3V3     GND -> GND     SDA -> GPIO16     SCL -> GPIO17
//
// Seriale USB (115200): "stato", "ip <ip> <maschera> [gateway]", "ip auto" (DHCP).
// LED RGB (GPIO21): rosso = sensore assente, blu = sensore ok e nessun client, verde = trasmette.

#include <Adafruit_BNO08x.h>
#include <Arduino.h>
#include <Ethernet.h>
#include <Preferences.h>
#include <SPI.h>
#include <Wire.h>

static const char *FW = "0.1.0";
static const uint16_t PORT = 10110;
static const char *DEFAULT_IP = "192.168.50.12 255.255.255.0";

// Pin della scheda (schema Waveshare ESP32-S3-ETH): W5500 su GPIO 9-14, non sul connettore.
static const int ETH_RST = 9, ETH_MOSI = 11, ETH_MISO = 12, ETH_SCLK = 13, ETH_CS = 14;
#ifndef PIN_SDA
#define PIN_SDA 16
#endif
#ifndef PIN_SCL
#define PIN_SCL 17
#endif
static const int LED_PIN = 21;
static const int HZ = 10;
static const int MAX_CLIENTS = 3;

// arduino-esp32 dichiara Server::begin(uint16_t) astratto e la libreria Ethernet non lo
// implementa: questa sottoclasse lo aggiunge.
class NcServer : public EthernetServer {
 public:
  using EthernetServer::EthernetServer;
  void begin(uint16_t = 0) override { EthernetServer::begin(); }
};

Preferences prefs;
NcServer server(PORT);
EthernetClient clients[MAX_CLIENTS];
Adafruit_BNO08x bno(-1);
sh2_SensorValue_t ev;

uint8_t bnoAddr = 0;        // 0 = sensore non trovato
uint32_t lastBnoTry = 0;
float qr = 1, qi = 0, qj = 0, qk = 0;
float gz = 0;
uint8_t calib = 0;
bool dataOk = false;
uint32_t counter = 0, lastSend = 0, lastData = 0;
uint32_t sentLines = 0;
String serialLine;

static int addSentence(char *buf, int pos, int cap, const char *body) {
  uint8_t ck = 0;
  for (const char *c = body; *c; c++) ck ^= (uint8_t)*c;
  return pos + snprintf(buf + pos, cap - pos, "$%s*%02X\r\n", body, ck);
}

static int clientCount() {
  int n = 0;
  for (auto &c : clients)
    if (c && c.connected()) n++;
  return n;
}

static void sendAll(const char *buf, int n) {
  for (auto &c : clients)
    if (c && c.connected()) c.write((const uint8_t *)buf, n);
}

static String macString() {
  uint8_t mac[6];
  Ethernet.MACAddress(mac);
  char m[18];
  snprintf(m, sizeof m, "%02x:%02x:%02x:%02x:%02x:%02x", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
  return m;
}

static int helloSentence(char *buf, int cap) {
  char body[96];
  snprintf(body, sizeof body, "PNVETH,%s,%s,%s,%d", FW, macString().c_str(),
           Ethernet.localIP().toString().c_str(), bnoAddr ? 1 : 0);
  return addSentence(buf, 0, cap, body);
}

static void sendHello(EthernetClient &c) {
  char buf[128];
  int n = helloSentence(buf, sizeof buf);
  c.write((const uint8_t *)buf, n);
}

static void enableReports() {
  bno.enableReport(SH2_ROTATION_VECTOR, 20000);       // 50 Hz, con magnetometro
  bno.enableReport(SH2_GYROSCOPE_CALIBRATED, 20000);  // 50 Hz
}

// Cerca il BNO08x (0x4A Adafruit, 0x4B SparkFun) senza bloccare: l'Ethernet resta attiva.
static void tryBno() {
  if (bnoAddr || millis() - lastBnoTry < 3000) return;
  lastBnoTry = millis();
  for (uint8_t a : {(uint8_t)0x4A, (uint8_t)0x4B}) {
    if (bno.begin_I2C(a, &Wire)) {
      bnoAddr = a;
      Serial.printf("BNO08x trovato all'indirizzo 0x%02X.\n", a);
      enableReports();
      return;
    }
  }
  Serial.printf("BNO08x non trovato (SDA GPIO%d, SCL GPIO%d). Sul bus I2C rispondono:", PIN_SDA, PIN_SCL);
  int n = 0;
  for (uint8_t a = 1; a < 127; a++) {
    Wire.beginTransmission(a);
    if (Wire.endTransmission() == 0) { Serial.printf(" 0x%02X", a); n++; }
  }
  Serial.println(n ? "" : " nessuno (controlli fili, 3V3 e GND, o SDA/SCL invertiti)");
}

static void led(uint8_t r, uint8_t g, uint8_t b) {
  static uint32_t last = 0xFFFFFFFF;
  uint32_t v = (uint32_t)r << 16 | g << 8 | b;
  if (v == last) return;
  last = v;
  neopixelWrite(LED_PIN, r, g, b);
}

static void printStatus() {
  Serial.printf("Giroscopio ETH fw %s  ip %s  mac %s  link %s  client %d\n", FW,
                Ethernet.localIP().toString().c_str(), macString().c_str(),
                Ethernet.linkStatus() == LinkON ? "si" : "no", clientCount());
  if (bnoAddr)
    Serial.printf("  BNO08x 0x%02X  dati %s  calibrazione %u  frasi mandate %lu\n", bnoAddr,
                  dataOk ? "si" : "no", calib, (unsigned long)sentLines);
  else
    Serial.printf("  BNO08x non trovato (SDA GPIO%d, SCL GPIO%d)\n", PIN_SDA, PIN_SCL);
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
  Serial.println("comandi: stato | ip <ip> <maschera> [gateway] | ip auto");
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

  String cfg = prefs.isKey("ip") ? prefs.getString("ip") : String(DEFAULT_IP);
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

static void acceptClients() {
  EthernetClient incoming = server.accept();
  if (!incoming) return;
  int slot = -1;
  for (int i = 0; i < MAX_CLIENTS; i++) {
    if (!(clients[i] && clients[i].connected())) {
      clients[i].stop();
      slot = i;
      break;
    }
  }
  if (slot < 0) {  // tutti occupati: si libera il più vecchio
    clients[0].stop();
    for (int i = 0; i < MAX_CLIENTS - 1; i++) clients[i] = clients[i + 1];
    slot = MAX_CLIENTS - 1;
  }
  clients[slot] = incoming;
  sendHello(clients[slot]);
}

static void readSensor() {
  if (!bnoAddr) return;
  if (bno.wasReset()) {
    Serial.println("BNO08x riavviato, riattivo i report.");
    enableReports();
  }
  while (bno.getSensorEvent(&ev)) {
    if (ev.sensorId == SH2_ROTATION_VECTOR) {
      qr = ev.un.rotationVector.real;
      qi = ev.un.rotationVector.i;
      qj = ev.un.rotationVector.j;
      qk = ev.un.rotationVector.k;
      calib = ev.status & 0x03;
      dataOk = true;
      lastData = millis();
    } else if (ev.sensorId == SH2_GYROSCOPE_CALIBRATED) {
      gz = ev.un.gyroscope.z;
    }
  }
  if (dataOk && millis() - lastData > 2000) {
    Serial.println("Nessun dato dal BNO08x da 2 secondi.");
    dataOk = false;
  }
  // Sensore muto da 10 s: si ricomincia a cercarlo (filo staccato e rimesso).
  if (!dataOk && lastData && millis() - lastData > 10000) {
    Serial.println("BNO08x muto da 10 secondi: lo cerco di nuovo.");
    bnoAddr = 0;
    lastData = 0;
  }
}

static void sendSentences() {
  if (!dataOk || millis() - lastSend < 1000 / HZ) return;
  lastSend = millis();

  // Quaternione -> angoli (gradi), come il Giroscopio Esp-Now.
  float sqr = qr * qr, sqi = qi * qi, sqj = qj * qj, sqk = qk * qk;
  float yaw = atan2(2.0 * (qi * qj + qk * qr), sqi - sqj - sqk + sqr) * RAD_TO_DEG;
  float pitch = asin(constrain(-2.0 * (qi * qk - qj * qr) / (sqi + sqj + sqk + sqr), -1.0, 1.0)) * RAD_TO_DEG;
  float roll = atan2(2.0 * (qj * qk + qi * qr), -sqi - sqj + sqk + sqr) * RAD_TO_DEG;
  float heading = fmod(-yaw + 720.0, 360.0);
  float rot = -gz * RAD_TO_DEG * 60.0;

  char body[80], buf[240];
  int n = 0;
  snprintf(body, sizeof body, "HCHDM,%.1f,M", heading);
  n = addSentence(buf, n, sizeof buf, body);
  snprintf(body, sizeof body, "IIXDR,A,%.1f,D,PITCH,A,%.1f,D,ROLL", pitch, roll);
  n = addSentence(buf, n, sizeof buf, body);
  snprintf(body, sizeof body, "TIROT,%.1f,A", rot);
  n = addSentence(buf, n, sizeof buf, body);
  snprintf(body, sizeof body, "PNVIMU,%lu,%u", (unsigned long)counter++, calib);
  n = addSentence(buf, n, sizeof buf, body);
  if (clientCount()) {
    sendAll(buf, n);
    sentLines += 4;
  }
}

void setup() {
  Serial.begin(115200);
  delay(300);
  Serial.printf("\nNavigate - Giroscopio ETH, versione %s\n", FW);
  led(16, 0, 0);
  prefs.begin("gyro", false);
  Wire.begin(PIN_SDA, PIN_SCL);
  Wire.setClock(400000);
  startEthernet();
  tryBno();
  printStatus();
}

void loop() {
  tryBno();
  readSensor();
  acceptClients();
  for (auto &c : clients) {
    while (c && c.available()) c.read();  // il core non manda comandi: si scarta
    if (c && !c.connected()) c.stop();
  }
  sendSentences();
  static uint32_t lastHello = 0;
  if (millis() - lastHello >= 2000) {
    lastHello = millis();
    char buf[128];
    int n = helloSentence(buf, sizeof buf);
    sendAll(buf, n);
  }

  if (!bnoAddr) led(16, 0, 0);
  else if (dataOk && clientCount()) led(0, 16, 0);
  else led(0, 0, 16);

  while (Serial.available()) {
    char c = Serial.read();
    if (c == '\n' || c == '\r') { if (serialLine.length()) handleSerialLine(serialLine); serialLine = ""; }
    else if (serialLine.length() < 80) serialLine += c;
  }
  Ethernet.maintain();
  delay(2);
}
