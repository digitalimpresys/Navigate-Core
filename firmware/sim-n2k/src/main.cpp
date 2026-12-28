// Simulatore NMEA 2000 per le prove a banco di Navigate Core Major.
//
// Trasmette a 250 kbit/s i messaggi che manderebbero gli strumenti di una barca a vela:
//   130306 vento apparente          128267 profondità
//   128259 velocità sull'acqua      127250 prua magnetica
//   127245 angolo di barra          130316 temperatura dell'acqua
//   127508 batteria                 127257 assetto (sbandamento, beccheggio)
// La posizione (129025, 129026) è spenta: così non si mescola con il GPS vero del plotter.
// Si accende dal monitor seriale con il comando "pos on" (posizione inventata, vedi sotto).
//
// Navi AIS finte (129038, 129039, 129794, 129809, 129810), spente all'avvio: "ais <lat> <lon>" le mette
// attorno a quel punto (la posizione della propria barca, per provare l'allarme), "ais on" / "ais off".
//
// Comandi dal monitor seriale (115200): "pos on", "pos off", "calma", "vento", "stato", "ais ...".
// Ogni 5 secondi scrive anche lo stato del CAN (errori, messaggi inviati, "bus off").
// È un simulatore: non va collegato alla rete NMEA 2000 di una barca in navigazione.

#include <Arduino.h>
#include <NMEA2000_CAN.h>
#include <N2kMessages.h>

static const unsigned long PRODUCT_CODE = 9001;

// Stato della barca finta
static double hdgDeg = 40;       // prua magnetica
static double stwKn = 5.2;       // velocità sull'acqua
static double twdDeg = 300;      // da dove viene il vento reale
static double twsKn = 12;        // vento reale
static double depthM = 18;
static double lat = 10.0, lon = 10.0;   // posizione inventata, lontana da ogni costa vera
static bool sendPos = false, calm = false;
static bool sendAis = false;
static double aisLat = 10.0, aisLon = 10.0;   // centro delle navi AIS finte
static unsigned long aisT0 = 0;
static unsigned long t0 = 0;

static double wrap360(double d) { d = fmod(d, 360.0); return d < 0 ? d + 360 : d; }
static double wrap180(double d) { d = wrap360(d); return d > 180 ? d - 360 : d; }

// Vento apparente dal vento reale e dalla velocità della barca
static void apparent(double &awaDeg, double &awsKn) {
  const double twa = DegToRad(wrap180(twdDeg - hdgDeg));
  const double x = twsKn * sin(twa), y = twsKn * cos(twa) + stwKn;
  awsKn = sqrt(x * x + y * y);
  awaDeg = wrap360(RadToDeg(atan2(x, y)));
}

static void step(double dt) {
  const double t = (millis() - t0) / 1000.0;
  // la barca fa un largo giro e ogni tanto vira; il vento oscilla e rinforza piano
  hdgDeg = wrap360(40 + 35 * sin(t / 90.0) + (fmod(t, 600.0) > 300 ? 90 : 0));
  twsKn = calm ? 3 + sin(t / 40.0) : 12 + 4 * sin(t / 120.0) + 1.5 * sin(t / 7.0);
  twdDeg = wrap360(300 + 15 * sin(t / 200.0));
  const double twa = fabs(wrap180(twdDeg - hdgDeg));
  const double target = twa < 35 ? 1.5 : min(7.5, twsKn * (twa < 60 ? 0.42 : 0.5));
  stwKn += (target - stwKn) * min(1.0, dt / 8.0);
  depthM = 18 + 10 * sin(t / 150.0) + 2 * sin(t / 11.0);
  if (sendPos) {
    const double d = stwKn * dt / 3600.0 / 60.0;   // gradi di latitudine percorsi
    lat += d * cos(DegToRad(hdgDeg));
    lon += d * sin(DegToRad(hdgDeg)) / cos(DegToRad(lat));
  }
}

// Stato del controller CAN della ESP32 (SJA1000), letto dai registri: la libreria non lo dice.
// Indirizzi dal manuale tecnico ESP32, capitolo TWAI: MODE, SR, RXERR, TXERR.
static volatile uint32_t *const CAN_MODE = (volatile uint32_t *)0x3FF6B000;
static volatile uint32_t *const CAN_SR = (volatile uint32_t *)0x3FF6B008;
static volatile uint32_t *const CAN_RXERR = (volatile uint32_t *)0x3FF6B038;
static volatile uint32_t *const CAN_TXERR = (volatile uint32_t *)0x3FF6B03C;
static unsigned long sentOk = 0, sentFail = 0, busOffs = 0;

static unsigned long lastOkMs = 0;

static void send(const tN2kMsg &m) {
  if (NMEA2000.SendMsg(m)) { sentOk++; lastOkMs = millis(); }
  else sentFail++;
}

