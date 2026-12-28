// Navigate Core Major · "Heltec senza fili": collegamento ESP-NOW tra il modem Heltec e la scheda 8DI8DO.
// Lo stesso file sta in firmware/heltec-modem/include e in firmware/io-8di8do/include: se cambia uno, va
// copiato nell'altro.
//
// Il modem e la 8DI8DO si passano le stesse righe di testo del cavo USB (README del modem): in un senso
// READY, RX, TXOK, GPS..., nell'altro TX, INFO, DUTY?. Una riga può essere lunga fino a ~530 caratteri
// (RX di 255 byte in esadecimale) e un pacchetto ESP-NOW porta al massimo 250 byte: la riga viaggia in
// pezzi numerati e dall'altra parte viene ricomposta. ESP-NOW verso un indirizzo preciso ha già la conferma
// di ricezione e qualche ripetizione; qui si aggiunge una coda che manda un pezzo per volta, aspetta l'esito
// e ritenta fino a 3 volte, così le righe arrivano intere e in ordine.
//
// Pacchetto: 'N' 'L' <versione 1> <tipo> <riga n.> <pezzo n.> <pezzi> <dati...>
//   tipo 'B'  faro della 8DI8DO, in broadcast ogni secondo: il modem la trova e si aggancia
//   tipo 'D'  un pezzo di una riga di testo (senza \n)
//   tipo 'H'  segnale di vita del modem, ogni 2 secondi, quando non ha altro da dire
// Le frasi del giroscopio Esp-Now (cominciano con '$') non hanno questa intestazione: si distinguono subito.
//
// Scritto per il core Arduino 2.x (ESP-IDF 4.4).
#pragma once
#include <Arduino.h>
#include <esp_now.h>

#define NCL_CHANNEL 1          // lo stesso canale del giroscopio Esp-Now
#define NCL_HDR 7
#define NCL_PAYLOAD 240
#define NCL_LINE 640           // riga più lunga ricomponibile
#define NCL_QUEUE 32           // pezzi in attesa di partire
#define NCL_RETRIES 3
#define NCL_WAIT_MS 60         // esito di un invio: oltre, conta come non riuscito
#define NCL_LOST_MS 6000       // senza notizie dall'altra parte per tanto, il collegamento è perso

enum : uint8_t { NCL_BEACON = 'B', NCL_DATA = 'D', NCL_ALIVE = 'H' };

static inline bool nclIsFrame(const uint8_t* d, int len) {
  return len >= NCL_HDR && d[0] == 'N' && d[1] == 'L' && d[2] == 1;
}

static inline void nclMacText(const uint8_t* m, char* out) {
  sprintf(out, "%02x:%02x:%02x:%02x:%02x:%02x", m[0], m[1], m[2], m[3], m[4], m[5]);
}

static inline bool nclParseMac(const char* text, uint8_t* m) {
  unsigned v[6];
  if(sscanf(text, "%x:%x:%x:%x:%x:%x", &v[0], &v[1], &v[2], &v[3], &v[4], &v[5]) != 6) return false;
  for(int i = 0; i < 6; i++) { if(v[i] > 255) return false; m[i] = v[i]; }
  return true;
}

// ---- Invio: una coda di pezzi, uno in volo per volta ----
struct NclFrame { uint8_t len; uint8_t data[NCL_HDR + NCL_PAYLOAD]; };

struct NclSender {
  NclFrame q[NCL_QUEUE];
  uint8_t head = 0, tail = 0, seq = 0;
  uint8_t peer[6] = {0};
  bool hasPeer = false;
  bool inFlight = false;
  uint8_t tries = 0;
  uint32_t sentAt = 0;
  volatile int8_t result = -1;   // -1 in attesa, 0 non riuscito, 1 consegnato (dal callback del WiFi)
  uint32_t frames = 0, retries = 0, lost = 0, full = 0;

  bool empty() const { return head == tail; }
  void clear() { head = tail = 0; inFlight = false; }

  bool push(uint8_t type, uint8_t idx, uint8_t cnt, const uint8_t* payload, size_t n) {
    uint8_t next = (head + 1) % NCL_QUEUE;
    if(next == tail) { full++; return false; }
    NclFrame& f = q[head];
    f.data[0] = 'N'; f.data[1] = 'L'; f.data[2] = 1; f.data[3] = type;
    f.data[4] = seq; f.data[5] = idx; f.data[6] = cnt;
    if(n) memcpy(f.data + NCL_HDR, payload, n);
    f.len = NCL_HDR + n;
    head = next;
    return true;
  }

