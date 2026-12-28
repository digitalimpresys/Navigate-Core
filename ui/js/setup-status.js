// Setup → Stato: quanto lavora il Raspberry (core/src/sysinfo.rs, GET /api/v1/system/status).
// Giudizio in parole semplici, i numeri di adesso, chi consuma, Hailo, le ultime 24 ore
// (due grafici separati: processore e temperatura) e gli eventi.

import { LOCALE } from './i18n.js';
const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const num = (v, d = 0) => (Number.isFinite(v) ? v.toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d }) : '—');
const gb = (b) => (b >= 1e9 ? `${num(b / 1e9, 1)} GB` : `${num(b / 1e6)} MB`);
const hm = (t) => new Date(t).toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' });
const dayHm = (t) => new Date(t).toLocaleString(LOCALE, { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' });
const MARK = { good: '✓', warn: '!', bad: '✕', info: '•' };

function upFor(s) {
  if (!Number.isFinite(s)) return '—';
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d} g ${h} h` : h ? `${h} h ${m} min` : `${m} min`;
}

// Una barra orizzontale con il valore e la soglia di attenzione.
function meter(label, value, pct, cls, sub = '') {
  const w = Math.max(0, Math.min(100, pct || 0));
  return `<div class="st-meter ${cls}"><div class="st-mh"><span>${label}</span><b>${value}</b></div>
    <div class="st-bar"><i style="width:${w}%"></i></div>${sub ? `<div class="st-sub">${sub}</div>` : ''}</div>`;
}
const lvl = (v, warn, bad) => (!Number.isFinite(v) ? '' : v >= bad ? 'bad' : v >= warn ? 'warn' : 'good');

// Grafico a linea delle ultime 24 ore: una sola serie, un solo asse.
function chart(id, pts, key, { unit, max, warn, title }) {
  const W = 600, H = 150, L = 36, R = 8, T = 10, B = 22;
  const data = pts.filter((p) => Number.isFinite(p[key]));
  if (data.length < 2) return `<div class="st-chart"><div class="st-ct">${title}</div><p class="muted-s">Pochi dati: la storia si riempie un punto al minuto.</p></div>`;
  const t1 = data[data.length - 1].t, t0 = Math.min(data[0].t, t1 - 3600e3);
  const top = Math.max(max, ...data.map((p) => p[key]));
  const x = (t) => L + ((t - t0) / (t1 - t0)) * (W - L - R);
  const y = (v) => T + (1 - v / top) * (H - T - B);
  // interruzioni quando mancano più di 3 minuti (Raspberry spento)
  let d = '';
  data.forEach((p, i) => { d += `${i && p.t - data[i - 1].t <= 180e3 ? 'L' : 'M'}${x(p.t).toFixed(1)},${y(p[key]).toFixed(1)}`; });
  const ticks = [0, top / 2, top].map((v) => `<line x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}" class="st-grid"/><text x="${L - 6}" y="${y(v) + 4}" class="st-ax" text-anchor="end">${Math.round(v)}</text>`).join('');
  const hours = [];
  for (let t = Math.ceil(t0 / 3600e3) * 3600e3; t <= t1; t += 3600e3 * (t1 - t0 > 8 * 3600e3 ? 4 : 1)) hours.push(`<text x="${x(t)}" y="${H - 6}" class="st-ax" text-anchor="middle">${hm(t)}</text>`);
  const wl = Number.isFinite(warn) ? `<line x1="${L}" x2="${W - R}" y1="${y(warn)}" y2="${y(warn)}" class="st-warn"/><text x="${W - R}" y="${y(warn) - 4}" class="st-ax" text-anchor="end">attenzione ${warn} ${unit}</text>` : '';
  const peak = data.reduce((a, p) => (p[key] > a[key] ? p : a), data[0]);
  return `<div class="st-chart" data-chart="${id}"><div class="st-ct">${title} <span class="muted-s">massimo ${num(peak[key])} ${unit} alle ${hm(peak.t)}</span></div>
    <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" data-key="${key}" data-unit="${esc(unit)}" data-t0="${t0}" data-t1="${t1}" data-l="${L}" data-r="${R}" data-w="${W}">
      ${ticks}${hours.join('')}${wl}<path d="${d}" class="st-line"/>
      <line class="st-cross" y1="${T}" y2="${H - B}" x1="0" x2="0" visibility="hidden"/><circle class="st-dot" r="4" visibility="hidden"/>
      <rect x="${L}" y="${T}" width="${W - L - R}" height="${H - T - B}" fill="transparent" class="st-hit"/>
    </svg><div class="st-tip" hidden></div></div>`;
}

