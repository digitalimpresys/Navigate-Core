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
    heltec: { enabled: false, device: 'auto', gps: true },
    gyro: { enabled: false, kind: 'wireless' },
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
  bt: '<path d="M7 7l10 10-5 4V3l5 4L7 17"/>',
  cam: '<rect x="2" y="6" width="14" height="12" rx="2"/><path d="M16 10l6-3v10l-6-3"/>',
  pilot: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2"/><path d="M12 3v7M12 14v7M3 12h7M14 12h7"/>',
};
const ic = (k) => `<svg viewBox="0 0 24 24" class="ic">${ICON[k]}</svg>`;

// Le voci che verranno, nell'ordine scelto con Gianni.
const NEXT = [
  ['n2k', 'Strumenti NMEA 2000', 'vento, profondità, motore attraverso la 8DI8DO'],
  ['ais', 'AIS', 'le navi intorno'],
  ['io', 'Schede di ingressi e uscite', '8DI8DO, modbus16relays e pannello elettrico'],
  ['bt', 'Batterie e caricabatterie Bluetooth', 'Victron, BM6, LiTime'],
  ['cam', 'Telecamere e riconoscimento', 'telecamere IP e Hailo'],
  ['pilot', 'Pilota automatico', 'SeaTalk 1'],
];
const SHORT = { n2k: 'NMEA 2000', ais: 'AIS', io: 'Ingressi e uscite', bt: 'Batterie', cam: 'Telecamere', pilot: 'Pilota' };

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
  const heltecGps = () => hw.heltec.enabled && hw.heltec.gps !== false;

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
    if (!g.enabled) return ['warn', 'da salvare'];
    if (g.state === 'connected') {
      const age = g.lastAgeMs == null ? 99 : g.lastAgeMs / 1000;
      return age < 5 ? ['good', 'funziona'] : ['warn', 'collegato, senza dati'];
    }
    if (g.state === 'searching') return ['info', 'lo sto cercando…'];
    return ['bad', 'non trovato'];
  }
  function heltecState() {
    const h = st?.heltec;
    if (h?.inConfigFile) {
      if (h.connected == null) return ['info', 'nel file di configurazione'];
    } else if (!hw.heltec.enabled) return ['off', 'non c\'è'];
    if (!h) return ['warn', 'il core non risponde'];
    if (!h.inConfigFile && !h.enabled) return ['warn', 'da salvare'];
    const age = h.lastAgeMs == null ? 99 : h.lastAgeMs / 1000;
    if (h.connected && age < 10) return ['good', 'funziona'];
    if (h.connected) return ['warn', 'collegata, senza dati'];
    return ['bad', h.error ? 'non collegata' : 'non trovata'];
  }
  function gyroState() {
    if (!hw.gyro.enabled) return ['off', 'non c\'è'];
    if (hw.gyro.kind === 'ethernet') return ['info', 'via cavo: in preparazione'];
    if (!hw.heltec.enabled && !st?.heltec?.inConfigFile) return ['bad', 'serve la Heltec'];
    const v = vals['sys.imu.calibration'];
    if (v?.fresh) return ['good', `funziona · taratura ${v.value}/3`];
    return ['warn', 'nessun dato dal giroscopio'];
  }
  const STATES = { computer: computerState, gps: gpsState, heltec: heltecState, gyro: gyroState };

  const MARK = { good: '✓', warn: '●', bad: '✕', info: '…', off: '–' };
  const pill = ([lvl, txt]) => `<span class="hw-pill ${lvl}">${MARK[lvl]} ${esc(txt)}</span>`;

  // ---------- Pezzi della pagina ----------
  function yesNo(key, on, disabled) {
    return `<div class="hw-yn">
      <span class="hw-yn-q">C'è a bordo?</span>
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
        <label class="su-field"><span>Navigate Core gira su</span><select class="set-select" id="hw-os">
          <option value="" ${os ? '' : 'selected'}>— scegli —</option>
          ${OS.map(([v, l]) => `<option value="${v}" ${v === os ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
        <div class="hw-code"><span>Codice identificativo</span><b>${esc(c?.code || '—')}</b></div>
        <button class="set-btn" id="hw-copy" ${c?.code ? '' : 'disabled'}>Copia</button>
      </div>
      <p class="muted-s">Il codice serve per avere il codice di attivazione (Setup → Attivazione): mandalo a chi ti ha dato Navigate Core.${c?.kind === 'docker' ? ' Nella prova con Docker il codice può cambiare a ogni installazione: per l\'attivazione vera serve un Raspberry o un computer Linux.' : ''}</p>`;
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

  function heltecBody() {
    const h = hw.heltec;
    if (st?.heltec?.inConfigFile) {
      return `<p class="muted-s">La Heltec è impostata nel file di configurazione del Raspberry (core.toml): si comanda da lì e qui si vede solo lo stato.</p>
        <div data-detail="heltec"></div>
        <div class="hw-row"><button class="set-btn" data-goto="lora">Impostazioni LoRa</button></div>`;
    }
    return `<div class="hw-row">
        <div class="su-field"><span>Modello</span><div class="hw-seg">
          <button class="${h.gps !== false ? 'on' : ''}" data-heltec-gps="1">V4 con GPS</button><button class="${h.gps === false ? 'on' : ''}" data-heltec-gps="0">V2 senza GPS</button></div></div>
        <label class="su-field"><span>Porta</span><select class="set-select" id="hw-heltec-dev">${portOptions(h.device, (p) => /Espressif|CP210/.test(p.path))}</select></label>
      </div>
      <div data-detail="heltec"></div>
      <div class="hw-row"><button class="set-btn" data-goto="lora">Impostazioni LoRa</button></div>`;
  }

  function gyroBody() {
    const g = hw.gyro;
    return `<div class="hw-row">
        <div class="su-field"><span>Collegamento</span><div class="hw-seg">
          <button class="${g.kind !== 'ethernet' ? 'on' : ''}" data-gyro-kind="wireless">Senza fili (ESP32 + Heltec)</button><button class="${g.kind === 'ethernet' ? 'on' : ''}" data-gyro-kind="ethernet">Via cavo Ethernet (Waveshare)</button></div></div>
      </div>
      <p class="muted-s">${g.kind === 'ethernet'
    ? 'Il giroscopio sulla scheda Waveshare via cavo di rete è in preparazione.'
    : 'Il giroscopio (ESP32 con BNO08x) manda prua, sbandamento e beccheggio alla Heltec senza fili: si associa e si monta dalla pagina Giroscopio.'}</p>
      <div class="hw-row"><button class="set-btn" data-goto="gyro">Impostazioni giroscopio</button></div>`;
  }

  function strip() {
    const items = [['computer', 'Computer'], ['gps', 'GPS USB'], ['internet', 'Internet'], ['heltec', 'Heltec'], ['gyro', 'Giroscopio']];
    return `<nav class="hw-strip">${items.map(([k, l]) => `<button class="hw-chip" data-jump="${k}">${ic(k)}<span>${l}</span><i data-dot="${k}" class="hw-dot"></i></button>`).join('')}${NEXT.map(([k]) => `<span class="hw-chip later">${ic(k)}<span>${SHORT[k]}</span></span>`).join('')}</nav>`;
  }

  // ---------- Disegno ----------
  function render() {
    if (!root) return;
    load();
    const hgps = heltecGps();
    const hfile = !!st?.heltec?.inConfigFile;
    root.querySelector('#hw-body').innerHTML = `
      <p class="muted su-note">Dall'alto in basso, in ordine di importanza, quello che può esserci a bordo. Per ogni voce rispondi "C'è a bordo?": se sì, sotto compaiono lo stato e le impostazioni. Quello che scegli qui, e quello che il core riconosce da solo, si vede anche nella pagina Stato.</p>
      ${strip()}
      ${card('computer', '', 'Computer', 'Il Raspberry o il computer su cui gira Navigate Core', { body: computerBody() })}
      ${card('gps', 1, 'GPS USB', 'Il minimo per navigare senza Internet: posizione, rotta e velocità sulla carta offline, rotte, giornale e allarmi. Va bene qualsiasi GPS USB NMEA 0183 (GPS "a mouse", chiavette u-blox).', {
    toggle: { on: hw.gps.enabled && !hgps, disabled: hgps, note: hgps ? 'Con la Heltec V4 la posizione arriva dal suo GPS: il GPS USB non serve e resta spento.' : '' },
    body: gpsBody(),
  })}
      ${card('internet', 2, 'Internet', 'Telefono, router portatile o router di bordo. In più: previsione meteo (tenuta per quando la rete manca), carte online e aggiornamenti. Non c\'è niente da accendere: si usa da sola quando c\'è.')}
      ${card('heltec', 3, 'Heltec con LoRa e GPS', 'Radio LoRa per vedere le barche amiche, l\'uomo a mare e i rischi di collisione anche senza AIS. La V4 ha anche il GPS e sostituisce il GPS USB.', {
    toggle: { on: hw.heltec.enabled || hfile, disabled: hfile },
    body: heltecBody(),
  })}
      ${card('gyro', 4, 'Giroscopio', 'Prua, sbandamento e beccheggio: la barca sulla carta punta dove punta davvero, anche da ferma.', {
    toggle: { on: hw.gyro.enabled },
    body: gyroBody(),
  })}
      <section class="su-card hw-later">
        <b>In arrivo, in quest'ordine</b>
        <ol start="5">${NEXT.map(([k, l, d]) => `<li>${ic(k)}<b>${l}</b><span class="muted-s">${d}</span></li>`).join('')}</ol>
      </section>`;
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
    const h = st?.heltec, hd = root.querySelector('[data-detail="heltec"]');
    if (hd) hd.innerHTML = h?.info ? `<p class="muted-s">${esc(h.info)}</p>` : h?.error && (h.enabled || h.inConfigFile) ? `<p class="muted-s">${esc(h.error)}</p>` : '';
  }

  function bind() {
    root.querySelectorAll('[data-yn]').forEach((b) => b.addEventListener('click', () => {
      hw[b.dataset.yn].enabled = b.dataset.v === '1';
      touch(); render();
    }));
    root.querySelectorAll('[data-jump]').forEach((b) => b.addEventListener('click', () => {
      root.querySelector(`#hw-${b.dataset.jump}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }));
    root.querySelectorAll('[data-goto]').forEach((b) => b.addEventListener('click', () => { location.hash = b.dataset.goto; }));
    root.querySelectorAll('[data-ports]').forEach((b) => b.addEventListener('click', async () => { await poll(true); render(); }));
    root.querySelectorAll('[data-heltec-gps]').forEach((b) => b.addEventListener('click', () => { hw.heltec.gps = b.dataset.heltecGps === '1'; touch(); render(); }));
    root.querySelectorAll('[data-gyro-kind]').forEach((b) => b.addEventListener('click', () => { hw.gyro.kind = b.dataset.gyroKind; touch(); render(); }));
    root.querySelector('#hw-os')?.addEventListener('change', (e) => { hw.computer.os = e.target.value; touch(); });
    root.querySelector('#hw-copy')?.addEventListener('click', async (e) => {
      try { await navigator.clipboard.writeText(st?.computer?.code || ''); e.target.textContent = 'Copiato'; } catch { e.target.textContent = 'Non copiato'; }
    });
    root.querySelector('#hw-gps-dev')?.addEventListener('change', (e) => { hw.gps.device = e.target.value; touch(); });
    root.querySelector('#hw-gps-baud')?.addEventListener('change', (e) => { hw.gps.baud = +e.target.value; touch(); });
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