  // Una riga intera, in pezzi. Se la coda non ha posto per tutti i pezzi la riga non parte affatto.
  bool sendLine(const char* text, size_t n) {
    if(n > NCL_LINE) n = NCL_LINE;
    uint8_t cnt = n ? (n + NCL_PAYLOAD - 1) / NCL_PAYLOAD : 1;
    uint8_t freeSlots = (tail + NCL_QUEUE - head - 1) % NCL_QUEUE;
    if(freeSlots < cnt) { full++; return false; }
    seq++;
    for(uint8_t i = 0; i < cnt; i++) {
      size_t off = (size_t)i * NCL_PAYLOAD, len = min((size_t)NCL_PAYLOAD, n - off);
      push(NCL_DATA, i, cnt, (const uint8_t*)text + off, len);
    }
    return true;
  }

  bool sendSmall(uint8_t type, const char* text) {
    return push(type, 0, 1, (const uint8_t*)text, strlen(text));
  }

  // Dal callback di invio di ESP-NOW
  void onSent(esp_now_send_status_t st) { result = st == ESP_NOW_SEND_SUCCESS ? 1 : 0; }

  // Da loop(): manda il prossimo pezzo, controlla l'esito di quello in volo
  void pump() {
    if(inFlight) {
      int8_t r = result;
      if(r < 0 && millis() - sentAt < NCL_WAIT_MS) return;
      inFlight = false;
      if(r == 1) { tail = (tail + 1) % NCL_QUEUE; frames++; tries = 0; }
      else if(++tries >= NCL_RETRIES) { tail = (tail + 1) % NCL_QUEUE; lost++; tries = 0; }
      else retries++;
    }
    if(empty() || !hasPeer) return;
    result = -1;
    if(esp_now_send(peer, q[tail].data, q[tail].len) == ESP_OK) {
      inFlight = true;
      sentAt = millis();
    } else if(++tries >= NCL_RETRIES) {
      tail = (tail + 1) % NCL_QUEUE; lost++; tries = 0;
    }
  }
};

// ---- Ricezione: i pezzi arrivano dal task del WiFi, vengono copiati in una coda e ricomposti in loop() ----
struct NclReceiver {
  NclFrame q[NCL_QUEUE];
  volatile uint8_t head = 0, tail = 0;
  portMUX_TYPE mux = portMUX_INITIALIZER_UNLOCKED;
  char line[NCL_LINE + 1];
  size_t len = 0;
  int curSeq = -1, nextIdx = 0;
  int lastSeq = -1, lastIdx = -1;
  uint32_t frames = 0, dropped = 0, broken = 0;

  // Dal callback di ricezione (task del WiFi): solo una copia
  void onRecv(const uint8_t* d, int n) {
    if(n > (int)sizeof(q[0].data)) return;
    portENTER_CRITICAL(&mux);
    uint8_t next = (head + 1) % NCL_QUEUE;
    if(next == tail) dropped++;
    else { q[head].len = n; memcpy(q[head].data, d, n); head = next; }
    portEXIT_CRITICAL(&mux);
  }

  // Da loop(): per ogni riga completa chiama done(riga)
  template <typename F> void poll(F done) {
    while(tail != head) {
      NclFrame f;
      portENTER_CRITICAL(&mux);
      f = q[tail];
      tail = (tail + 1) % NCL_QUEUE;
      portEXIT_CRITICAL(&mux);
      frames++;
      if(f.data[3] != NCL_DATA) continue;
      int seq = f.data[4], idx = f.data[5], cnt = f.data[6];
      size_t n = f.len - NCL_HDR;
      // Lo stesso pezzo due volte (la conferma era andata persa e l'altro ha ripetuto): si ignora
      if(seq == lastSeq && idx == lastIdx) continue;
      lastSeq = seq; lastIdx = idx;
      if(idx == 0) { curSeq = seq; nextIdx = 0; len = 0; }
      if(seq != curSeq || idx != nextIdx || cnt == 0 || len + n > NCL_LINE) { broken++; curSeq = -1; continue; }
      memcpy(line + len, f.data + NCL_HDR, n);
      len += n;
      nextIdx++;
      if(nextIdx == cnt) {
        line[len] = '\0';
        done(line);
        curSeq = -1;
      }
    }
  }
};