const KIND = { raspberry: 'Raspberry Pi', docker: 'Computer con Docker (Windows, macOS o Linux)', linux: 'Computer Linux' };
const SRC_NAME = { 'gps-usb': 'GPS USB', heltec: 'Heltec LoRa + GPS', simulatore: 'Barca simulata (dimostrazione)' };

// La configurazione di bordo come la vede il core adesso: il computer, il suo codice e ogni
// sorgente (scelta nel Setup → Configurazione o in core.toml) con il suo stato.
function board(hw, info) {
  if (!hw && !info) return '';
  const c = hw?.computer;
  const rows = [];
  if (c) rows.push(`<li><span class="su-state good">✓</span> <b>${esc(KIND[c.kind] || 'Computer')}</b>${c.model ? ` · ${esc(c.model)}` : ''} · codice <b style="font-family:ui-monospace,monospace;letter-spacing:.08em">${esc(c.code)}</b></li>`);
  for (const s of info?.sources || []) {
    const age = s.last_age_ms == null ? null : Math.round(s.last_age_ms / 1000);
    const live = s.connected && age != null && age < 10;
    const mark = live ? '<span class="su-state good">✓</span>' : s.connected ? '<span class="su-state warn">●</span>' : '<span class="su-state bad">✕</span>';
    const what = live ? 'riceve dati' : s.connected ? 'collegato, senza dati' : (s.last_error ? esc(s.last_error) : 'non collegato');
    rows.push(`<li>${mark} <b>${esc(SRC_NAME[s.name] || s.name)}</b>${(SRC_NAME[s.name] || s.name) === s.kind ? '' : ` · ${esc(s.kind)}`} · ${what}${s.device_info ? ` · <span class="muted-s">${esc(s.device_info)}</span>` : ''}</li>`);
  }
  return `<div class="su-card mp-card" style="display:flex;flex-direction:column;gap:6px">
      <div class="st-vh"><b>Configurazione di bordo</b> <a class="muted-s" href="#hardware">cambia in Configurazione</a></div>
      <ul style="margin:0;padding-left:4px;list-style:none;display:flex;flex-direction:column;gap:6px">${rows.join('')}</ul>
    </div>`;
}

// Come aprire Navigate da un tablet, telefono o computer: gli indirizzi li dà il core
// (core/src/rete.rs). In Docker, o se la pagina è aperta da un nome su Internet, gli indirizzi
// interni non servono: vale quello già usato da questo browser.
const LOCAL_HOST = /^(localhost|127\.|\[::1\])/;
const LAN_HOST = /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|169\.254\.)|\.(local|lan|home)$|^[^.]+$/;
function access(net, kind) {
  if (!net) return '';
  const here = location.hostname, list = net.addresses || [];
  const url = (ip) => `http://${ip}${net.port === 80 ? '' : `:${net.port}`}`;
  const big = (u) => `<b class="st-url" data-i18n-skip>${esc(u)}</b>`;
  const good = list.filter((a) => !a.boards);
  let body;
  if (!LOCAL_HOST.test(here) && (kind === 'docker' || (!LAN_HOST.test(here) && !list.some((a) => a.ip === here)))) {
    body = `${big(location.origin)}<p class="muted-s">È l'indirizzo che stai usando adesso: aprilo uguale nel browser dell'altro apparecchio.</p>`;
  } else if (kind === 'docker') {
    body = '<p class="muted-s">Navigate gira in Docker e da qui non vede l\'indirizzo del computer. Dall\'altro apparecchio apri l\'indirizzo IP del computer seguito dalla porta scelta con Docker (di solito 8080).</p>';
  } else if (!good.length) {
    body = '<p class="muted-s">Nessuna rete collegata: collega il Raspberry al Wi-Fi o al router e l\'indirizzo compare qui.</p>';
  } else {
    body = good.map((a) => `<div>${big(url(a.ip))} <span class="muted-s">${a.wifi ? 'Wi-Fi' : 'Cavo di rete'}</span></div>`).join('')
      + `<p class="muted-s">${good.length > 1 ? 'Usa quello della rete a cui è collegato l\'altro apparecchio: di solito è il primo.' : 'Scrivilo nel browser dell\'altro apparecchio, collegato alla stessa rete.'}</p>`
      + list.filter((a) => a.boards).map((a) => `<p class="muted-s"><span data-i18n-skip>${esc(a.ip)}</span> <span>è la rete interna delle schede: dal tablet non si usa.</span></p>`).join('');
  }
  return `<div class="su-card mp-card st-access"><div class="st-vh"><b>Apri Navigate da un altro apparecchio</b></div>${body}</div>`;
}

