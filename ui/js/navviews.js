import { t as tr, lang, keep } from './i18n.js';
import { targetCard } from './map.js';
// Pannello sinistro della Navigazione: indicatore di sbandamento e tre schermate da scorrere
// (bussola con la barca, "strada" in prospettiva con le barche davanti, radar orientato come la carta).
// Le barche sono quelle sentite via LoRa e le navi AIS (`ais.targets`). Grafica originale del progetto.

const tname = (t) => t.name || (t.src === 'ais' ? `MMSI ${t.mmsi}` : '?');
const NM = 1852;
const ONLY_LORA = 'Barche LoRa e navi AIS · non è un radar: vuoto non vuol dire mare libero';
const noteHtml = (label, info) => `<div>${label ? `<b>${esc(label)}</b>${info ? ' · ' : ''}` : ''}${esc(info)}</div><div class="lp-warn">${ONLY_LORA}</div>`;
/** Barca ferma (o quasi): la rotta non dice dove guarda. */
const STILL_MS = 0.3;
const still = (t) => !(Number.isFinite(t.sog) && t.sog > STILL_MS);
const D2R = Math.PI / 180;
const esc = (t) => String(t ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const css = (name, fb) => getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fb;

/** Posizione di una barca rispetto alla nostra: avanti (m, lungo la prua) e di lato (m, + = dritta). */
function relative(own, hdgRad, t) {
  const dy = (t.lat - own.lat) * 111320;
  const dx = (t.lon - own.lon) * 111320 * Math.cos(own.lat * D2R);
  const c = Math.cos(hdgRad), s = Math.sin(hdgRad);
  return { fwd: dy * c + dx * s, side: dx * c - dy * s, dist: Math.hypot(dx, dy) };
}

/** Colore e stato di una barca: allarme (rosso), in avvicinamento stretto (arancio), altre. */
function threat(tg) {
  const old = tg.ageS > 90 ? tr(`dato di ${Math.max(1, Math.round(tg.ageS / 60))} min fa`) : '';
  const tag = (a) => [a, old].filter(Boolean).join(' · ');
  const thm = document.documentElement.dataset.theme;
  if (tg.alarm) return { col: thm === 'day' ? '#b01217' : '#ff4d4d', tag: tag(tr('ALLARME')), alarm: true, kind: 'alarm' };
  if (old) return { col: thm === 'day' ? 'rgba(80,92,104,.85)' : thm === 'red' ? 'rgba(190,95,80,.75)' : 'rgba(160,170,180,.6)', tag: old, kind: 'old' };
  if (tg.cpaValid && tg.tcpa > 0 && tg.tcpa < 1800 && tg.cpa < 0.5) return { col: thm === 'day' ? '#9a4c00' : thm === 'red' ? '#ff8a3a' : '#ff9f1a', tag: tr('si avvicina'), kind: 'near' };
  return { col: css('--text-2', '#9aa4b2'), tag: '' };
}

/** Disegno alla prossima occasione utile, solo se la schermata è quella mostrata. */
function painter(el, fn) {
  let visible = false, queued = false;
  // offsetParent è null quando la sezione Navigazione è nascosta (un'altra app aperta)
  const run = () => { queued = false; if (visible && !document.hidden && el.offsetParent) fn(); };
  return {
    request() { if (visible && !queued) { queued = true; requestAnimationFrame(run); } },
    set visible(v) { visible = v; if (v) this.request(); },
    get visible() { return visible; },
  };
}

function fmtNm(m) {
  const nm = m / NM;
  return nm < 0.1 ? `${Math.round(m)} m` : `${nm.toFixed(nm < 10 ? 2 : 1)} NM`;
}

/** Due righe di testo su un fondo scuro, così si leggono anche sopra le vele. */
// Barca a vela "fantasma" in 2D (come quelle della Home): (x, y) = linea di galleggiamento al
// centro, s = altezza dell'albero sullo schermo, rel = direzione rispetto alla nostra prua.
function ghost2d(c, x, y, s, rel, col, alpha) {
  const side = Math.sin(rel), dir = side >= 0 ? 1 : -1;
  const L = s * (0.28 + 0.5 * Math.abs(side)), H = s * 0.13;
  const X = (v) => x + dir * v;
  c.save();
  c.globalAlpha = alpha; c.fillStyle = col; c.strokeStyle = col; c.lineJoin = 'round'; c.lineCap = 'round';
  // scafo con prua e poppa arrotondate
  c.beginPath();
  c.moveTo(X(-0.5 * L), y - 0.3 * H);
  c.quadraticCurveTo(X(0), y - 0.42 * H, X(0.5 * L), y - 0.55 * H);
  c.quadraticCurveTo(X(0.46 * L), y + 0.45 * H, X(0.18 * L), y + 0.55 * H);
  c.lineTo(X(-0.38 * L), y + 0.5 * H);
  c.quadraticCurveTo(X(-0.52 * L), y + 0.42 * H, X(-0.5 * L), y - 0.3 * H);
  c.fill();
  // albero
  const mx = X(0.06 * L), top = y - s;
  c.lineWidth = Math.max(1, s * 0.025);
  c.beginPath(); c.moveTo(mx, y - 0.4 * H); c.lineTo(mx, top); c.stroke();
  // randa con la balumina curva e fiocco
  const sw = Math.max(L * 0.42, s * 0.1);
  c.globalAlpha = alpha * 0.75;
  c.beginPath();
  c.moveTo(mx, top + s * 0.04); c.lineTo(mx, y - 0.6 * H - s * 0.04);
  c.quadraticCurveTo(mx - dir * sw * 0.5, y - 0.75 * H - s * 0.06, mx - dir * sw, y - 0.7 * H - s * 0.07);
  c.quadraticCurveTo(mx - dir * sw * 0.55, y - s * 0.5, mx, top + s * 0.04);
  c.fill();
  c.beginPath();
  c.moveTo(mx + dir * s * 0.015, top + s * 0.14);
  c.lineTo(X(0.47 * L), y - 0.6 * H);
  c.quadraticCurveTo(mx + dir * sw * 0.35, y - 0.65 * H - s * 0.02, mx + dir * s * 0.03, y - 0.65 * H - s * 0.05);
  c.quadraticCurveTo(mx + dir * sw * 0.3, y - s * 0.45, mx + dir * s * 0.015, top + s * 0.14);
  c.fill();
  c.restore();
}

function labelBox(c, x, y, l1, l2, kind, align = 'center', size1 = 12) {
  c.font = `${size1}px system-ui`; const w1 = c.measureText(l1).width;
  c.font = '11px system-ui'; const w2 = c.measureText(l2).width;
  const tw = Math.max(w1, w2) + 10, x0 = align === 'center' ? x - tw / 2 : align === 'right' ? x - tw + 5 : x - 5;
  c.fillStyle = 'rgba(8,14,22,.84)';
  c.beginPath(); c.roundRect ? c.roundRect(x0, y - size1 - 2, tw, size1 + 19, 5) : c.rect(x0, y - size1 - 2, tw, size1 + 19); c.fill();
  // fondo sempre scuro: testo chiaro in ogni tema (rossastro di notte rossa)
  const red = document.documentElement.dataset.theme === 'red';
  c.textAlign = align; c.fillStyle = red ? '#ff9a8a' : '#f2f6fa'; c.font = `${size1}px system-ui`; c.fillText(l1, x, y);
  // il fondo dell'etichetta è scuro in ogni tema: i colori qui non seguono quelli del radar
  c.fillStyle = kind === 'alarm' ? '#ff6b6b' : red ? '#e8705f' : kind === 'old' ? '#b4bec8' : kind === 'near' ? '#ff9f1a' : '#c9d2dc'; c.font = '11px system-ui'; c.fillText(l2, x, y + 13);
}

function fitCanvas(cv) {
  const r = cv.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(1, Math.round(r.width * dpr)), h = Math.max(1, Math.round(r.height * dpr));
  if (cv.width !== w || cv.height !== h) { cv.width = w; cv.height = h; }
  const c = cv.getContext('2d');
  c.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { c, w: r.width, h: r.height };
}

// ---------- Sbandamento ----------
export function createHeel(el) {
  const PY = 70, R = 62; // perno (chiglia) e raggio della scala
  const pt = (r, a) => { const t = a * D2R; return [+(Math.sin(t) * r).toFixed(1), +(PY - Math.cos(t) * r).toFixed(1)]; };
  const arc = (r, a0, a1) => { const [x0, y0] = pt(r, a0), [x1, y1] = pt(r, a1); return `M${x0},${y0} A${r},${r} 0 0 1 ${x1},${y1}`; };
  el.innerHTML = `<svg viewBox="-100 -6 200 112" class="heel-svg" aria-label="Sbandamento">
    <path class="heel-arc" d="${arc(R, -45, 45)}"/>
    ${[-40, -30, -20, -10, 0, 10, 20, 30, 40].map((a) => {
      const [x1, y1] = pt(R, a), [x2, y2] = pt(R - (a % 20 === 0 ? 9 : 5), a);
      const [xn, yn] = pt(R + 9, a);
      return `<line class="heel-tick${a === 0 ? ' zero' : ''}" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}"/>`
        + (a && a % 20 === 0 ? `<text class="heel-num" x="${xn}" y="${yn + 3}">${Math.abs(a)}</text>` : '');
    }).join('')}
    <text class="heel-side" x="-62" y="72">${lang === 'en' ? 'PORT' : 'S'}</text><text class="heel-side" x="62" y="72">${lang === 'en' ? 'STBD' : 'D'}</text>
    <g class="heel-boat" id="heel-boat">
      <line class="heel-mast" x1="0" y1="58" x2="0" y2="16"/>
      <path class="heel-needle" d="M0,9 l-5,9 h10 z"/>
      <path class="heel-hull" d="M-24,56 Q-22,68 0,72 Q22,68 24,56 Z"/>
    </g>
    <text class="heel-val" id="heel-val" x="0" y="88">—</text>
    <text class="heel-note" id="heel-note" x="0" y="104"></text>
  </svg>`;
  const boatG = el.querySelector('#heel-boat'), val = el.querySelector('#heel-val'), noteEl = el.querySelector('#heel-note');
  let shown = 0, target = 0, running = false;
  function frame() {
    shown += (target - shown) * 0.15;
    if (Math.abs(target - shown) < 0.05) shown = target;
    const a = Math.max(-45, Math.min(45, shown));
    // + = sbandata a dritta: vista da poppa la barca ruota in senso orario
    boatG.setAttribute('transform', `rotate(${a.toFixed(2)} 0 ${PY})`);
    running = shown !== target && !document.hidden;
    if (running) requestAnimationFrame(frame);
  }
  const kick = () => { if (!running) { running = true; requestAnimationFrame(frame); } };
  return {
    /** note: riga sotto il valore; verified: solo con il montaggio verificato si colora l'avviso. */
    update(rollRad, note = '', verified = true) {
      noteEl.textContent = note;
      if (!Number.isFinite(rollRad)) { target = 0; kick(); val.textContent = 'sbandamento —'; el.classList.add('off'); el.classList.remove('warn'); return; }
      el.classList.remove('off');
      const d = rollRad / D2R;
      if (target !== d) { target = d; kick(); }
      val.textContent = Math.abs(d) < 0.5 ? 'in piano 0°' : `${Math.round(Math.abs(d))}° ${d > 0 ? 'a dritta' : 'a sinistra'}`;
      el.classList.toggle('warn', verified && Math.abs(d) >= 25);
    },
  };
}

// ---------- Strada (prospettiva in avanti) ----------
export function createHighway(el) {
  el.innerHTML = `<div class="hw-stack"><canvas class="lp-canvas hw-base"></canvas><canvas class="hw-boat" hidden></canvas><canvas class="lp-canvas hw-top"></canvas></div>
    <div class="lp-note" id="hw-note"></div>`;
  const cv = el.querySelector('.hw-base'), cvTop = el.querySelector('.hw-top'), glc = el.querySelector('.hw-boat'), note = el.querySelector('#hw-note');
  // La nostra barca in 3D (stesso modello della Home), caricata la prima volta che si apre la Strada.
  // Se il WebGL non c'è resta il disegno semplice.
  let stern = null, sternLoading = false, boatInfo = null;
  function loadStern() {
    if (stern || sternLoading) return;
    sternLoading = true;
    import('./sternview.js').then((m) => {
      stern = m.createSternView(glc); glc.hidden = false;
      const th = () => { stern.setTheme(document.documentElement.dataset.theme || 'night'); p.request(); };
      th(); new MutationObserver(th).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
      glc.addEventListener('webglcontextlost', () => p.request());
      glc.addEventListener('webglcontextrestored', () => p.request());
      p.request();
    })
      .catch(() => { stern = false; });
  }
  const AHEAD = 2 * NM;  // quanto si vede davanti
  const CAM = 0.35 * NM; // la "macchina fotografica" sta dietro la barca
  // Scala di lato: le linee tratteggiate stanno a 100 m per parte (corsia di 200 m, scelta di
  // Gianni), abbastanza larghe che una barca a 50 m di lato resti fuori dalla nostra sagoma.
  const EDGE = 100;       // linee tratteggiate: metri per lato
  const HALF = EDGE / 0.8; // metà larghezza della strada vicino a noi
  const LANE = EDGE;      // metà della nostra corsia
  let data = null;
  // Senso di movimento, come nella Bussola: tratteggi e increspature dell'acqua scorrono verso di
  // noi tanto più in fretta quanto più va la barca (velocità esagerata, solo per l'effetto).
  const FLOW = 15;                // m/s sullo schermo per ogni nodo
  const DASH = 0.1 * NM;          // passo dei tratteggi laterali
  const NEAR = -CAM * 0.5;        // punto più vicino disegnato
  const ripples = Array.from({ length: 42 }, () => ({ f: NEAR + Math.random() * (AHEAD - NEAR), s: (Math.random() * 2 - 1) * HALF * 4, k: 0.6 + Math.random() * 0.8 }));
  let travel = 0, lastT = 0, moveTimer = 0;

  function draw() {
    const now = performance.now();
    const dt = lastT ? Math.min(0.25, (now - lastT) / 1000) : 0;
    lastT = now;
    const sogKn = Number.isFinite(boatInfo?.sog) ? boatInfo.sog / 0.514444 : 0;
    const moving = sogKn > 0.3;
    const step = moving ? sogKn * FLOW * dt : 0;
    travel = (travel + step) % DASH;
    for (const r of ripples) {
      r.f -= step;
      if (r.f < NEAR) { r.f += AHEAD - NEAR; r.s = (Math.random() * 2 - 1) * HALF * 4; }
    }
    let { c, w, h } = fitCanvas(cv);
    c.clearRect(0, 0, w, h);
    const top = fitCanvas(cvTop);
    top.c.clearRect(0, 0, top.w, top.h);
    if (w < 40 || h < 40) return;
    const hz = h * 0.1, by = h * 0.86, cx = w / 2;
    const scale = (f) => CAM / (Math.max(f, -CAM * 0.9) + CAM);
    const P = (f, s) => { const k = scale(f); return [cx + (s / HALF) * (w * 0.46) * k, hz + (by - hz) * k]; };

    // cielo/mare
    const g = c.createLinearGradient(0, hz, 0, h);
    g.addColorStop(0, css('--water-2', '#0b2236')); g.addColorStop(1, css('--water-1', '#12406a'));
    c.fillStyle = g; c.fillRect(0, hz, w, h - hz);
    // colore di linee e numeri sulla strada secondo il tema
    const th0 = document.documentElement.dataset.theme;
    const ink = th0 === 'day' ? '10,40,70' : th0 === 'red' ? '255,80,60' : '255,255,255';
    const inkK = th0 === 'day' ? 1.5 : 1;
    c.strokeStyle = `rgba(${ink},${0.18 * inkK})`; c.lineWidth = 1;
    c.beginPath(); c.moveTo(0, hz); c.lineTo(w, hz); c.stroke();

    // increspature dell'acqua: piccoli archi che vengono incontro alla barca
    const rc = th0 === 'red' ? '255,90,70' : th0 === 'day' ? '30,95,150' : '190,225,255';
    c.lineCap = 'round';
    for (const r of ripples) {
      const k = scale(r.f), [x, y] = P(r.f, r.s);
      if (y < hz + 2 || y > h || x < -20 || x > w + 20) continue;
      const half = Math.max(1.5, 26 * k * r.k);
      c.strokeStyle = `rgba(${rc},${Math.min(0.32, 0.05 + 0.3 * k) * (moving ? 1 : 0.6)})`;
      c.lineWidth = Math.max(0.8, 2.2 * k);
      c.beginPath(); c.moveTo(x - half, y); c.quadraticCurveTo(x, y - half * 0.18, x + half, y); c.stroke();
    }
    c.lineCap = 'butt';

    // corsia della nostra rotta
    c.fillStyle = 'rgba(80,170,255,.10)';
    c.beginPath();
    [[-CAM * 0.5, -LANE], [AHEAD, -LANE], [AHEAD, LANE], [-CAM * 0.5, LANE]].forEach(([f, s], i) => { const [x, y] = P(f, s); i ? c.lineTo(x, y) : c.moveTo(x, y); });
    c.fill();
    // solo le due linee tratteggiate (in prospettiva, scorrono con la velocità);
    // le distanze stanno lungo quella di destra
    c.strokeStyle = `rgba(${ink},${Math.min(1, 0.3 * inkK)})`;
    for (const sd of [-EDGE, EDGE]) {
      for (let f = NEAR - travel; f < AHEAD; f += DASH) {
        const f0 = Math.max(NEAR, f), f1 = Math.min(AHEAD, f + DASH * 0.45);
        if (f1 <= f0) continue;
        const [x0, y0] = P(f0, sd), [x1, y1] = P(f1, sd);
        c.lineWidth = Math.max(1, 3 * scale(f0));
        c.beginPath(); c.moveTo(x0, y0); c.lineTo(x1, y1); c.stroke();
      }
    }
    c.lineWidth = 1;
    c.font = '11px system-ui'; c.textAlign = 'left';
    for (const d of [0.25, 0.5, 1, 2]) {
      const [xa, ya] = P(d * NM, -EDGE), [xb] = P(d * NM, EDGE);
      c.strokeStyle = `rgba(${ink},${0.1 * inkK})`; c.beginPath(); c.moveTo(xa, ya); c.lineTo(xb, ya); c.stroke();
      c.strokeStyle = `rgba(${ink},${0.5 * inkK})`; c.lineWidth = 2; c.beginPath(); c.moveTo(xb - 5, ya); c.lineTo(xb + 5, ya); c.stroke(); c.lineWidth = 1;
      c.fillStyle = `rgba(${ink},${th0 === 'day' ? 0.85 : 0.7})`; c.fillText(`${d} NM`, xb + 8, ya + 4);
    }

    // scia: più lunga e chiara con la velocità
    if (moving) {
      const a = Math.min(0.35, 0.08 + sogKn * 0.03), spread = Math.min(0.09, 0.03 + sogKn * 0.008);
      const wg = c.createLinearGradient(0, by - 6, 0, h);
      const wc = document.documentElement.dataset.theme === 'red' ? '255,70,50' : '225,242,255';
      wg.addColorStop(0, `rgba(${wc},${a})`); wg.addColorStop(1, `rgba(${wc},0)`);
      c.fillStyle = wg;
      c.beginPath(); c.moveTo(cx - w * 0.035, by - 6);
      c.quadraticCurveTo(cx - w * spread, by + (h - by) * 0.6, cx - w * (spread + 0.03), h);
      c.lineTo(cx + w * (spread + 0.03), h);
      c.quadraticCurveTo(cx + w * spread, by + (h - by) * 0.6, cx + w * 0.035, by - 6);
      c.closePath(); c.fill();
    }
    // barca 3D: posizione e dimensione sullo schermo, poi disegno solo se è cambiato qualcosa
    const use3d = !!stern && stern.ok;
    glc.style.visibility = use3d ? '' : 'hidden';
    if (use3d) {
      const bh = Math.min(h * 0.95, w * 0.95), bw = bh * 0.9;
      Object.assign(glc.style, { width: `${bw}px`, height: `${bh}px`, left: `${cx - bw / 2}px`, top: `${by + bh * 0.08 - bh}px` });
      stern.set({ rollRad: boatInfo?.roll, awaRad: boatInfo?.awa, sailsUp: boatInfo?.sailsUp });
      stern.render();
    }
    // in movimento si ridisegna circa 25 volte al secondo finché la Strada è visibile
    clearTimeout(moveTimer);
    if (moving) moveTimer = setTimeout(() => p.request(), 40); else lastT = 0;
    // barche e scritte sul livello sopra la nostra barca, così non le nascondono le vele
    c = top.c;
    if (!data) { note.innerHTML = noteHtml('', 'nessuna posizione o direzione della barca'); if (!use3d) drawOwn2d(); return; }
    const { own, hdg, targets } = data;
    // Ogni barca si conta: davanti e visibile, oltre 2 NM, dietro, oppure fuori dai lati (freccia sul bordo).
    let behind = 0, far = 0, side = 0;
    const alarmsOut = [];
    const list = [], edges = [];
    for (const t of targets) {
      if (!Number.isFinite(t.lat)) continue;
      const r = relative(own, hdg, t);
      const th = threat(t);
      if (r.fwd > AHEAD) { far++; if (th.alarm) alarmsOut.push(`${tname(t)} ${tr('oltre 2 NM')}`); continue; }
      const [x, y] = P(r.fwd, r.side);
      const sz = Math.max(10, 80 * scale(r.fwd));
      if (r.fwd < 0 && y + sz * 0.3 > h) { behind++; if (th.alarm) alarmsOut.push(`${tname(t)} ${tr('dietro')}`); continue; }
      if (x - sz * 0.6 < 0 || x + sz * 0.6 > w || y + sz * 0.3 > h) {
        side++; edges.push({ t, r, th, left: x < cx, y: Math.min(h - 24, Math.max(hz + 14, y)) });
        if (th.alarm) alarmsOut.push(`${tname(t)} ${tr(x < cx ? 'a sinistra' : 'a dritta')}`);
        continue;
      }
      list.push({ t, r, th, x, y, s: sz });
    }
    // dal più lontano al più vicino
    list.sort((a, b) => b.r.fwd - a.r.fwd);
    for (const { t, th, r, x, y, s } of list) {
      // ombra sull'acqua
      c.fillStyle = 'rgba(0,0,0,.35)';
      c.beginPath(); c.ellipse(x, y + s * 0.05, s * 0.6, s * 0.2, 0, 0, Math.PI * 2); c.fill();
      // barca "fantasma" come nella Home: scafo e vele morbidi, semitrasparenti; di fianco è
      // lunga, di prua o di poppa stretta, con la prua dal lato dove va rispetto a noi
      const rel = (t.cog ?? 0) - hdg;
      ghost2d(c, x, y, s, still(t) ? Math.PI / 2 : rel, th.col, t.sim ? 0.35 : 0.55);
      const ly = Math.max(hz + 14, y - s * 1.05 - 8);
      labelBox(c, x, ly, `${tname(t)}${t.sim ? ' (sim)' : ''}`, `${fmtNm(r.dist)}${th.tag ? ' · ' + th.tag : ''}`, th.kind, 'center', Math.round(Math.max(11, Math.min(15, s * 0.3))));
    }
    // barche fuori dai lati: freccia sul bordo con nome e distanza, senza sovrapporle
    // (prima quelle in allarme, poi le più vicine; le altre scendono di una riga)
    edges.sort((a, b) => (b.th.alarm ? 1 : 0) - (a.th.alarm ? 1 : 0) || a.r.dist - b.r.dist);
    const taken = { true: [], false: [] };
    for (const e of edges) {
      const used = taken[e.left];
      let y = e.y;
      for (let i = 0; i < 40 && used.some((u) => Math.abs(u - y) < 30); i++) y = e.y + (i % 2 ? -1 : 1) * 30 * Math.ceil((i + 1) / 2);
      e.y = Math.min(h - 18, Math.max(hz + 14, y));
      used.push(e.y);
    }
    for (const { t, r, th, left, y } of [...edges].reverse()) {
      const ex = left ? 6 : w - 6, dir = left ? 1 : -1;
      c.fillStyle = th.col;
      c.beginPath(); c.moveTo(ex, y); c.lineTo(ex + dir * 14, y - 9); c.lineTo(ex + dir * 14, y + 9); c.closePath(); c.fill();
      labelBox(c, ex + dir * 18, y - 1, `${tname(t)}${t.sim ? ' (sim)' : ''}`, `${fmtNm(r.dist)}${th.tag ? ' · ' + th.tag : ''}`, th.kind, left ? 'left' : 'right');
    }
    if (!use3d) drawOwn2d();
    drawWp();
    const info = [list.length || edges.length ? '' : 'nessuna barca davanti entro 2 NM', side ? `${side} ai lati` : '', behind ? `${behind} dietro` : '', far ? `${far} oltre 2 NM` : ''].filter(Boolean).join(' · ');
    note.innerHTML = (alarmsOut.length ? `<div class="lp-alarm">${tr('ALLARME fuori vista:')} ${keep(alarmsOut.join(', '))}</div>` : '') + noteHtml(data.label, info);
    return;

    // Triangolino arancione lungo il bordo in alto: direzione del waypoint rispetto a ciò che
    // sta in alto nella strada (lo stesso riferimento scritto sotto). Oltre ±90° si ferma
    // nell'angolo con la scritta "WP 135° a dritta".
    function drawWp() {
      const wp = data.wp;
      if (!wp || !Number.isFinite(wp.btw) || !Number.isFinite(data.hdg)) return;
      let rel = ((wp.btw - data.hdg) * 180 / Math.PI) % 360;
      if (rel > 180) rel -= 360; if (rel < -180) rel += 360;
      const behind = Math.abs(rel) > 90;
      const m = 22, half = w / 2 - m;
      const x = cx + Math.max(-1, Math.min(1, rel / 90)) * half;
      const tc = top.c, col = '#ff9f1a';
      // in alto il nome (o "WP 135° a dritta" se è dietro), sotto il triangolino
      const deg = Math.round(Math.abs(rel));
      const side = deg === 0 || deg === 180 ? '' : ' ' + tr(rel > 0 ? 'a dritta' : 'a sinistra');
      const txt = behind ? `WP ${deg}°${side}` : (wp.name ? String(wp.name) : 'WP');
      // tutto nella fascia sopra l'orizzonte: se è bassa (schermi piccoli) nome e triangolino
      // stanno sulla stessa riga invece che uno sopra l'altro
      const roomy = hz >= 34;
      tc.font = `bold ${roomy ? 11 : 10}px system-ui`;
      const tw = tc.measureText(txt).width;
      const bh = roomy ? 15 : Math.max(11, Math.min(14, hz - 5));
      const ly = roomy ? 2 : Math.max(1, (hz - bh) / 2 - 1);
      const y = roomy ? ly + bh + 1 : 2;
      const dep = Math.max(6, Math.min(14, hz - 3 - y)), hw = roomy ? 9 : 7;
      const lx = roomy ? Math.max(4, Math.min(w - tw - 10, x - tw / 2 - 3)) : (x > cx ? x - hw - 8 - tw - 6 : x + hw + 8);
      tc.fillStyle = 'rgba(8,14,22,.72)'; tc.fillRect(lx, ly, tw + 6, bh);
      tc.fillStyle = col; tc.textAlign = 'left'; tc.textBaseline = 'middle'; tc.fillText(txt, lx + 3, ly + bh / 2 + 0.5); tc.textBaseline = 'alphabetic';
      tc.fillStyle = col; tc.strokeStyle = 'rgba(0,0,0,.55)'; tc.lineWidth = 1.5;
      tc.beginPath();
      if (behind) { const d = rel > 0 ? 1 : -1; tc.moveTo(x + d * 10, y + dep / 2); tc.lineTo(x - d * 4, y); tc.lineTo(x - d * 4, y + dep); }
      else { tc.moveTo(x - hw, y); tc.lineTo(x + hw, y); tc.lineTo(x, y + dep); }
      tc.closePath(); tc.stroke(); tc.fill();
    }

    // la nostra barca, vista da poppa (disegno semplice, se manca il 3D)
    function drawOwn2d() {
    const ox = cx, oy = by + 2, s = Math.min(70, w * 0.14);
    c.fillStyle = 'rgba(0,0,0,.35)'; c.beginPath(); c.ellipse(ox, oy + 8, s * 0.6, s * 0.14, 0, 0, Math.PI * 2); c.fill();
    c.fillStyle = css('--accent', '#3ea6ff');
    c.beginPath();
    c.moveTo(ox - s * 0.45, oy - s * 0.1); c.quadraticCurveTo(ox, oy + s * 0.15, ox + s * 0.45, oy - s * 0.1);
    c.lineTo(ox + s * 0.3, oy + s * 0.06); c.quadraticCurveTo(ox, oy + s * 0.16, ox - s * 0.3, oy + s * 0.06); c.closePath(); c.fill();
    c.strokeStyle = css('--accent', '#3ea6ff'); c.lineWidth = 3;
    c.beginPath(); c.moveTo(ox, oy - s * 0.1); c.lineTo(ox, oy - s * 0.9); c.stroke();
    }
  }
  const p = painter(el, draw);
  new ResizeObserver(() => p.request()).observe(cv);
  return {
    update(d) { data = d?.none ? null : d; boatInfo = d?.boat ?? null; p.request(); },
    setVisible(v) { p.visible = v; if (v) loadStern(); },
  };
}

// ---------- Radar (nord, prua o rotta in alto, come la carta) ----------
// data.hdg è la direzione messa in alto (0 = nord), data.boatDir dove punta la barca.
export function createRadar(el) {
  const RANGES = [0.25, 0.5, 1, 2, 4, 8];
  let mode = 'auto', range = 1;
  try { const v = localStorage.getItem('nc.radar.range'); if (v && v !== 'auto') { mode = 'fixed'; range = +v; } } catch { /* niente */ }
  el.innerHTML = `<canvas class="lp-canvas"></canvas>
    <button class="lp-range" id="rd-range" type="button"></button>
    <div class="lp-note" id="rd-note"></div>`;
  const cv = el.querySelector('canvas'), btn = el.querySelector('#rd-range'), note = el.querySelector('#rd-note');
  let data = null;
  let hits = []; // barche disegnate: simbolo e scritta, per il tocco
  // Tocco su una barca o sul suo nome: la stessa scheda della carta (con "Guarda").
  cv.addEventListener('click', (e) => {
    const b = cv.getBoundingClientRect(), x = e.clientX - b.left, y = e.clientY - b.top;
    let best = null, bd = 26;
    for (const h of hits) {
      const inLabel = x >= h.lx - 4 && x <= h.lx + h.lw + 4 && y >= h.ly - 14 && y <= h.ly + 18;
      const d = inLabel ? 0 : Math.hypot(x - h.x, y - h.y);
      if (d < bd) { bd = d; best = h; }
    }
    if (best && data) targetCard(best.t, data.own);
  });
  btn.addEventListener('click', () => {
    if (mode === 'auto') { mode = 'fixed'; range = RANGES[0]; } else {
      const i = RANGES.indexOf(range);
      if (i === RANGES.length - 1) mode = 'auto'; else range = RANGES[i + 1];
    }
    try { localStorage.setItem('nc.radar.range', mode === 'auto' ? 'auto' : String(range)); } catch { /* niente */ }
    if (visible && el.offsetParent) draw(performance.now());
  });

  function draw(now = performance.now()) {
    const { c, w, h } = fitCanvas(cv);
    c.clearRect(0, 0, w, h);
    const cx = w / 2, cy = h / 2, R = Math.min(w, h) / 2 - 16;
    if (R < 20) return;
    const rel = [];
    if (data) for (const t of data.targets) if (Number.isFinite(t.lat)) rel.push({ t, r: relative(data.own, data.hdg, t) });
    if (mode === 'auto') {
      const near = rel.map((x) => x.r.dist / NM).filter((d) => d <= 8).sort((a, b) => a - b);
      const need = near.length ? near[near.length - 1] * 1.1 : 0.5;
      range = RANGES.find((r) => r >= need) ?? 8;
    }
    btn.textContent = `${range} NM${mode === 'auto' ? ' · auto' : ''}`;
    const px = R / (range * NM);

    // sfondo e anelli
    const g = c.createRadialGradient(cx, cy, 0, cx, cy, R);
    // colori secondo il tema: verde di notte, azzurro di giorno, rosso in Notte rossa
    const pal = {
      day: { g0: 'rgba(60,150,185,.16)', g1: 'rgba(30,100,140,.30)', line: 'rgba(15,70,95,.50)', txt: 'rgba(15,60,85,.85)', sw: '20,110,150', swA: 0.20, n: '#c62828' },
      red: { g0: 'rgba(130,24,12,.30)', g1: 'rgba(45,6,2,.55)', line: 'rgba(255,80,60,.34)', txt: 'rgba(255,115,95,.75)', sw: '255,80,60', swA: 0.20, n: '#ff6a5a' },
    }[document.documentElement.dataset.theme] || { g0: 'rgba(30,120,80,.30)', g1: 'rgba(10,40,30,.55)', line: 'rgba(120,255,180,.28)', txt: 'rgba(160,255,200,.6)', sw: '120,255,180', swA: 0.22, n: '#ff5a5a' };
    g.addColorStop(0, pal.g0); g.addColorStop(1, pal.g1);
    c.fillStyle = g; c.beginPath(); c.arc(cx, cy, R, 0, Math.PI * 2); c.fill();
    c.strokeStyle = pal.line; c.lineWidth = 1;
    c.fillStyle = pal.txt; c.font = '11px system-ui'; c.textAlign = 'left';
    for (let i = 1; i <= 4; i++) {
      c.beginPath(); c.arc(cx, cy, (R * i) / 4, 0, Math.PI * 2); c.stroke();
      if (i % 2 === 0) c.fillText(`${+(range * i / 4).toFixed(3)} NM`, cx + 3, cy - (R * i) / 4 + 12);
    }
    c.beginPath(); c.moveTo(cx, cy - R); c.lineTo(cx, cy + R); c.moveTo(cx - R, cy); c.lineTo(cx + R, cy); c.stroke();
    // nord sul bordo
    if (data) {
      const a = -data.hdg;
      const nx = cx + Math.sin(a) * (R + 9), ny = cy - Math.cos(a) * (R + 9);
      c.fillStyle = pal.n; c.font = 'bold 13px system-ui'; c.textAlign = 'center'; c.fillText('N', nx, ny + 4);
    }
    // spazzata (solo estetica)
    const sw = ((now / 4000) % 1) * Math.PI * 2;
    const sg = c.createConicGradient ? c.createConicGradient(sw - Math.PI / 2 - 0.6, cx, cy) : null;
    if (sg) {
      sg.addColorStop(0, `rgba(${pal.sw},0)`); sg.addColorStop(0.095, `rgba(${pal.sw},${pal.swA})`); sg.addColorStop(0.1, `rgba(${pal.sw},0)`);
      c.fillStyle = sg; c.beginPath(); c.arc(cx, cy, R, 0, Math.PI * 2); c.fill();
    }

    // barche
    let out = 0;
    const alarmsOut = [], labels = [];
    for (const { t, r } of rel) {
      const d = r.dist * px;
      if (d > R) { out++; if (t.alarm) alarmsOut.push(tname(t)); continue; }
      const x = cx + r.side * px, y = cy - r.fwd * px;
      const th = threat(t);
      const heading = (t.cog ?? 0) - data.hdg;
      // vettore: dove sarà fra 6 minuti
      if (!still(t)) {
        const L = t.sog * 360 * px;
        c.save(); c.beginPath(); c.arc(cx, cy, R, 0, Math.PI * 2); c.clip();
        c.strokeStyle = th.col; c.lineWidth = 1.5;
        c.beginPath(); c.moveTo(x, y); c.lineTo(x + Math.sin(heading) * L, y - Math.cos(heading) * L); c.stroke();
        c.restore();
      }
      c.save(); c.translate(x, y); c.rotate(heading);
      c.fillStyle = th.col; c.globalAlpha = t.sim ? 0.7 : 1;
      c.beginPath();
      if (still(t)) c.arc(0, 0, 6, 0, Math.PI * 2);
      else { c.moveTo(0, -9); c.lineTo(6, 7); c.lineTo(0, 4); c.lineTo(-6, 7); c.closePath(); }
      c.fill();
      c.restore();
      labels.push({ t, r, th, x, y });
    }
    // scritte: dentro lo schermo e senza sovrapporsi (prima quelle in allarme, poi le più vicine)
    labels.sort((a, b) => (b.th.alarm ? 1 : 0) - (a.th.alarm ? 1 : 0) || a.r.dist - b.r.dist);
    const boxes = [];
    hits = [];
    for (const { t, r, th, x, y } of labels) {
      const l1 = `${tname(t)}${t.sim ? ' (sim)' : ''}`, l2 = `${fmtNm(r.dist)}${th.tag ? ' · ' + th.tag : ''}`;
      c.font = '12px system-ui'; const tw = Math.max(c.measureText(l1).width, c.measureText(l2).width + 2);
      const lx = x + 10 + tw <= w - 4 ? x + 10 : Math.max(4, x - 10 - tw);
      let ly = Math.max(12, Math.min(h - 16, y - 2));
      const hit = (yy) => boxes.some((b) => lx < b.x + b.w && b.x < lx + tw && yy - 12 < b.y + 16 && b.y - 12 < yy + 16);
      for (let i = 1; i < 30 && hit(ly); i++) ly = Math.max(12, Math.min(h - 16, y - 2 + (i % 2 ? 1 : -1) * 28 * Math.ceil(i / 2)));
      boxes.push({ x: lx, y: ly, w: tw });
      hits.push({ t, x, y, lx, ly, lw: tw });
      c.textAlign = 'left'; c.fillStyle = css('--text', '#fff'); c.fillText(l1, lx, ly);
      c.fillStyle = th.col; c.font = '11px system-ui'; c.fillText(l2, lx, ly + 13);
    }
    // noi
    c.fillStyle = css('--accent', '#3ea6ff');
    const own = !data ? 0 : Number.isFinite(data.boatDir) ? data.boatDir - data.hdg : null; // null: direzione ignota
    c.save(); c.translate(cx, cy);
    if (own === null) { c.beginPath(); c.arc(0, 0, 7, 0, Math.PI * 2); c.fill(); }
    else { c.rotate(own); c.beginPath(); c.moveTo(0, -12); c.lineTo(7, 9); c.lineTo(0, 5); c.lineTo(-7, 9); c.closePath(); c.fill(); }
    c.restore();
    const info = !data ? 'nessuna posizione o direzione della barca' : [rel.length ? '' : 'nessuna barca sentita via LoRa', out ? `${out} fuori portata` : ''].filter(Boolean).join(' · ');
    const html = noteHtml(data ? data.label || 'prua in alto' : '', info);
    const full = (alarmsOut.length ? `<div class="lp-alarm">${tr('ALLARME fuori portata:')} ${keep(alarmsOut.join(', '))}</div>` : '') + html;
    if (note.dataset.h !== full) { note.innerHTML = full; note.dataset.h = full; }
  }
  // La spazzata è solo estetica: 12 disegni al secondo bastano, e solo con la schermata in vista.
  let visible = false, timer = null;
  const tick = () => { if (!document.hidden && el.offsetParent) draw(performance.now()); };
  return {
    update(d) { data = d; },
    setVisible(v) {
      visible = v;
      if (visible && !timer) { tick(); timer = setInterval(tick, 83); }
      if (!visible && timer) { clearInterval(timer); timer = null; }
    },
  };
}

// ---------- Scorrimento fra le schermate ----------
export function createPager(root, onChange) {
  const track = root.querySelector('.lp-track');
  const pages = [...track.children];
  const dots = [...root.querySelectorAll('.lp-dots [data-p]')];
  let cur = 0;
  try { cur = Math.min(pages.length - 1, Math.max(0, +(localStorage.getItem('nc.nav.leftPage') || 0))); } catch { /* niente */ }
  // Le pagine col bottone nascosto (Vento senza strumenti del vento, o barca a motore) si saltano
  const shown = (j) => !dots[j] || !dots[j].hidden;
  const go = (i, dir = 0) => {
    i = Math.max(0, Math.min(pages.length - 1, i));
    while (!shown(i) && i > 0) i += dir > 0 && i < pages.length - 1 ? 1 : -1;
    if (!shown(i)) i = 0;
    cur = i;
    track.style.transform = `translateX(${-cur * 100}%)`;
    dots.forEach((d, j) => d.classList.toggle('on', j === cur));
    pages.forEach((p, j) => p.setAttribute('aria-hidden', j === cur ? 'false' : 'true'));
    try { localStorage.setItem('nc.nav.leftPage', String(cur)); } catch { /* niente */ }
    onChange?.(cur);
  };
  dots.forEach((d) => d.addEventListener('click', () => go(+d.dataset.p)));
  // trascinando il dito a destra/sinistra
  let x0 = null, y0 = 0;
  root.addEventListener('pointerdown', (e) => { if (e.target.closest('button')) return; x0 = e.clientX; y0 = e.clientY; });
  root.addEventListener('pointerup', (e) => {
    if (x0 === null) return;
    const dx = e.clientX - x0, dy = e.clientY - y0; x0 = null;
    if (Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy) * 1.5) { const n = cur + (dx < 0 ? 1 : -1); if (n >= 0 && n < pages.length && shown(n)) go(n); }
  });
  root.addEventListener('pointercancel', () => { x0 = null; });
  go(cur);
  return { go, get page() { return cur; } };
}
