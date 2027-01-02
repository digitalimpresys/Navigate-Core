// Setup → Configurazione: cosa c'è a bordo, in ordine di importanza. Per ogni voce prima si
// dice se c'è (Sì / No), poi si vedono lo stato e le sue impostazioni. In cima una striscia
// con tutte le voci e il loro stato a colpo d'occhio. Sezione "hardware" di setup.json; lo
// stato arriva da GET /api/v1/hardware (con ?ports=1 anche le porte seriali) e /api/v1/state.

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export const BAUDS = [4800, 9600, 38400, 115200];

export function defaultHardware() {
  return {
    computer: { os: '' },
    gps: { enabled: false, device: 'auto', baud: 0 },
    heltec: { device: 'auto' },
    gyro: { kind: 'wireless', ip: '192.168.50.12' },
    board8: { ip: '192.168.50.10' },
    relays16: { ip: '192.168.50.11' },
    n2k: {},
    power: {},
    cameras: {},
    vision: {},
    ais: {},
    pilot: {},
  };
}

const ICON = {
  computer: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  gps: '<circle cx="12" cy="10" r="3"/><path d="M12 21s-7-6.2-7-11a7 7 0 0 1 14 0c0 4.8-7 11-7 11z"/>',
  internet: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
  heltec: '<path d="M12 20v-8"/><circle cx="12" cy="10" r="2"/><path d="M8 6a6 6 0 0 0 0 8M16 6a6 6 0 0 1 0 8M5 3a10 10 0 0 0 0 14M19 3a10 10 0 0 1 0 14"/>',
  gyro: '<circle cx="12" cy="12" r="8"/><ellipse cx="12" cy="12" rx="8" ry="3"/><path d="M12 4v16"/>',
  n2k: '<path d="M3 12h18"/><circle cx="7" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="17" cy="12" r="2"/><path d="M7 10V6M12 10V6M17 10V6"/>',
  ais: '<path d="M12 3l7 18-7-4-7 4z"/>',
  io: '<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M8 8v3M8 15v1M16 8v1M16 13v3"/>',
  board8: '<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M8 8v3M8 15v1M16 8v1M16 13v3"/><circle cx="8" cy="13" r="1.5"/><circle cx="16" cy="11" r="1.5"/>',
  relays16: '<rect x="2" y="6" width="20" height="12" rx="2"/><path d="M6 10v4M10 10v4M14 10v4M18 10v4"/>',
  bt: '<path d="M7 7l10 10-5 4V3l5 4L7 17"/>',
  power: '<rect x="3" y="7" width="16" height="12" rx="2"/><path d="M19 11h2v4h-2M7 4v3M15 4v3M8 13h3M9.5 11.5v3M13 13h3"/>',
  cameras: '<rect x="2" y="6" width="14" height="12" rx="2"/><path d="M16 10l6-3v10l-6-3"/>',
  cam: '<rect x="2" y="6" width="14" height="12" rx="2"/><path d="M16 10l6-3v10l-6-3"/>',
  pilot: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2"/><path d="M12 3v7M12 14v7M3 12h7M14 12h7"/>',
};
const ic = (k) => `<svg viewBox="0 0 24 24" class="ic">${ICON[k]}</svg>`;

const fmtPos = (p) => {
  if (!p || !Number.isFinite(p.lat) || !Number.isFinite(p.lon)) return '';
  const dm = (v, pos, neg) => {
    const a = Math.abs(v), d = Math.floor(a), m = (a - d) * 60;
    return `${d}° ${m.toFixed(3)}′ ${v >= 0 ? pos : neg}`;
  };
  return `${dm(p.lat, 'N', 'S')}  ${dm(p.lon, 'E', 'W')}`;
};