export function initStatus(io) {
  const root = $('#su-status');
  let timer = null, last = null, hw = null, info = null;

  async function refresh() {
    clearTimeout(timer);
    if (root.hidden) return;
    let r = null;
    try { r = await io.api('GET', '/api/v1/system/status'); } catch { r = null; }
    last = r?.ok ? r.json : null;
    let h = null, i = null;
    try { [h, i] = await Promise.all([io.api('GET', '/api/v1/hardware'), io.api('GET', '/api/v1/info')]); } catch { /* niente */ }
    hw = h?.ok ? h.json : null;
    info = i?.ok ? i.json : null;
    render();
    timer = setTimeout(refresh, 5000);
  }

  function render() {
    const s = last;
    if (!s?.now?.ts) { root.querySelector('#st-body').innerHTML = '<p class="muted">Il core non risponde, o ha appena cominciato a misurare (aspetta qualche secondo)…</p>'; return; }
    const n = s.now, v = s.verdict || {};
    const memUsed = n.mem.total ? 100 * (1 - n.mem.avail / n.mem.total) : NaN;
    const th = n.power?.throttled;
    const cores = (n.cpu.cores || []).map((c) => `<span class="st-core ${lvl(c, 60, 85)}" title="core">${num(c)}%</span>`).join('');
    const powerTxt = th ? (th.underVoltage ? '<b class="bad">insufficiente adesso</b>' : th.underVoltageSeen ? '<b class="warn">scesa sotto il minimo da quando è acceso</b>' : '<b class="good">a posto</b>') : 'non si legge';
    const slowTxt = th ? (th.throttled || th.capped ? '<b class="bad">sì, adesso</b>' : th.throttledSeen || th.softTempSeen ? '<b class="warn">sì, prima</b>' : '<b class="good">mai</b>') : 'non si legge';
    const h = n.hailo || {}, svc = h.service;
    const hailoTxt = !h.device && !svc ? 'non trovato (scheda Hailo non vista dal sistema)'
      : !svc ? 'scheda vista, ma il servizio di riconoscimento non risponde'
        : svc.ageS > 20 ? `il servizio di riconoscimento non risponde da ${upFor(svc.ageS)}`
          : svc.error ? `<b class="bad">fermo</b>: ${esc(svc.error)}${/disconnect|ioctl/i.test(svc.error) ? ' · <b>si sblocca riavviando il Raspberry</b>' : ''}`
            : svc.hailo ? `<b class="good">al lavoro</b> con ${esc(svc.model || '?')}${svc.cameras?.length ? ` su ${svc.cameras.length} telecamer${svc.cameras.length > 1 ? 'e' : 'a'}` : ', nessuna telecamera col riconoscimento acceso'}`
              : 'servizio acceso senza Hailo';
    root.querySelector('#st-body').innerHTML = `${access(hw?.net, hw?.computer?.kind)}${board(hw, info)}
      <div class="su-card mp-card st-verdict ${v.level || ''}">
        <div class="st-vh"><span class="st-vm">${MARK[v.level] || ''}</span><b>${v.level === 'bad' ? 'Il Raspberry è al limite' : v.level === 'warn' ? 'Il Raspberry lavora molto' : 'Il Raspberry ha margine'}</b></div>
        <ul>${(v.why || []).map((w) => `<li>${esc(w)}</li>`).join('')}</ul>
        <p class="muted-s">${esc(n.model || 'Computer')} · Navigate Core Major ${esc(n.version)} · acceso da ${upFor(n.uptimeS)} · sistema ${esc(n.kernel || '')}</p>
      </div>
      <div class="st-grid2">
        <div class="su-card st-card">
          ${meter('Processore', `${num(n.cpu.pct)} %`, n.cpu.pct, lvl(v.cpu5 ?? n.cpu.pct, 60, 85), `media 5 min ${num(v.cpu5)} % · ${n.cpu.n} core · ${num(n.cpu.mhz)} / ${num(n.cpu.mhzMax)} MHz<div class="st-cores">${cores}</div>`)}
          ${meter('Temperatura', `${num(n.temp, 1)} °C`, (n.temp / 85) * 100, lvl(n.temp, 75, 80), `${Number.isFinite(n.fanRpm) ? `ventola ${num(n.fanRpm)} giri/min · ` : ''}oltre 80 °C il Raspberry si rallenta da solo`)}
          ${meter('Memoria', `${gb(n.mem.total - n.mem.avail)} di ${gb(n.mem.total)}`, memUsed, lvl(memUsed, 75, 90), n.mem.swapTotal ? `memoria di riserva (swap) usata: ${gb(n.mem.swapUsed)}` : '')}
          ${(n.disks || []).map((d) => meter(esc(d.label), `${gb(d.free)} liberi di ${gb(d.total)}`, 100 * (1 - d.free / d.total), lvl(100 * (1 - d.free / d.total), 85, 95), `<code>${esc(d.path)}</code>`)).join('')}
        </div>
        <div class="su-card st-card">
          <div class="sy-row"><span>Alimentazione</span><span>${powerTxt}${Number.isFinite(n.power?.inputV) ? ` · ${num(n.power.inputV, 2)} V` : ''}</span></div>
          <div class="sy-row"><span>Rallentato (caldo o corrente)</span><span>${slowTxt}</span></div>
          <div class="sy-row"><span>Hailo</span><span>${hailoTxt}</span></div>
          ${svc ? `<div class="sy-row"><span>Hailo: temperatura e immagini</span><span>${Number.isFinite(svc.temp) ? `${num(svc.temp, 1)} °C` : '—'} · ${num(svc.fps, 1)} immagini/s</span></div>` : ''}
          <div class="sy-row"><span>Driver Hailo</span><span>${esc(h.driver || '—')}</span></div>
          <div class="st-procs"><div class="st-ct">Chi consuma <span class="muted-s">% di tutto il processore</span></div>
            ${(n.procs || []).slice(0, 7).map((p) => `<div class="st-proc"><span>${esc(p.name)}${p.count > 1 && p.name !== 'Altro' ? ` <span class="muted-s">(${p.count})</span>` : ''}</span><div class="st-bar"><i style="width:${Math.min(100, p.cpu)}%"></i></div><b>${num(p.cpu, 1)} %</b><span class="muted-s">${gb(p.mem)}</span></div>`).join('')}
          </div>
        </div>
      </div>
      <div class="su-card st-card">
        <div class="pw-step"><span class="pw-n">24h</span><span>Ultime 24 ore</span></div>
        <div class="st-grid2">
          ${chart('cpu', s.history || [], 'cpu', { unit: '%', max: 100, warn: 85, title: 'Processore (media di ogni minuto)' })}
          ${chart('temp', s.history || [], 'temp', { unit: '°C', max: 90, warn: 80, title: 'Temperatura (massima di ogni minuto)' })}
        </div>
      </div>
      <div class="su-card st-card">
        <div class="pw-step"><span class="pw-n">!</span><span>Eventi</span></div>
        <div class="st-events">${(s.events || []).slice().reverse().slice(0, 30).map((e) => `<div class="st-ev ${e.level}"><span>${MARK[e.level] || '•'}</span><span class="muted-s">${dayHm(e.t)}</span><span>${esc(e.text)}</span></div>`).join('') || '<p class="muted-s">Nessun evento.</p>'}</div>
      </div>`;
  }

  // Tooltip dei grafici: il punto più vicino al dito.
  root.addEventListener('pointermove', (e) => {
    const svg = e.target.closest('svg[data-key]');
    if (!svg) return;
    const box = svg.getBoundingClientRect(), W = +svg.dataset.w, L = +svg.dataset.l, R = +svg.dataset.r;
    const t0 = +svg.dataset.t0, t1 = +svg.dataset.t1, key = svg.dataset.key;
    const t = t0 + (((e.clientX - box.left) / box.width) * W - L) / (W - L - R) * (t1 - t0);
    const pts = (last?.history || []).filter((p) => Number.isFinite(p[key]));
    if (!pts.length) return;
    const p = pts.reduce((a, q) => (Math.abs(q.t - t) < Math.abs(a.t - t) ? q : a), pts[0]);
    const xs = L + ((p.t - t0) / (t1 - t0)) * (W - L - R);
    const cross = svg.querySelector('.st-cross'), dot = svg.querySelector('.st-dot');
    const H = svg.viewBox.baseVal.height, top = Math.max(key === 'cpu' ? 100 : 90, ...pts.map((q) => q[key]));
    cross.setAttribute('x1', xs); cross.setAttribute('x2', xs); cross.setAttribute('visibility', 'visible');
    dot.setAttribute('cx', xs); dot.setAttribute('cy', 10 + (1 - p[key] / top) * (H - 32)); dot.setAttribute('visibility', 'visible');
    const tip = svg.parentElement.querySelector('.st-tip');
    tip.hidden = false;
    tip.style.left = `${(xs / W) * 100}%`;
    tip.innerHTML = `<b>${hm(p.t)}</b> · ${num(p[key], key === 'temp' ? 1 : 0)} ${esc(svg.dataset.unit)}${key === 'cpu' && Number.isFinite(p.cpuMax) ? ` (picco ${num(p.cpuMax)} %)` : ''}`;
  });
  root.addEventListener('pointerleave', () => {
    root.querySelectorAll('.st-cross, .st-dot').forEach((el) => el.setAttribute('visibility', 'hidden'));
    root.querySelectorAll('.st-tip').forEach((el) => { el.hidden = true; });
  }, true);

  return { refresh };
}