static const char *canState() {
  const uint32_t sr = *CAN_SR, tec = *CAN_TXERR & 0xFF;
  if (sr & 0x80) return "BUS OFF (spento per troppi errori)";
  if (tec >= 128) return "nessuno risponde (controlla CAN-H/CAN-L, GND comune, 120 ohm)";
  if (sr & 0x40) return "errori sul cavo";
  return "ok";
}

// Dopo un "bus off" il controller si ferma e non riparte da solo: lo si rimette in marcia
// togliendo il bit di reset (riparte dopo 128 silenzi sul cavo). Prima serviva staccare l'USB.
static void canWatch() {
  if ((*CAN_SR & 0x80) && (*CAN_MODE & 0x01)) {
    busOffs++;
    Serial.println("CAN: bus off, riparto");
    *CAN_MODE &= ~0x01u;
  }
  // Se la coda della libreria era piena al momento del bus off, nessuno la svuota più: la
  // libreria rifiuta ogni messaggio anche se il controller è libero (SR bit 2). Si riavvia la
  // ESP32. Con il cavo staccato il controller resta occupato a ritentare e qui non si passa.
  if (millis() - lastOkMs >= 5000 && (*CAN_SR & 0x04)) {
    Serial.println("CAN: trasmissione bloccata da 5 secondi, riavvio");
    Serial.flush();
    ESP.restart();
  }
}

static void fast() {   // 10 volte al secondo
  tN2kMsg m;
  double awa, aws; apparent(awa, aws);
  SetN2kWindSpeed(m, 1, KnotsToms(aws), DegToRad(awa), N2kWind_Apparent); send(m);
  SetN2kMagneticHeading(m, 1, DegToRad(hdgDeg)); send(m);
  // accostata: derivata della prua del giro largo (gradi/s -> rad/s)
  SetN2kRateOfTurn(m, 1, DegToRad(35.0 / 90.0 * cos((millis() - t0) / 1000.0 / 90.0))); send(m);
  const double heel = constrain(aws * 1.4 * sin(DegToRad(awa)), -30.0, 30.0);
  SetN2kAttitude(m, 1, N2kDoubleNA, DegToRad(1.5 * sin(millis() / 1700.0)), DegToRad(-heel)); send(m);
  SetN2kRudder(m, DegToRad(4 * sin(millis() / 2300.0))); send(m);
  if (sendPos) { SetN2kLatLonRapid(m, lat, lon); send(m); SetN2kCOGSOGRapid(m, 1, N2khr_magnetic, DegToRad(hdgDeg), KnotsToms(stwKn)); send(m); }
}

// Navi AIS finte attorno a (aisLat, aisLon):
//   247000001 "NAVE PROVA", classe A, cargo: arriva da 2 miglia a ovest verso est a 12 nodi e passa sul centro
//   247000002 "GABBIANO", classe B, vela: gira in tondo a 0,8 miglia dal centro a 5 nodi
static void aisPos(double nmN, double nmE, double &la, double &lo) {
  la = aisLat + nmN / 60.0;
  lo = aisLon + nmE / 60.0 / cos(DegToRad(aisLat));
}

static void ais(bool statics) {
  tN2kMsg m;
  const double t = (millis() - aisT0) / 1000.0;
  double la, lo;
  // nave 1: 4 miglia in 20 minuti, poi ricomincia
  const double x = -2.0 + fmod(t * 12.0 / 3600.0, 4.0);
  aisPos(0.02, x, la, lo);
  SetN2kPGN129038(m, 1, N2kaisr_Initial, 247000001UL, la, lo, true, false, (uint8_t)fmod(t, 60), DegToRad(90), KnotsToms(12),
                  N2kaischannel_A_VDL_reception, DegToRad(91), 0, N2kaisns_Under_Way_Motoring); send(m);
  // nave 2: un giro di 2*pi*0.8 miglia a 5 nodi
  const double a = t * 5.0 / 3600.0 / 0.8;
  aisPos(0.8 * cos(a), 0.8 * sin(a), la, lo);
  const double cog = wrap360(RadToDeg(a) + 90);
  SetN2kPGN129039(m, 18, N2kaisr_Initial, 247000002UL, la, lo, true, false, (uint8_t)fmod(t, 60), DegToRad(cog), KnotsToms(5),
                  N2kaischannel_B_VDL_reception, N2kDoubleNA, N2kaisunit_ClassB_CS, false, false, false, false, N2kaismode_Autonomous, false); send(m);
  if (!statics) return;
  SetN2kPGN129794(m, 5, N2kaisr_Initial, 247000001UL, 9000001UL, "IPROVA", "NAVE PROVA", 70, 90, 15, 7, 70, 0, 0, 5.5, "GENOVA",
                  N2kaisv_ITU_R_M_1371_3, N2kGNSSt_GPS, N2kaisdte_Ready); send(m);
  SetN2kPGN129809(m, 24, N2kaisr_Initial, 247000002UL, "GABBIANO"); send(m);
  SetN2kPGN129810(m, 24, N2kaisr_Initial, 247000002UL, 36, "", "IGABB", 11, 3.6, 1.8, 8, 0); send(m);
}

