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
// schermo stretto, disegnata nitida a 1,5×.
const VW = +(process.env.VW || W), VH = +(process.env.VH || H), DSF = W / VW;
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
  @keyframes in{from{opacity:0;transform:translateY(24px)}to{opacity:1;transform:none}}
</style></head><body><div class="w">${ICON}<h1>${title}</h1><p>${sub}</p>${extra}</div></body></html>`;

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
  try { await p.click(sel, { timeout: 3000 }); } catch (e) { console.log('niente', sel); }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  let acc = await api('POST', '/api/v1/setup/account', { email: 'demo@example.com', password: 'demo1234' });
  if (!acc.token) acc = await api('POST', '/api/v1/setup/login', { email: 'demo@example.com', password: 'demo1234' });
  const token = acc.token;
  // un po' di strada fatta prima di girare: la barca è già in giro tra le navi
  await api('PUT', '/api/v1/demo', { timeScale: 30 }, token);
  await sleep(+(process.env.ATTESA || 75) * 1000);
  await api('PUT', '/api/v1/demo', { timeScale: 5, cams: { bow: true, stern: true } }, token);

  const b = await chromium.launch();
  const ctx = await b.newContext({ viewport: { width: VW, height: VH }, deviceScaleFactor: DSF, recordVideo: { dir: OUT, size: { width: W, height: H } } });
  await ctx.addInitScript(([tok]) => {
    try { localStorage.setItem('nc.lang', 'en'); localStorage.setItem('nc.theme', 'night'); localStorage.setItem('nc.mapUp', 'north'); sessionStorage.setItem('nc.setup.token', tok); } catch {}
  }, [token]);
  const p = await ctx.newPage();

  // 1. Apertura
  await p.setContent(card('Navigate Core', 'The all-touch onboard system for your boat'));
  await sleep(4000);

  // 2. Home: barca 3D e luci di navigazione (fanali come li vedono le altre barche)
  await p.goto(BASE + '/index.html', { waitUntil: 'load' });
  await sleep(3500);
  await caption(p, 'Your boat in 3D, with real navigation lights');
  await sleep(3000);
  await caption(p, 'Seen from every side, as other boats see you');
  for (const v of ['0', '90', '180', '270']) { await click(p, `.view-btns button[data-view="${v}"]`); await sleep(2000); }
  await sleep(500);

  // 3. Plancia: carta, rotta, AIS
  await p.goto(BASE + '/nav.html', { waitUntil: 'load' });
  await sleep(2500);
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

  // 4. Telecamere e collisione
  await caption(p, '');
  await click(p, '.dock-btn[data-app="cameras"]');
  await sleep(1500);
  await caption(p, 'Cameras point at danger by themselves');
  await sleep(4500);

  // 5. AIS
  await caption(p, '');
  await click(p, '.dock-btn[data-app="ais"]');
  await sleep(1500);
  await caption(p, 'Every ship nearby, with collision alarms');
  await sleep(4000);

  // 6. Pannello elettrico
  await p.goto(BASE + '/panel.html', { waitUntil: 'load' });
  await sleep(1500);
  await caption(p, 'Your electrical panel on the screen');
  const sw = await p.$$('.circuit[data-id]:not(.free)');
  for (const s of sw.slice(0, 4)) { await s.click().catch(() => {}); await sleep(700); }
  await sleep(2000);

  // 7. Setup: configurazione dell'hardware (uscendo dal Setup la sessione si chiude: si rientra)
  const again = await api('POST', '/api/v1/setup/login', { email: 'demo@example.com', password: 'demo1234' });
  await ctx.addInitScript(([tok]) => { try { sessionStorage.setItem('nc.setup.token', tok); } catch {} }, [again.token]);
  await p.goto(BASE + '/setup.html#hardware', { waitUntil: 'load' });
  await sleep(1500);
  await caption(p, 'Set it up for your own boat and hardware');
  await sleep(2500);
  await p.mouse.move(VW / 2, VH / 2);
  for (let i = 0; i < 6; i++) { await p.mouse.wheel(0, 220); await sleep(450); }
  await sleep(1500);

  // 8. Chiusura
  await p.setContent(card('Try the demo', 'On your computer or on a Raspberry Pi 5', `<div class="x">${LINK}</div>`));
  await sleep(5000);

  const v = await p.video().path();
  await ctx.close();
  await b.close();
  const name = W > H ? 'navigate-demo-16x9.webm' : 'navigate-demo-9x16.webm';
  fs.renameSync(v, path.join(OUT, name));
  console.log('video', path.join(OUT, name));
})();