export function initHardware(io) {
  const root = $('#su-hardware');
  let hw = defaultHardware();
  let st = null;       // ultima risposta di /api/v1/hardware
  let vals = {};       // valori di /api/v1/state
  let ports = [];
  let timer = null;

  function load() {
    hw = io.get() || defaultHardware();
    const d = defaultHardware();
    for (const k of Object.keys(d)) hw[k] = { ...d[k], ...(hw[k] || {}) };
    io.set(hw);
  }
  const touch = () => { io.set(hw); io.dirty(); };

  async function poll(withPorts) {
    let r = null, s = null;
    try {
      [r, s] = await Promise.all([
        io.api('GET', `/api/v1/hardware${withPorts ? '?ports=1' : ''}`),
        io.api('GET', '/api/v1/state'),
      ]);
    } catch { /* il core non risponde */ }
    st = r?.ok ? r.json : null;
    vals = s?.ok ? s.json?.values || {} : {};
    if (st?.ports) ports = st.ports;
    renderLive();
  }

  // ---------- Stato di ogni voce: [livello, testo] ----------
  // livello: off (non c'è), good, warn, bad, info
  // Senza una scelta salvata vale com'è adesso a bordo: la Heltec come la usa il core (anche
  // dal file di configurazione), il giroscopio se manda dati. Non si salva finché non si sceglie.
  const on = (k) => {
    if (typeof hw[k].enabled === 'boolean') return hw[k].enabled;
    if (k === 'heltec') return !!st?.heltec?.enabled;
    if (k === 'gyro') return !!vals['sys.imu.calibration']?.fresh || !!st?.gyro?.connected;
    if (k === 'board8' || k === 'relays16') return !!st?.[k]?.enabled;
    if (k === 'n2k') return st?.n2k?.lastAgeMs != null && st.n2k.lastAgeMs < 60000;
    if (k === 'power') return (st?.power?.configured || 0) > 0;
    if (k === 'cameras') return (st?.cameras?.configured || 0) > 0;
    if (k === 'vision') return on('cameras') && !!st?.cameras?.vision;
    if (k === 'ais') return (st?.ais?.messages || 0) > 0;
    if (k === 'pilot') return st?.pilot?.lastSeenMs != null || !!st?.pilot?.commands;
    return false;
  };
  const heltecGps = () => on('heltec');

  function computerState() {
    const c = st?.computer;
    if (!c) return ['warn', 'il core non risponde'];
    return ['good', c.kind === 'raspberry' ? (c.model || 'Raspberry Pi') : c.kind === 'docker' ? 'Docker' : 'computer Linux'];
  }
  function gpsState() {
    if (heltecGps()) return ['off', 'non serve: c\'è la Heltec V4'];
    if (!hw.gps.enabled) return ['off', 'non c\'è'];
    const g = st?.gps;
    if (!g) return ['warn', 'il core non risponde'];
    if (!g.enabled) return ['warn', 'salvataggio…'];
    if (g.state === 'connected') {
      const age = g.lastAgeMs == null ? 99 : g.lastAgeMs / 1000;
      return age < 5 ? ['good', 'funziona'] : ['warn', 'collegato, senza dati'];
    }
    if (g.state === 'searching') return ['info', 'lo sto cercando…'];
    return ['bad', 'non trovato'];
  }
  function heltecState() {
    const h = st?.heltec;
    if (!on('heltec')) return ['off', 'non c\'è'];
    if (!h) return ['warn', 'il core non risponde'];
    if (!h.enabled) return ['warn', 'salvataggio…'];
    const age = h.lastAgeMs == null ? 99 : h.lastAgeMs / 1000;
    if (h.connected && age < 10) return ['good', 'funziona'];
    if (h.connected) return ['warn', 'collegata, senza dati'];
    return ['bad', h.error ? 'non collegata' : 'non trovata'];
  }
  function gyroState() {
    if (!on('gyro')) return ['off', 'non c\'è'];
    if (hw.gyro.kind === 'ethernet') {
      const g = st?.gyro;
      if (!g) return ['warn', 'il core non risponde'];
      if (!g.enabled) return ['warn', 'salvataggio…'];
      if (!g.connected) return ['bad', 'la scheda non risponde'];
      if (/non trovato/.test(g.info || '')) return ['bad', 'scheda ok, sensore BNO08x non trovato'];
    } else if (!on('heltec')) return ['bad', 'serve la Heltec'];
    const v = vals['sys.imu.calibration'];
    if (v?.fresh) return ['good', `funziona · taratura ${v.value}/3`];
    return ['warn', 'nessun dato dal giroscopio'];
  }
  function boardState(k) {
    if (!on(k)) return ['off', 'non c\'è'];
    const b = st?.[k];
    if (!b) return ['warn', 'il core non risponde'];
    if (!b.enabled) return ['warn', 'salvataggio…'];
    if (b.connected) return ['good', 'funziona'];
    return ['bad', 'non risponde'];
  }
  // Da dove arriva l'NMEA 2000: la scelta salvata, altrimenti la scheda che c'è a bordo.
  const n2kSource = () => (['board8', 'heltec'].includes(hw.n2k.source) ? hw.n2k.source : !on('board8') && on('heltec') ? 'heltec' : 'board8');
  function n2kState() {
    if (!on('n2k')) return ['off', 'non c\'è'];
    const a = st?.n2k?.lastAgeMs;
    if (n2kSource() === 'heltec') {
      if (!on('heltec')) return ['bad', 'serve la Heltec'];
      const b = st?.n2k?.bridge;
      if (b?.supported === false) return ['bad', 'aggiorna il firmware della Heltec'];
      if (b?.lastAgeMs == null || b.lastAgeMs > 10000) return ['warn', 'il ponte ESP32 non si sente'];
      if (!b.rate) return ['warn', 'ponte acceso, nessun dato dalla rete'];
    } else if (!on('board8')) return ['bad', 'serve la 8DI8DO'];
    if (a != null && a < 10000) return ['good', 'riceve dati'];
    // Stato del CAN scritto dalla 8DI8DO: troppi errori, i messaggi arrivano illeggibili.
    const can = vals['io.master.can'];
    if (n2kSource() === 'board8' && can?.fresh && ['passive', 'bus-off', 'recovering'].includes(can.value)) return ['bad', 'errori sul cavo CAN'];
    return ['warn', 'nessun dato dalla rete'];
  }
  function powerState() {
    if (!on('power')) return ['off', 'non c\'è'];
    const p = st?.power;
    if (!p) return ['warn', 'il core non risponde'];
    if (!p.allowed) return ['warn', 'salvataggio…'];
    if (p.problem) return ['bad', 'Bluetooth: problema'];
    if (!p.configured) return ['warn', 'nessun apparecchio impostato'];
    if (p.devices > 0) return ['good', p.devices === 1 ? '1 apparecchio letto' : `${p.devices} apparecchi letti`];
    return p.listening ? ['info', 'in ascolto…'] : ['warn', 'nessun apparecchio letto'];
  }
  function camerasState() {
    if (!on('cameras')) return ['off', 'non c\'è'];
    const c = st?.cameras;
    if (!c) return ['warn', 'il core non risponde'];
    if (!c.allowed) return ['warn', 'salvataggio…'];
    if (!c.configured) return ['warn', 'nessuna telecamera impostata'];
    return ['good', c.configured === 1 ? '1 telecamera' : `${c.configured} telecamere`];
  }
  function visionState() {
    if (!on('vision')) return ['off', 'spento'];
    const c = st?.cameras, v = c?.vision;
    if (c && !c.visionAllowed) return ['warn', 'salvataggio…'];
    if (!v || v.ageS > 20) return ['bad', 'il servizio non risponde'];
    if (v.error) return ['bad', 'fermo'];
    return v.hailo ? ['good', `al lavoro${v.model ? ` · ${v.model}` : ''}`] : ['warn', 'senza Hailo'];
  }
  function aisState() {
    if (!on('ais')) return ['off', 'non c\'è'];
    const a = st?.ais;
    if (!a) return ['warn', 'il core non risponde'];
    if (!a.allowed) return ['warn', 'salvataggio…'];
    if (a.lastAgeMs != null && a.lastAgeMs < 120000) return ['good', a.targets === 1 ? '1 nave sulla carta' : `${a.targets} navi sulla carta`];
    return ['warn', 'nessun messaggio AIS'];
  }
  function pilotState() {
    if (!on('pilot')) return ['off', 'non c\'è'];
    const p = st?.pilot;
    if (!p) return ['warn', 'il core non risponde'];
    if (!p.allowed) return ['warn', 'salvataggio…'];
    if (p.lastSeenMs != null && p.lastSeenMs < 10000) return ['good', p.link && p.commands ? 'si sente e si comanda' : 'si sente'];
    if (!p.link) return ['warn', 'manca l\'interfaccia SeaTalk'];
    return ['warn', 'il pilota non si sente'];
  }
  const STATES = {
    ais: aisState, pilot: pilotState,
    power: powerState, cameras: camerasState, vision: visionState, computer: computerState, gps: gpsState, heltec: heltecState, gyro: gyroState, board8: () => boardState('board8'), relays16: () => boardState('relays16'), n2k: n2kState };

  const MARK = { good: '✓', warn: '●', bad: '✕', info: '…', off: '–' };
  const pill = ([lvl, txt]) => `<span class="hw-pill ${lvl}">${MARK[lvl]} ${esc(txt)}</span>`;

  // ---------- Pezzi della pagina ----------
  function yesNo(key, on, disabled, q = 'C\'è a bordo?') {
    return `<div class="hw-yn">
      <span class="hw-yn-q">${q}</span>
      <div class="hw-seg"><button class="${on ? 'on' : ''}" data-yn="${key}" data-v="1" ${disabled ? 'disabled' : ''}>Sì</button><button class="${on ? '' : 'on'}" data-yn="${key}" data-v="0" ${disabled ? 'disabled' : ''}>No</button></div>
    </div>`;
  }

  function card(key, n, title, sub, { toggle = null, body = '' } = {}) {
    const on = toggle ? toggle.on : true;
    return `<section class="su-card hw-card ${on ? 'on' : 'off'}" id="hw-${key}">
      <div class="hw-top">
        <div class="hw-ic">${ic(key)}${n ? `<span class="hw-n">${n}</span>` : ''}</div>
        <div class="hw-tt"><b>${title}</b><span class="muted-s">${sub}</span></div>
        <div class="hw-side">${toggle ? yesNo(key, toggle.on, toggle.disabled) : ''}<div data-live="${key}"></div></div>
      </div>
      ${toggle?.note ? `<p class="hw-note">${toggle.note}</p>` : ''}
      ${on && body ? `<div class="hw-body">${body}</div>` : ''}
    </section>`;
  }

  function portOptions(device, filter = () => true) {
    const list = ports.filter(filter);
    const opts = [`<option value="auto" ${device === 'auto' ? 'selected' : ''}>Automatica (cerca da sola)</option>`]
      .concat(list.map((p) => `<option value="${esc(p.path)}" ${p.path === device ? 'selected' : ''} ${p.used && p.path !== device ? 'disabled' : ''}>${esc(p.name)}${p.used ? ' (già usata)' : ''}</option>`));
    if (device !== 'auto' && !list.some((p) => p.path === device)) opts.push(`<option value="${esc(device)}" selected>${esc(device)} (non collegata)</option>`);
    return opts.join('');
  }

  const OS = [['raspberry', 'Raspberry Pi'], ['windows', 'PC Windows'], ['macos', 'Mac (macOS)'], ['linux', 'PC Linux']];
  function computerBody() {
    const c = st?.computer;
    const guess = c?.kind === 'raspberry' ? 'raspberry' : c?.kind === 'linux' ? 'linux' : '';
    const os = hw.computer.os || guess;
    return `<div class="hw-row">
        <label class="su-field"><span>Navigate Core Major gira su</span><select class="set-select" id="hw-os">
          <option value="" ${os ? '' : 'selected'}>— scegli —</option>
          ${OS.map(([v, l]) => `<option value="${v}" ${v === os ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
        <div class="hw-code"><span>Codice identificativo</span><b>${esc(c?.code || '—')}</b></div>
        <button class="set-btn" id="hw-copy" ${c?.code ? '' : 'disabled'}>Copia</button>
      </div>
      <p class="muted-s">Il codice serve per avere il codice di attivazione (Setup → Attivazione): mandalo a chi ti ha dato Navigate Core Major.${c?.kind === 'docker' ? ' Con Docker il codice e le impostazioni restano nei dati di Navigate (il volume navigate-dati): finché non lo cancelli, restano anche dopo un aggiornamento o un riavvio.' : ''}</p>
      ${os === 'raspberry' ? `<div class="hw-sub">
        <b>Scheda SD di riserva o passaggio a SSD</b>
        <p class="muted-s"><b>SD di riserva</b>: metti una scheda SD da almeno 16 GB in un lettore USB, collegalo al Raspberry e in Sistema → Copia di scorta premi "Copia qui". Se un giorno la scheda del Raspberry si rompe, basta mettere quella e riaccendere: si riparte con tutte le impostazioni.</p>
        <p class="muted-s"><b>Passare a un SSD</b> (più veloce e più robusto della SD): collega un SSD USB, per esempio Samsung T7, a una porta USB blu e fai la stessa copia sull'SSD. Poi spegni, togli la SD e riaccendi: il Raspberry parte dall'SSD. La SD che togli resta come riserva.</p>
        <a class="set-btn" href="#system">Apri la Copia di scorta</a>
      </div>` : ''}`;
  }

  function gpsBody() {
    const g = hw.gps;
    return `<div class="hw-row">
        <label class="su-field"><span>Porta</span><select class="set-select" id="hw-gps-dev">${portOptions(g.device)}</select></label>
        <label class="su-field"><span>Velocità</span><select class="set-select" id="hw-gps-baud">
          <option value="0" ${g.baud ? '' : 'selected'}>Automatica</option>
          ${BAUDS.map((b) => `<option value="${b}" ${b === g.baud ? 'selected' : ''}>${b} baud</option>`).join('')}</select></label>
        <button class="set-btn" data-ports>Cerca di nuovo le porte</button>
      </div>
      <div data-detail="gps"></div>`;
  }

  // Porte USB della Heltec, più la strada senza fili: ESP-NOW tramite la 8DI8DO (cavo di rete)
  function heltecOptions(device) {
    const net = device === '8di8do';
    const list = ports.filter((p) => /Espressif|CP210/.test(p.path));
    // Il core segna come "usate" tutte queste porte (non sono per il GPS): qui si possono scegliere.
    // Serve con due schede uguali, per esempio la Heltec e la radio di Chimera: il nome ha il MAC.
    const opts = [`<option value="auto" ${device === 'auto' ? 'selected' : ''}>USB, automatica (cerca da sola)</option>`]
      .concat(list.map((p) => `<option value="${esc(p.path)}" ${p.path === device ? 'selected' : ''}>USB: ${esc(p.name)}</option>`));
    if (!net && device !== 'auto' && !list.some((p) => p.path === device)) opts.push(`<option value="${esc(device)}" selected>${esc(device)} (non collegata)</option>`);
    opts.push(`<option value="8di8do" ${net ? 'selected' : ''}>Senza fili: ESP-NOW tramite la 8DI8DO</option>`);
    return opts.join('');
  }

  function heltecBody() {
    return `<div class="hw-row">
        <div class="hw-code"><span>Modello</span><b style="font-family:inherit;letter-spacing:0;font-size:18px">Heltec WiFi LoRa 32 V4 con GPS</b></div>
        <label class="su-field"><span>Collegamento</span><select class="set-select" id="hw-heltec-dev">${heltecOptions(hw.heltec.device)}</select></label>
      </div>
      ${hw.heltec.device === '8di8do' ? `<p class="su-hint">Senza fili: la Heltec (firmware modem 0.4.0 o successivo) e il giroscopio parlano in ESP-NOW con la scheda 8DI8DO (firmware 0.3.0 o successivo), che li passa al computer sul cavo di rete, porta 4211. La Heltec ha bisogno solo dell'alimentazione: può stare in alto, vicino alle antenne. La prima volta si agganciano da sole.</p>` : ''}
      <div data-detail="heltec"></div>
      <div class="hw-row"><button class="set-btn" data-goto="lora">Impostazioni LoRa</button></div>`;
  }

  function gyroBody() {
    const g = hw.gyro;
    return `<div class="hw-row">
        <div class="su-field"><span>Modello</span><div class="hw-seg">
          <button class="${g.kind !== 'ethernet' ? 'on' : ''}" data-gyro-kind="wireless">ESP32-S3 + GY-BNO08X (senza fili)</button><button class="${g.kind === 'ethernet' ? 'on' : ''}" data-gyro-kind="ethernet">ESP32-S3-ETH (cavo Ethernet)</button></div></div>
      </div>
      ${g.kind === 'ethernet' ? `<div class="hw-row">
        <label class="su-field"><span>Indirizzo IP della scheda</span><input type="text" inputmode="decimal" data-ip="gyro" value="${esc(g.ip || '')}" placeholder="192.168.50.12" maxlength="40"></label>
        <div class="hw-code"><span>Porta</span><b style="font-size:18px">10110</b></div>
      </div>
      <p class="muted-s">ESP32-S3-ETH con sensore BNO08x (SDA GPIO16, SCL GPIO17) e firmware gyro-eth: manda prua, sbandamento e beccheggio al core col cavo di rete, senza la Heltec. Il montaggio si regola dalla pagina Giroscopio.</p>
      <div data-detail="gyro"></div>`
    : '<p class="muted-s">ESP32-S3 con sensore GY-BNO08X: manda prua, sbandamento e beccheggio alla Heltec senza fili. Si associa e si monta dalla pagina Giroscopio.</p>'}
      <div class="hw-row"><button class="set-btn" data-goto="gyro">Impostazioni giroscopio</button></div>`;
  }

  function boardBody(k, port, note) {
    return `<div class="hw-row">
        <label class="su-field"><span>Indirizzo IP della scheda</span><input type="text" inputmode="decimal" data-ip="${k}" value="${esc(hw[k].ip || '')}" placeholder="${k === 'board8' ? '192.168.50.10' : '192.168.50.11'}" maxlength="40"></label>
        <div class="hw-code"><span>Porta</span><b style="font-size:18px">${port}</b></div>
      </div>
      <p class="muted-s">${note}</p>
      <div data-detail="${k}"></div>
      <div class="hw-row"><button class="set-btn" data-goto="arch">Architettura</button><button class="set-btn" data-goto="io">Ingressi e uscite</button></div>`;
  }

  function n2kBody() {
    const heltec = n2kSource() === 'heltec';
    return `<div class="hw-row">
        <div class="su-field"><span>Arriva al Raspberry</span><div class="hw-seg">
          <button class="${heltec ? '' : 'on'}" data-n2k-source="board8">Dalla 8DI8DO (cavo di rete)</button><button class="${heltec ? 'on' : ''}" data-n2k-source="heltec">Dalla Heltec V4 (USB)</button></div></div>
      </div>
      ${heltec ? `<p class="muted-s">Un ponte ESP32 con modulo CAN si collega alla rete NMEA 2000 della barca (solo lettura: Navigate non scrive mai sulla rete) e manda i dati senza fili alla Heltec, che li passa al Raspberry sul cavo USB. Arrivano vento, profondità, velocità, temperature, prua, batteria e navi AIS. I dati del motore no: per quelli serve la 8DI8DO.</p>
      <div data-detail="n2k"></div>
      <div class="hw-row"><button class="set-btn" id="hw-n2k-pair">Associa un altro ponte</button><span class="muted-s" id="hw-n2k-msg"></span></div>`
    : `<p class="muted-s">La 8DI8DO si collega alla rete NMEA 2000 della barca con il suo ingresso CAN (solo lettura: Navigate non scrive mai sulla rete) e passa i messaggi al Raspberry sul cavo di rete. Arrivano vento, profondità, velocità, motore e quello che gli strumenti mettono in rete.</p>`}`;
  }

  function powerBody() {
    return `<p class="muted-s">Si leggono via Bluetooth, senza fili: caricabatterie e regolatori Victron (Blue Smart, SmartSolar, Orion Smart) con la loro chiave da VictronConnect, tester BM6 sulle batterie al piombo, BMS delle batterie al litio LiTime. Batterie, caricabatterie e schema dell'impianto si impostano nella pagina Impianto elettrico.</p>
      <div class="hw-row"><button class="set-btn" data-goto="power">Impianto elettrico</button></div>`;
  }

  function camerasBody() {
    const v = on('vision');
    return `<p class="muted-s">Telecamere IP via rete (ONVIF e RTSP), anche brandeggiabili: si vedono sugli schermi e si girano da sole verso i pericoli. Indirizzi, utenti e brandeggio si impostano nella pagina Telecamere.</p>
      <div class="hw-row"><button class="set-btn" data-goto="cameras">Telecamere</button></div>
      <div class="hw-sub">
        <div class="hw-top" style="grid-template-columns:1fr auto">
          <div class="hw-tt"><b>Riconoscimento oggetti (Hailo)</b><span class="muted-s">Con la scheda Hailo-8 sul Raspberry: barche, persone e boe riquadrate nelle immagini delle telecamere.</span></div>
          <div class="hw-side">${yesNo('vision', v, false, 'Lo uso?')}<div data-live="vision"></div></div>
        </div>
      </div>`;
  }

  function aisBody() {
    return `<div class="hw-row">
        <div class="su-field"><span>Arriva al Raspberry</span><div class="hw-tags"><span>Dalla rete NMEA 2000</span><span>Da un ricevitore AIS (USB o rete)</span></div></div>
      </div>
      <p class="muted-s">Il core prende i messaggi AIS da dove arrivano: dalla rete NMEA 2000 della barca (attraverso la 8DI8DO) o da un ricevitore AIS collegato via USB o in rete. Le navi compaiono sulla carta con i loro allarmi di collisione; distanze e allarmi si impostano nella pagina Traffico.</p>
      <div class="hw-row"><button class="set-btn" data-goto="traffic">Traffico</button></div>`;
  }

  function pilotBody() {
    const p = st?.pilot;
    return `<p class="muted-s">Autohelm ST4000 (e piloti Raymarine simili) su SeaTalk 1: lo stato si legge, e con l'interfaccia SeaTalk si danno gli stessi comandi del telecomando (Auto, Standby, ±1°, ±10°, virata). ${p && !p.link ? 'Manca ancora l\'interfaccia SeaTalk: per ora il pilota si può solo leggere, se passa dalla rete NMEA 2000.' : ''}</p>
      <div class="hw-row"><button class="set-btn" data-goto="boat">Impostazioni pilota</button></div>`;
  }

  function strip() {
    const items = [['computer', 'Computer'], ['gps', 'GPS USB'], ['internet', 'Internet'], ['heltec', 'Heltec'], ['gyro', 'Giroscopio'], ['board8', '8DI8DO'], ['relays16', 'Relè 16'], ['n2k', 'NMEA 2000'], ['power', 'Batterie'], ['cameras', 'Telecamere'], ['ais', 'AIS'], ['pilot', 'Pilota']];
    return `<nav class="hw-strip">${items.map(([k, l]) => `<button class="hw-chip" data-jump="${k}">${ic(k)}<span>${l}</span><i data-dot="${k}" class="hw-dot"></i></button>`).join('')}</nav>`;
  }

  // ---------- Disegno ----------
  function render() {
    if (!root) return;
    load();
    const hgps = heltecGps();
    root.querySelector('#hw-body').innerHTML = `
      <p class="muted su-note">Dall'alto in basso, in ordine di importanza, quello che può esserci a bordo. Per ogni voce rispondi "C'è a bordo?": se sì, sotto compaiono lo stato e le impostazioni. Quello che scegli qui, e quello che il core riconosce da solo, si vede anche nella pagina Stato.</p>
      ${strip()}
      ${card('computer', '', 'Computer', 'Il Raspberry o il computer su cui gira Navigate Core Major', { body: computerBody() })}
      ${card('gps', 1, 'GPS USB', 'Il minimo per navigare senza Internet: posizione, rotta e velocità sulla carta offline, rotte, giornale e allarmi. Va bene qualsiasi GPS USB NMEA 0183 (GPS "a mouse", chiavette u-blox).', {
    toggle: { on: hw.gps.enabled && !hgps, disabled: hgps, note: hgps ? 'C\'è la Heltec V4: la posizione arriva dal suo GPS, quindi il GPS USB non serve e resta spento.' : '' },
    body: gpsBody(),
  })}
      ${card('internet', 2, 'Internet', 'Telefono, router portatile o router di bordo. In più: previsione meteo (tenuta per quando la rete manca), carte online e aggiornamenti. Non c\'è niente da accendere: si usa da sola quando c\'è.')}
      ${card('heltec', 3, 'Heltec V4 con LoRa e GPS', 'Radio LoRa per vedere le barche amiche, l\'uomo a mare e i rischi di collisione anche senza AIS. Ha anche il GPS: con lei il GPS USB non serve.', {
    toggle: { on: on('heltec') },
    body: heltecBody(),
  })}
      ${card('gyro', 4, 'Giroscopio', 'Prua, sbandamento e beccheggio: la barca sulla carta punta dove punta davvero, anche da ferma.', {
    toggle: { on: on('gyro') },
    body: gyroBody(),
  })}
      ${card('board8', 5, 'Scheda 8DI8DO', 'La scheda base via cavo di rete (Waveshare ESP32-S3-POE-ETH-8DI-8DO): 8 ingressi per allarmi e contatti, 8 uscite e l\'ingresso NMEA 2000 della barca.', {
    toggle: { on: on('board8') },
    body: boardBody('board8', 4210, 'Collegala alla presa di rete del Raspberry (direttamente o con uno switch). Sulla presa di rete il Raspberry deve avere l\'indirizzo 192.168.50.1.'),
  })}
      ${card('relays16', 6, 'Modbus 16 relè', 'In aggiunta alla 8DI8DO: 16 relè da 10 A per i servizi, gli interruttori A1…A16 del pannello elettrico (Waveshare Modbus POE ETH Relay 16CH).', {
    toggle: { on: on('relays16') },
    body: boardBody('relays16', 4196, 'Ha due prese di rete: una verso il Raspberry, l\'altra può andare alla 8DI8DO. Nelle sue impostazioni (pagina web della scheda) si cambia solo l\'indirizzo IP: resta in modo trasparente, protocollo "None", porta 4196.'),
  })}
      ${card('n2k', 7, 'NMEA 2000', 'La rete degli strumenti della barca: vento, profondità, velocità, motore, AIS se c\'è sulla rete.', {
    toggle: { on: on('n2k') },
    body: n2kBody(),
  })}
      ${card('power', 8, 'Batterie e caricabatterie', 'Tensione, corrente e carica di batterie, caricabatterie, pannelli solari e alternatore, letti via Bluetooth.', {
    toggle: { on: on('power') },
    body: powerBody(),
  })}
      ${card('cameras', 9, 'Telecamere e riconoscimento', 'Le telecamere di bordo e il riconoscimento di barche e persone nelle immagini.', {
    toggle: { on: on('cameras') },
    body: camerasBody(),
  })}
      ${card('ais', 10, 'AIS', 'Le navi intorno: nome, rotta, velocità e rischio di collisione.', {
    toggle: { on: on('ais') },
    body: aisBody(),
  })}
      ${card('pilot', 11, 'Pilota automatico', 'Il pilota della barca, letto e comandato dagli schermi.', {
    toggle: { on: on('pilot') },
    body: pilotBody(),
  })}`;
    bind();
    renderLive();
  }

  // Le parti che cambiano a ogni lettura dello stato, senza ridisegnare i comandi.
  function renderLive() {
    if (!root) return;
    for (const [k, f] of Object.entries(STATES)) {
      const s = f();
      const el = root.querySelector(`[data-live="${k}"]`);
      if (el) el.innerHTML = pill(s);
      const dot = root.querySelector(`[data-dot="${k}"]`);
      if (dot) dot.className = `hw-dot ${s[0]}`;
    }
    const idot = root.querySelector('[data-dot="internet"]');
    if (idot) idot.className = 'hw-dot info';
    const g = st?.gps, gd = root.querySelector('[data-detail="gps"]');
    if (gd) {
      const p = vals['nav.position'];
      gd.innerHTML = !g?.enabled ? ''
        : g.state === 'connected' ? `<p class="muted-s">Su ${esc(g.port)} a ${esc(g.portBaud)} baud · ${esc(g.sentences)} frasi</p>${st.demo
          ? '<p class="muted-s">Modalità dimostrazione accesa: il GPS vero si sente qui ma sugli schermi va la barca simulata.</p>'
          : p?.fresh && p.src === 'gps-usb' ? `<p class="hw-pos">📍 ${esc(fmtPos(p.value))}</p>` : '<p class="muted-s">Ancora senza posizione: all\'aperto, o vicino a una finestra, il GPS trova i satelliti in qualche minuto.</p>'}`
          : g.state === 'notfound' ? '<p class="muted-s">Controlla che sia collegato; se l\'hai appena attaccato aspetta qualche secondo.</p>' : '';
    }
    for (const k of ['board8', 'relays16']) {
      const el = root.querySelector(`[data-detail="${k}"]`), b = st?.[k];
      if (el) el.innerHTML = b?.enabled && !b.connected && b.error ? `<p class="muted-s">${esc(b.error)}</p>` : '';
    }
    const gy = st?.gyro, gyd = root.querySelector('[data-detail="gyro"]');
    if (gyd) gyd.innerHTML = gy?.info ? `<p class="muted-s">${esc(gy.info)}</p>` : gy?.enabled && gy.error ? `<p class="muted-s">${esc(gy.error)}</p>` : '';
    const br = st?.n2k?.bridge, bd = root.querySelector('[data-detail="n2k"]');
    if (bd) {
      bd.innerHTML = !br ? ''
        : br.supported === false ? `<p class="su-hint">La Heltec ha il firmware <span>${esc(br.firmware)}</span>: per l'NMEA 2000 serve il 0.6.0 o successivo.</p>`
          : br.mac ? `<p class="muted-s"><span>Ponte associato</span>: <b>${esc(br.mac)}</b>${br.lastAgeMs != null && br.lastAgeMs < 10000 ? ` · <b>${esc(br.rate)}</b> <span>messaggi al secondo dalla rete</span>` : ''}</p>`
            : br.supported ? '<p class="muted-s">Nessun ponte ancora associato: il primo che la Heltec sente si associa da solo.</p>' : '';
    }
    const h = st?.heltec, hd = root.querySelector('[data-detail="heltec"]');
    if (hd) hd.innerHTML = h?.info ? `<p class="muted-s">${esc(h.info)}</p>` : h?.error && h.enabled ? `<p class="muted-s">${esc(h.error)}</p>` : '';
  }

  function bind() {
    root.querySelectorAll('[data-yn]').forEach((b) => b.addEventListener('click', () => {
      hw[b.dataset.yn].enabled = b.dataset.v === '1';
      io.set(hw); render();
      // Sì e No valgono subito: accendono o spengono davvero l'apparecchio.
      io.save();
    }));
    root.querySelectorAll('[data-jump]').forEach((b) => b.addEventListener('click', () => {
      root.querySelector(`#hw-${b.dataset.jump}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }));
    root.querySelectorAll('[data-goto]').forEach((b) => b.addEventListener('click', () => { location.hash = b.dataset.goto; }));
    root.querySelectorAll('[data-ports]').forEach((b) => b.addEventListener('click', async () => { await poll(true); render(); }));
        root.querySelectorAll('[data-gyro-kind]').forEach((b) => b.addEventListener('click', () => { hw.gyro.kind = b.dataset.gyroKind; io.set(hw); render(); io.save(); }));
    root.querySelectorAll('[data-n2k-source]').forEach((b) => b.addEventListener('click', () => { hw.n2k.source = b.dataset.n2kSource; io.set(hw); render(); io.save(); }));
    root.querySelector('#hw-n2k-pair')?.addEventListener('click', async () => {
      const msg = root.querySelector('#hw-n2k-msg');
      let r = null;
      try { r = await io.api('POST', '/api/v1/hardware/n2k-bridge', { action: 'pair' }); } catch { /* sotto */ }
      msg.textContent = r?.ok ? 'Fatto: ora si associa il primo ponte che la Heltec sente.' : r?.json?.error || 'Il core non risponde';
      poll(false);
    });
    root.querySelector('#hw-os')?.addEventListener('change', (e) => { hw.computer.os = e.target.value; touch(); render(); });
    root.querySelector('#hw-copy')?.addEventListener('click', async (e) => {
      try { await navigator.clipboard.writeText(st?.computer?.code || ''); e.target.textContent = 'Copiato'; } catch { e.target.textContent = 'Non copiato'; }
    });
    root.querySelector('#hw-gps-dev')?.addEventListener('change', (e) => { hw.gps.device = e.target.value; touch(); });
    root.querySelector('#hw-gps-baud')?.addEventListener('change', (e) => { hw.gps.baud = +e.target.value; touch(); });
    root.querySelectorAll('[data-ip]').forEach((i) => i.addEventListener('input', () => { hw[i.dataset.ip].ip = i.value.trim(); touch(); }));
    root.querySelector('#hw-heltec-dev')?.addEventListener('change', (e) => { hw.heltec.device = e.target.value; touch(); });
  }

  return {
    render,
    async refresh() {
      await poll(true);
      render();
      clearInterval(timer);
      timer = setInterval(() => {
        if (root.hidden || document.hidden) return;
        poll(false);
      }, 2000);
    },
    saved: () => poll(false),
  };
}