static void slow() {   // una volta al secondo
  tN2kMsg m;
  SetN2kWaterDepth(m, 1, depthM, 0.4); send(m);
  SetN2kBoatSpeed(m, 1, KnotsToms(stwKn), N2kDoubleNA, N2kSWRT_Paddle_wheel); send(m);
  SetN2kTemperatureExt(m, 1, 1, N2kts_SeaTemperature, CToKelvin(17.5 + sin(millis() / 60000.0))); send(m);
  SetN2kDCBatStatus(m, 0, 12.6 + 0.2 * sin(millis() / 30000.0), 4.2, CToKelvin(21), 1); send(m);
  SetN2kTemperatureExt(m, 1, 2, N2kts_OutsideTemperature, CToKelvin(21 + 2 * sin(millis() / 90000.0))); send(m);
  SetN2kPGN130314(m, 1, 0, N2kps_Atmospheric, 101320 + 150 * sin(millis() / 600000.0)); send(m);
}

static void status() {
  double awa, aws; apparent(awa, aws);
  Serial.printf("prua %03.0f  STW %.1f kn  vento app. %03.0f/%.1f kn  fondale %.1f m  posizione %s\n",
                hdgDeg, stwKn, awa, aws, depthM, sendPos ? "accesa (inventata)" : "spenta");
  if (sendAis) Serial.printf("AIS: 2 navi finte attorno a %.5f %.5f\n", aisLat, aisLon);
  else Serial.println("AIS: spento (\"ais <lat> <lon>\" per accenderlo attorno alla propria barca)");
  Serial.printf("CAN: %s  errori tx %u rx %u  messaggi inviati %lu, non inviati %lu, bus off %lu\n",
                canState(), (unsigned)(*CAN_TXERR & 0xFF), (unsigned)(*CAN_RXERR & 0xFF), sentOk, sentFail, busOffs);
}

static void commands() {
  static String line;
  while (Serial.available()) {
    const char ch = Serial.read();
    if (ch != '\n' && ch != '\r') { line += ch; continue; }
    line.trim(); line.toLowerCase();
    if (line == "pos on") sendPos = true;
    else if (line == "pos off") sendPos = false;
    else if (line == "calma") calm = true;
    else if (line == "vento") calm = false;
    else if (line == "ais off") sendAis = false;
    else if (line == "ais on") { sendAis = true; aisT0 = millis(); }
    else if (line.startsWith("ais ")) {
      double la = 0, lo = 0;
      if (sscanf(line.c_str() + 4, "%lf %lf", &la, &lo) == 2 && fabs(la) <= 85 && fabs(lo) <= 180) {
        aisLat = la; aisLon = lo; sendAis = true; aisT0 = millis();
      } else Serial.println("uso: ais <lat> <lon>   (es. ais 45.4370 12.3330)");
    }
    if (line.length()) status();
    line = "";
  }
}

void setup() {
  Serial.begin(115200);
  delay(300);
  Serial.println("\nSimulatore NMEA 2000 di Navigate Core Major (solo per prove a banco)");
  NMEA2000.SetProductInformation("00000001", PRODUCT_CODE, "SIMULATORE N2K", "0.3.1", "Navigate Core Major SIM");
  // dispositivo di classe 75 (sensori), funzione 130 (atmosfera/vento), codice costruttore di prova
  NMEA2000.SetDeviceInformation(1, 130, 75, 2046);
  NMEA2000.SetMode(tNMEA2000::N2km_NodeOnly, 35);
  NMEA2000.EnableForward(false);
  const unsigned long pgns[] PROGMEM = {130306L, 128267L, 128259L, 127250L, 127245L, 130316L, 127508L, 127257L, 129025L, 129026L, 126996L,
                                       130314L, 127251L, 129038L, 129039L, 129794L, 129809L, 129810L, 0};
  NMEA2000.ExtendTransmitMessages(pgns);
  if (!NMEA2000.Open()) Serial.println("CAN non ancora aperto: riprova da solo");
  t0 = lastOkMs = millis();
}

void loop() {
  static unsigned long tFast = 0, tSlow = 0, tStat = 0, tStep = 0;
  const unsigned long now = millis();
  if (now - tStep >= 100) { step((now - tStep) / 1000.0); tStep = now; }
  if (now - tFast >= 100) { tFast = now; fast(); }
  if (now - tSlow >= 1000) { tSlow = now; slow(); }
  if (now - tStat >= 5000) { tStat = now; status(); }
  // navi AIS: posizioni ogni 3 secondi, dati statici ogni 30
  static unsigned long tAis = 0, nAis = 0;
  if (sendAis && now - tAis >= 3000) { tAis = now; ais(nAis++ % 10 == 0); }
  // si dichiara simulatore ogni 2 secondi: il core lo scrive sugli schermi
  static unsigned long tInfo = 0;
  if (now - tInfo >= 2000) { tInfo = now; NMEA2000.SendProductInformation(); }
  commands();
  canWatch();
  NMEA2000.ParseMessages();
}
