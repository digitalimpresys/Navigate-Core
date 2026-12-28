// Foto della demo per la pagina "Prova Navigate Core Major": il core in dimostrazione deve rispondere
// su BASE (es. l'immagine Docker). Uso:  BASE=http://localhost:8080 OUT=foto node scatta.js
const { chromium } = require('playwright');
const fs = require('fs');
const BASE = process.env.BASE || 'http://localhost:8080';
const OUT = process.env.OUT || 'foto';
const W = +(process.env.W || 1440), H = +(process.env.H || 900);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function api(method, path, body, token) {
  const r = await fetch(BASE + path, {
    method, headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  return r.json().catch(() => ({}));
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const acc = await api('POST', '/api/v1/setup/account', { email: 'demo@example.com', password: 'demo1234' });
  const token = acc.token;
  // la demo corre 30 volte più veloce: in un minuto la barca è già in giro tra le navi
  await api('PUT', '/api/v1/demo', { timeScale: 30 }, token);
  await sleep(+(process.env.ATTESA || 90) * 1000);
  const b = await chromium.launch();
  for (const theme of ['day', 'night']) {
    const ctx = await b.newContext({ viewport: { width: W, height: H }, deviceScaleFactor: 1 });
    await ctx.addInitScript(([t, tok]) => {
      try { localStorage.setItem('nc.theme', t); sessionStorage.setItem('nc.setup.token', tok); } catch {}
    }, [theme, token]);
    const p = await ctx.newPage();
    const shots = [
      ['home', '/index.html', 6000],
      ['plancia', '/nav.html', 8000],
      ['impianto', '/setup.html#power', 4000],
      ['architettura', '/setup.html#arch', 4000],
      ['ingressi-uscite', '/setup.html#io', 4000],
      ['pannello', '/panel.html', 4000],
    ];
    for (const [name, path, wait] of shots) {
      await p.goto(BASE + path, { waitUntil: 'load' });
      await sleep(wait);
      await p.screenshot({ path: `${OUT}/${name}-${theme}.png` });
      console.log('foto', name, theme);
    }
    await ctx.close();
  }
  await b.close();
})();
