// Video della demo per i social, in inglese: il core in dimostrazione deve rispondere su BASE
// (per esempio l'immagine Docker). Registra con Playwright e scrive video/navigate-demo.webm.
// Uso:  BASE=http://localhost:8080 OUT=video node gira.js
// Ogni scena ha una didascalia grande in basso (sui social i video partono senza audio).
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const BASE = process.env.BASE || 'http://localhost:8080';
const OUT = process.env.OUT || 'video';
const W = +(process.env.W || 1920), H = +(process.env.H || 1080);
// Pagina più piccola del video (verticale: 720×1280 in un video 1080×1920): impaginazione da
// schermo stretto, ingrandita poi da ffmpeg.
const VW = +(process.env.VW || W), VH = +(process.env.VH || H);
const LINK = process.env.LINK || 'github.com/digitalimpresys/navigate-core-demo';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function api(method, p, body, token) {
  const r = await fetch(BASE + p, {
    method, headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  return r.json().catch(() => ({}));
}

const ICON = fs.readFileSync(path.join(__dirname, '../../ui/img/icona.svg'), 'utf8')
  .replace('width="512" height="512"', 'width="220" height="220"');

// Cartello a tutto schermo (apertura e chiusura).
const card = (title, sub, extra = '') => `<!doctype html><html><head><meta charset="utf-8"><style>
  html,body{margin:0;height:100%;background:radial-gradient(ellipse at top,#16365a,#0a1626 70%);color:#eaf2fb;
    font-family:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;display:grid;place-items:center;text-align:center}
  .w{animation:in .9s ease-out both} h1{font-size:84px;margin:28px 0 10px;letter-spacing:.01em}
  p{font-size:40px;margin:0 auto;max-width:1400px;color:#a9bfd6;line-height:1.3} .x{margin-top:36px;font-size:34px;color:#3fb8ff;font-weight:700}
  @media (max-width:900px){h1{font-size:72px} .x{font-size:30px}}
  @keyframes in{from{opacity:0;transform:translateY(24px)}to{opacity:1;transform:none}}
</style></head><body><div class="w">${ICON}<h1>${title}</h1><p>${sub}</p>${extra}</div></body></html>`;

// Cartello d'apertura dentro il velo della Home (stesse forme del cartello a tutto schermo).
const TITLE = `<div style="position:absolute;inset:0;display:grid;place-items:center;text-align:center;color:#eaf2fb;
  background:radial-gradient(ellipse at top,#16365a,#0a1626 70%);font-family:system-ui,-apple-system,'Segoe UI',Roboto,sans-serif">
  <div>${ICON}<h1 style="font-size:84px;margin:28px 0 10px">Navigate Core Major</h1>
  <p style="font-size:40px;margin:0 auto;max-width:90vw;color:#a9bfd6;line-height:1.3">The all-touch infotainment system and on-board computer for your boat</p></div></div>`;

// Didascalia in basso sopra la pagina.
async function caption(p, text) {
  await p.evaluate((t) => {
    let el = document.getElementById('__cap');
    if (!el) {
      el = document.createElement('div');
      el.id = '__cap';
      el.style.cssText = 'position:fixed;left:50%;bottom:' + (innerWidth < innerHeight ? 90 : 120) + 'px;transform:translateX(-50%);z-index:99999;max-width:80vw;'
        + 'padding:18px 34px;border-radius:22px;background:rgba(8,18,32,.86);color:#fff;font:700 ' + (innerWidth < innerHeight ? 32 : 40) + 'px/1.25 system-ui,sans-serif;'
        + 'text-align:center;box-shadow:0 10px 40px rgba(0,0,0,.45);transition:opacity .35s;pointer-events:none';
      document.body.appendChild(el);
    }
    el.style.opacity = 0;
    setTimeout(() => { el.textContent = t; el.style.opacity = t ? 1 : 0; }, 200);
  }, text);
}

async function click(p, sel) {
  try { await p.click(sel, { timeout: 3000 }); } catch (e) {
    // coperto da una finestrella (telecamera, avvisi): il tocco va comunque al tasto
    const ok = await p.$eval(sel, (el) => { el.click(); return true; }).catch(() => false);
    if (!ok) console.log('niente', sel);
  }
}

// Apre una pagina dietro il velo, aspetta che sia pronta e tradotta, poi la mostra.
async function open(p, url, ms = 2500, ready = null, until = 0) {
  const path = new URL(BASE + url).pathname;
  await p.evaluate((u) => sessionStorage.setItem('__veilFor', u), path).catch(() => {});
  await p.goto(BASE + url, { waitUntil: 'load' });
  if (ready) await p.waitForFunction(ready, null, { timeout: 20000 }).catch(() => console.log('non pronta', url));
  await sleep(Math.max(ms, until - Date.now()));
  await p.evaluate(() => { sessionStorage.setItem('__titled', 'done'); sessionStorage.removeItem('__veilFor'); const v = document.getElementById('__veil'); if (v) { v.style.opacity = 0; setTimeout(() => v.remove(), 700); } });
  await sleep(600);
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  let acc = await api('POST', '/api/v1/setup/account', { email: 'demo@example.com', password: 'demo1234' });
  if (!acc.token) acc = await api('POST', '/api/v1/setup/login', { email: 'demo@example.com', password: 'demo1234' });
  const token = acc.token;
  // un po' di strada fatta prima di girare: la barca è già in giro tra le navi
  await api('PUT', '/api/v1/demo', { timeScale: 30 }, token);
  await sleep(+(process.env.ATTESA || 75) * 1000);
  await api('PUT', '/api/v1/demo', { timeScale: 5, cams: { bow: false, stern: false } }, token);

  const b = await chromium.launch();
  const ctx = await b.newContext({ viewport: { width: VW, height: VH }, recordVideo: { dir: OUT, size: { width: VW, height: VH } } });
  // (Playwright registra alla misura della pagina: il verticale 720×1280 si porta a 1080×1920 con ffmpeg)
  await ctx.addInitScript(([tok, title]) => {
    try { localStorage.setItem('nc.lang', 'en'); localStorage.setItem('nc.theme', 'night'); localStorage.setItem('nc.mapUp', 'north'); sessionStorage.setItem('nc.setup.token', tok); } catch {}
    // Velo scuro all'apertura di ogni pagina: copre il primo istante (testi non ancora tradotti,
    // scena 3D non ancora disegnata); lo toglie il copione con unveil().
    // Solo per le pagine aperte dal copione (open()): se una pagina si ricarica da sola dopo che
    // il copione l'ha mostrata, niente velo (resterebbe scuro).
    const home = /index\.html$/.test(location.pathname) && sessionStorage.getItem('__titled') !== 'done';
    if (location.protocol.startsWith('http') && (home || sessionStorage.getItem('__veilFor') === location.pathname)) {
      const v = document.createElement('div');
      v.id = '__veil';
      v.style.cssText = 'position:fixed;inset:0;z-index:999999;background:#0a1626;transition:opacity .6s;pointer-events:none';
      // sulla Home (la prima pagina) il velo è il cartello d'apertura, mentre la barca 3D si prepara
      // (la pagina può ricaricarsi da sola all'avvio della demo: il cartello resta finché il copione
      // non lo toglie)
      if (home) {
        v.attachShadow({ mode: 'open' }).innerHTML = title; // al riparo dai fogli di stile della pagina
      }
      // appena c'è il body (prima che la pagina si disegni), non solo a DOMContentLoaded
      const mo = new MutationObserver(() => { if (document.body && !v.isConnected) { document.body.appendChild(v); mo.disconnect(); } });
      mo.observe(document, { childList: true, subtree: true });
    }
  }, [token, TITLE]);
  const p = await ctx.newPage();

  // 1. Apertura: il cartello è il velo della Home (vedi sopra), resta almeno 4 secondi
  const t0 = Date.now();
  // 2. Home: barca 3D e luci di navigazione (fanali come li vedono le altre barche)
  // pronta quando il saluto è tradotto e la barca 3D è disegnata
  await open(p, '/index.html', 0, () => /Good|Hello|Welcome/.test(document.getElementById('g-hello')?.textContent || '') && document.querySelector('#boat3d canvas'), t0 + 4500);
  await caption(p, 'Your boat in 3D, with real navigation lights');
  await click(p, '#mode-seg button[data-mode="sail"]');
  await sleep(3500);
  await caption(p, 'Seen from every side, as other boats see you');
  for (const v of ['90', '180', '-90']) { await click(p, `.view-btns button[data-view="${v}"]`); await sleep(2000); }
  await caption(p, 'Under engine or at anchor: one tap');
  await click(p, '.view-btns button[data-view="0"]');
  await click(p, '#mode-seg button[data-mode="motor"]');
  await sleep(2500);
  await click(p, '#mode-seg button[data-mode="anchor"]');
  await sleep(2500);
  await click(p, '#mode-seg button[data-mode="sail"]');
  await sleep(500);

  // 3. Plancia: carta, rotta, AIS
  await open(p, '/nav.html');
  await caption(p, 'Chart, route and AIS traffic, live');
  await sleep(4500);
  await caption(p, 'North up or head up');
  await click(p, '#map-up');
  await sleep(4000);
  await caption(p, 'Full-screen chart');
  await click(p, '#map-full');
  await sleep(4000);
  await click(p, '#map-full');
  await click(p, '#map-up');
  await sleep(800);
  await caption(p, 'The road ahead, with the boats around you');
  await click(p, '.lp-dots button[data-p="1"]');
  await sleep(4000);
  await caption(p, 'Boat radar: AIS and LoRa friends');
  await click(p, '.lp-dots button[data-p="2"]');
  await sleep(4000);
  await click(p, '.lp-dots button[data-p="0"]');

  // 4. AIS e telecamera che si gira verso la nave scelta
  await caption(p, '');
  await click(p, '.dock-btn[data-app="ais"]');
  await sleep(1200);
  await click(p, '.bt-row >> nth=0');
  await caption(p, 'Every ship nearby, with collision alarms');
  await sleep(3500);
  // telecamere demo accese solo qui: altrove la finestrella coprirebbe le pagine
  await api('PUT', '/api/v1/demo', { cams: { bow: true, stern: true } }, token);
  await caption(p, 'Tap a ship: the camera turns to it');
  await click(p, '[data-look]');
  await sleep(6000);
  await click(p, '[data-pip="close"]');
  await api('PUT', '/api/v1/demo', { cams: { bow: false, stern: false } }, token);
  await sleep(800);

  // 6. Pannello elettrico
  await open(p, '/panel.html', 2000);
  await caption(p, 'Your electrical panel on the screen');
  const sw = await p.$$('.circuit[data-id]:not(.free)');
  for (const s of sw.slice(0, 4)) { await s.click().catch(() => {}); await sleep(700); }
  await sleep(2000);

  // 7. Setup: configurazione dell'hardware (uscendo dal Setup la sessione si chiude: si rientra)
  const again = await api('POST', '/api/v1/setup/login', { email: 'demo@example.com', password: 'demo1234' });
  await ctx.addInitScript(([tok]) => { try { sessionStorage.setItem('nc.setup.token', tok); } catch {} }, [again.token]);
  await open(p, '/setup.html#hardware', 2500);
  await caption(p, 'Set it up for your own boat and hardware');
  await sleep(2500);
  await p.mouse.move(VW / 2, VH / 2);
  for (let i = 0; i < 6; i++) { await p.mouse.wheel(0, 220); await sleep(450); }
  await sleep(1500);

  // 8. Chiusura
  await p.setContent(card('Try the demo', 'On your computer or on a Raspberry&nbsp;Pi&nbsp;5', `<div class="x">${LINK.replace(/\/([^/]+)$/, '/<wbr><span style="white-space:nowrap">$1</span>')}</div>`));
  await sleep(5000);

  const v = await p.video().path();
  await ctx.close();
  await b.close();
  const name = W > H ? 'navigate-demo-16x9.webm' : 'navigate-demo-9x16.webm';
  fs.renameSync(v, path.join(OUT, name));
  console.log('video', path.join(OUT, name));
})();