// Anteprima (setup.html?preview): valori inventati, 24 ore di storia.
export function mockStatus() {
  const now = Date.now(), hist = [];
  for (let i = 24 * 60; i > 0; i -= 1) {
    const t = Math.floor(now / 60000 - i) * 60000, k = i / 60;
    const cpu = 22 + 12 * Math.sin(k / 3) + (k < 3 ? 18 : 0) + 4 * Math.sin(i / 7);
    hist.push({ t, cpu: +cpu.toFixed(1), cpuMax: +(cpu + 15).toFixed(1), temp: +(52 + cpu * 0.35).toFixed(1), mem: 38, hailoTemp: 48 });
  }
  return {
    now: {
      ts: now, model: 'Raspberry Pi 5 Model B Rev 1.0', kernel: '6.18.65-v8-16k+', version: '0.1.0', uptimeS: 3 * 3600 + 1240,
      cpu: { pct: 41.2, cores: [55.1, 38.4, 36.0, 35.3], load: [1.6, 1.4, 1.2], mhz: 2400, mhzMax: 2400, n: 4 },
      temp: 63.4, fanRpm: 2850,
      power: { throttled: { underVoltage: false, capped: false, throttled: false, underVoltageSeen: true }, inputV: 5.08 },
      mem: { total: 8.45e9, avail: 5.1e9, swapTotal: 2.1e9, swapUsed: 0.05e9 },
      disks: [{ label: 'Sistema', path: '/', total: 120e9, free: 71e9 }],
      procs: [{ name: 'Riconoscimento (Hailo)', cpu: 18.5, mem: 610e6, count: 1 }, { name: 'Schermo (Chromium)', cpu: 12.1, mem: 980e6, count: 9 },
        { name: 'Video telecamere (ffmpeg)', cpu: 5.2, mem: 120e6, count: 2 }, { name: 'Navigate Core Major', cpu: 2.4, mem: 48e6, count: 1 }, { name: 'Altro', cpu: 1.1, mem: 400e6, count: 180 }],
      hailo: { device: true, driver: '4.23.0', service: { ageS: 2, hailo: true, model: 'navplotter-marine-20261021-1617.hef', error: null, cameras: ['prua'], temp: 51.3, fps: 9.8 } },
    },
    verdict: { level: 'warn', cpu5: 41, why: ['Da quando è acceso l\'alimentazione è scesa sotto il minimo almeno una volta'] },
    history: hist,
    events: [
      { t: now - 3 * 3600e3, level: 'info', text: 'Navigate Core Major avviato' },
      { t: now - 3 * 3600e3 + 5000, level: 'warn', text: 'Prima di adesso: alimentazione insufficiente almeno una volta' },
      { t: now - 26 * 3600e3, level: 'warn', text: 'Hailo: HAILO_DRIVER_OPERATION_FAILED, Device disconnected' },
    ],
  };
}
