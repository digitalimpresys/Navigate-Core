// Setup → Configurazione: cosa c'è a bordo, un livello alla volta. Si parte dal minimo
// (livello 1: Raspberry o computer con un GPS USB, senza Internet) e si aggiunge un pezzo per
// volta. Sezione "hardware" di setup.json; lo stato del GPS USB arriva da GET /api/v1/hardware
// (con ?ports=1 anche le porte seriali viste dal Raspberry).

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export const BAUDS = [4800, 9600, 38400, 115200];

export function defaultHardware() {
  return { computer: { os: '' }, gps: { enabled: false, device: 'auto', baud: 0 }, heltec: { enabled: false, device: 'auto' } };
}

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
  let ports = [];
  let pos = null;      // posizione dal GPS USB, se fresca
  let timer = null;

  function load() {
    hw = io.get() || defaultHardware();
    hw.computer ??= { os: '' };
    hw.heltec ??= { enabled: false, device: 'auto' };
  }

  async function poll(withPorts) {
    let r = null;
    try { r = await io.api('GET', `/api/v1/hardware${withPorts ? '?ports=1' : ''}`); } catch { r = null; }
    st = r?.ok ? r.json : null;
    if (st?.ports) ports = st.ports;
    pos = null;
    if (st?.gps?.state === 'connected') {
      let s = null;
      try { s = await io.api('GET', '/api/v1/state'); } catch { s = null; }
      const v = s?.ok ? s.json?.values?.['nav.position'] : null;
      if (v?.fresh && v.src === 'gps-usb') pos = v.value;
    }
    renderState();
  }

  function gpsState() {
    const g = st?.gps;
    if (!st) return '<span class="su-state">Il core non risponde…</span>';
    if (!hw.gps.enabled) return '<span class="su-state">GPS USB non usato</span>';
    if (!g?.enabled) return '<span class="su-state warn">● Salva per accendere il GPS USB</span>';
    const demo = st.demo ? '<p class="muted-s">Modalità dimostrazione accesa: il GPS vero si sente qui ma sugli schermi va la barca simulata.</p>' : '';
    switch (g.state) {
      case 'connected': {
        const age = g.lastAgeMs == null ? null : Math.round(g.lastAgeMs / 1000);
        const ok = age != null && age < 5;
        return `<span class="su-state ${ok ? 'good' : 'warn'}">${ok ? '✓' : '●'} GPS collegato su ${esc(g.port)} a ${esc(g.portBaud)} baud · ${esc(g.sentences)} frasi${ok ? '' : ' · in attesa di dati'}</span>
          ${st.demo ? demo : pos ? `<p class="su-state good" style="font-family:ui-monospace,monospace">📍 ${esc(fmtPos(pos))}</p>` : '<p class="muted-s">Ancora senza posizione: all\'aperto, o vicino a una finestra, il GPS trova i satelliti in qualche minuto.</p>'}`;
      }
      case 'searching': return `<span class="su-state">… Cerco il GPS sulle porte USB</span>${demo}`;
      case 'notfound': return `<span class="su-state bad">✕ Nessun GPS USB trovato. Controlla che sia collegato; se l'hai appena attaccato aspetta qualche secondo.</span>${demo}`;
      default: return '<span class="su-state">GPS USB spento</span>';
    }
  }

  function heltecState() {
    const h = st?.heltec;
    if (!st) return '';
    if (!h?.inConfigFile && !hw.heltec.enabled) return '<span class="su-state">Heltec non usata</span>';
    if (!h?.inConfigFile && !h?.enabled) return '<span class="su-state warn">● Salva per accendere la Heltec</span>';
    const age = h.lastAgeMs == null ? null : Math.round(h.lastAgeMs / 1000);
    const info = h.info ? ` · <span class="muted-s">${esc(h.info)}</span>` : '';
    if (h.connected && age != null && age < 10) return `<span class="su-state good">✓ Heltec collegata, riceve dati${info}</span>`;
    if (h.connected) return `<span class="su-state warn">● Heltec collegata, in attesa di dati${info}</span>`;
    if (h.inConfigFile && h.connected == null) return '<span class="su-state">Lo stato si vede nella pagina Stato.</span>';
    return `<span class="su-state bad">✕ ${esc(h.error || 'Heltec non collegata')}</span>`;
  }

  function renderState() {
    const el = root?.querySelector('#hw-gps-state');
    if (el) el.innerHTML = gpsState();
    const he = root?.querySelector('#hw-heltec-state');
    if (he) he.innerHTML = heltecState();
  }

  function heltecCard() {
    const h = hw.heltec, file = !!st?.heltec?.inConfigFile;
    const ports2 = [`<option value="auto" ${h.device === 'auto' ? 'selected' : ''}>Automatica (cerca da sola)</option>`]
      .concat(ports.filter((p) => /Espressif|CP210/.test(p.path)).map((p) => `<option value="${esc(p.path)}" ${p.path === h.device ? 'selected' : ''}>${esc(p.name)}</option>`));
    if (h.device !== 'auto' && !ports.some((p) => p.path === h.device)) ports2.push(`<option value="${esc(h.device)}" selected>${esc(h.device)} (non collegata)</option>`);
    return `<div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">3</span><span>Heltec con LoRa e GPS integrato</span></div>
        <p class="muted-s mp-sub">Una Heltec V4 (o V2) con il firmware Navigate collegata via USB: radio LoRa per vedere le barche amiche, l'uomo a mare e i rischi di collisione anche senza AIS, più il GPS della V4. Riceve anche il giroscopio senza fili.</p>
        ${file ? '<p class="muted-s">La Heltec è impostata nel file di configurazione del Raspberry (core.toml): si comanda da lì e qui si vede solo lo stato.</p>' : `
        <label class="su-check"><input type="checkbox" id="hw-heltec-on" ${h.enabled ? 'checked' : ''}> <span>Uso una Heltec collegata a questo Raspberry</span></label>
        <div class="sp-btns" ${h.enabled ? '' : 'hidden'} id="hw-heltec-opts">
          <label class="su-field"><span>Porta</span><select class="set-select" id="hw-heltec-dev">${ports2.join('')}</select></label>
        </div>`}
        <div id="hw-heltec-state"></div>
        <div class="sp-btns"><button class="set-btn" data-goto="lora">Impostazioni LoRa</button><button class="set-btn" data-goto="gyro">Giroscopio</button></div>
      </div>`;
  }

  const OS = [['raspberry', 'Raspberry Pi'], ['windows', 'PC Windows'], ['macos', 'Mac (macOS)'], ['linux', 'PC Linux']];
  function computerCard() {
    const c = st?.computer;
    const guess = c?.kind === 'raspberry' ? 'raspberry' : c?.kind === 'linux' ? 'linux' : '';
    const os = hw.computer.os || guess;
    const seen = !c ? 'Il core non risponde…'
      : c.kind === 'raspberry' ? `Riconosciuto: ${esc(c.model || 'Raspberry Pi')}`
        : c.kind === 'docker' ? 'Navigate Core gira in Docker: scegli tu su quale computer'
          : `Riconosciuto: computer Linux${c.model ? ` (${esc(c.model)})` : ''}`;
    return `<div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">●</span><span>Computer</span></div>
        <p class="muted-s mp-sub">${seen}</p>
        <div class="sp-btns">
          <label class="su-field"><span>Navigate Core gira su</span><select class="set-select" id="hw-os">
            <option value="" ${os ? '' : 'selected'}>— scegli —</option>
            ${OS.map(([v, l]) => `<option value="${v}" ${v === os ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
          <span>Codice identificativo <b style="font-size:22px;letter-spacing:.1em;font-family:ui-monospace,monospace">${esc(c?.code || '—')}</b></span>
          <button class="set-btn" id="hw-copy" ${c?.code ? '' : 'disabled'}>Copia</button>
        </div>
        <p class="muted-s">Il codice serve per avere il codice di attivazione (Setup → Attivazione): mandalo a chi ti ha dato Navigate Core.${c?.kind === 'docker' ? ' Nella prova con Docker il codice può cambiare a ogni installazione: per l\'attivazione vera serve un Raspberry o un computer Linux.' : ''}</p>
      </div>`;
  }

  function render() {
    if (!root) return;
    load();
    const g = hw.gps;
    const portOpts = [`<option value="auto" ${g.device === 'auto' ? 'selected' : ''}>Automatica (cerca da sola)</option>`]
      .concat(ports.map((p) => `<option value="${esc(p.path)}" ${p.path === g.device ? 'selected' : ''} ${p.used ? 'disabled' : ''}>${esc(p.name)}${p.used ? ' (già usata)' : ''}</option>`));
    if (g.device !== 'auto' && !ports.some((p) => p.path === g.device)) portOpts.push(`<option value="${esc(g.device)}" selected>${esc(g.device)} (non collegata)</option>`);
    root.querySelector('#hw-body').innerHTML = `
      <p class="muted su-note">Scegli cosa c'è a bordo. Si parte dal minimo e si aggiunge un pezzo alla volta: ogni livello comprende quelli prima. Quello che scegli qui, e quello che il core riconosce da solo, si vede nella pagina Stato.</p>
      ${computerCard()}
      <div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">1</span><span>Il minimo: Raspberry o computer con un GPS USB, senza Internet</span></div>
        <p class="muted-s mp-sub">Basta per navigare: posizione, rotta e velocità sulla carta offline, rotte e waypoint, giornale di bordo, allarmi di arrivo e di perdita del GPS. Va bene qualsiasi GPS USB che parli NMEA 0183 (GPS "a mouse", chiavette u-blox).</p>
        <label class="su-check"><input type="checkbox" id="hw-gps-on" ${g.enabled ? 'checked' : ''}> <span>Uso un GPS USB collegato a questo Raspberry</span></label>
        <div class="sp-btns" ${g.enabled ? '' : 'hidden'} id="hw-gps-opts">
          <label class="su-field"><span>Porta</span><select class="set-select" id="hw-gps-dev">${portOpts.join('')}</select></label>
          <label class="su-field"><span>Velocità</span><select class="set-select" id="hw-gps-baud">
            <option value="0" ${g.baud ? '' : 'selected'}>Automatica</option>
            ${BAUDS.map((b) => `<option value="${b}" ${b === g.baud ? 'selected' : ''}>${b} baud</option>`).join('')}</select></label>
          <button class="set-btn" id="hw-ports">Cerca di nuovo le porte</button>
        </div>
        <div id="hw-gps-state"></div>
      </div>
      <div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">2</span><span>Come il livello 1, con Internet (telefono, router portatile o router di bordo)</span></div>
        <p class="muted-s mp-sub">In più: previsione meteo scaricata e tenuta per quando la rete manca, carte online e aggiornamenti. Non c'è niente da accendere: basta che il Raspberry sia collegato a Internet.</p>
      </div>
      ${heltecCard()}`;
    renderState();
    const changed = () => { io.dirty(); };
    root.querySelector('#hw-os').addEventListener('change', (e) => { hw.computer.os = e.target.value; io.set(hw); changed(); });
    root.querySelector('#hw-copy').addEventListener('click', async (e) => {
      try { await navigator.clipboard.writeText(st?.computer?.code || ''); e.target.textContent = 'Copiato'; } catch { e.target.textContent = 'Non copiato'; }
    });
    root.querySelector('#hw-gps-on').addEventListener('change', (e) => {
      hw.gps.enabled = e.target.checked;
      root.querySelector('#hw-gps-opts').hidden = !hw.gps.enabled;
      io.set(hw); changed(); renderState();
    });
    root.querySelector('#hw-gps-dev').addEventListener('change', (e) => { hw.gps.device = e.target.value; io.set(hw); changed(); });
    root.querySelector('#hw-gps-baud').addEventListener('change', (e) => { hw.gps.baud = +e.target.value; io.set(hw); changed(); });
    root.querySelectorAll('[data-goto]').forEach((b) => b.addEventListener('click', () => { location.hash = b.dataset.goto; }));
    root.querySelector('#hw-heltec-on')?.addEventListener('change', (e) => {
      hw.heltec.enabled = e.target.checked;
      root.querySelector('#hw-heltec-opts').hidden = !hw.heltec.enabled;
      io.set(hw); changed(); renderState();
    });
    root.querySelector('#hw-heltec-dev')?.addEventListener('change', (e) => { hw.heltec.device = e.target.value; io.set(hw); changed(); });
    root.querySelector('#hw-ports').addEventListener('click', async () => { await poll(true); render(); });
  }

  return {
    render,
    current: () => { load(); return hw; },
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
