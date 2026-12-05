// Meteo e navigazione predittiva, nella vista Rotte (schede "Meteo" e "Pianifica").
// Ripreso da NavPlotter Linux (navplotter-meteo.js), copiato e adattato: nessuna dipendenza da navplotter.
// - Meteo: vento, corrente e temporali sulla carta, ora per ora, con tocco sulla carta per i valori in un punto.
// - Pianifica: una rotta salvata percorsa ora per ora con vento e corrente previsti dove e quando arriva la
//   barca; a vela bordi semplici o isocrone (la strada più veloce col vento previsto), con la polare della barca.
// Previsioni Open-Meteo (vento: modello migliore per la zona; corrente e onde: Open-Meteo Marine), scaricate dal
// core (/meteo, se ha internet) o direttamente dal browser, e tenute nel browser: in mare senza internet restano
// le ultime, con la loro data. Sono un aiuto alla pianificazione: non sostituiscono bollettini e carte ufficiali.

import { lang, LOCALE } from './i18n.js';
import { genPolar, parsePolar, formatPolar, polarSpeed, angleMemo, bestAngles, drawPolar, fetchCorePolar } from './polar.js';

const D2R = Math.PI / 180, R2D = 180 / Math.PI, H = 3600;
const L = (it, en) => (lang === 'en' ? en : it);
const esc = (t) => String(t ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const r1 = (x) => (x == null ? null : Math.round(x * 10) / 10);
const pad3 = (b) => String(Math.round(b) % 360).padStart(3, '0');
const dec = (x, d = 1) => x.toFixed(d).replace('.', lang === 'en' ? '.' : ',');
const fmtNm = (n) => dec(n, n < 10 ? 2 : 1);
const num = (s) => parseFloat(String(s).replace(',', '.'));
const PFX = 'nc.meteo.';
const save = (k, v) => { try { localStorage.setItem(PFX + k, JSON.stringify(v)); return true; } catch { return false; } };
const load = (k) => { try { return JSON.parse(localStorage.getItem(PFX + k) || 'null'); } catch { return null; } };

function distBrg(aLat, aLon, bLat, bLon) {
  const p1 = aLat * D2R, p2 = bLat * D2R, dl = (bLon - aLon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const nm = 2 * 6371000 * Math.asin(Math.min(1, Math.sqrt(h))) / 1852;
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) * R2D + 360) % 360;
  return { nm, brg };
}
const pathNm = (pts) => pts.slice(1).reduce((n, p, i) => n + distBrg(pts[i].lat, pts[i].lon, p.lat, p.lon).nm, 0);

// ---------- internet ----------
// Prima il core (/meteo: inoltra solo a Open-Meteo), poi il browser da solo.
function getJSON(url) {
  const json = (r) => r.json().then((j) => { if (!r.ok) throw new Error((j && (j.reason || j.error)) || 'HTTP ' + r.status); return j; });
  const viaWeb = () => fetch(url, { signal: AbortSignal.timeout(20000) }).then(json);
  return fetch('/meteo?url=' + encodeURIComponent(url), { signal: AbortSignal.timeout(25000) }).then(json).catch(viaWeb);
}

// Chiamata al core; un errore porta core = true se il core ha risposto (per esempio senza internet).
function coreJSON(path, o = {}, ms = 15000) {
  const init = { method: o.method || 'GET', cache: 'no-store', signal: AbortSignal.timeout(ms) };
  if (o.body !== undefined) { init.body = JSON.stringify(o.body); init.headers = { 'Content-Type': 'application/json' }; }
  return fetch(path, init).then((r) => r.json().catch(() => ({})).then((j) => {
    if (r.ok) return j;
    const e = new Error((j && (j.error || j.reason)) || 'HTTP ' + r.status);
    e.core = r.status !== 404 && r.status !== 405;
    throw e;
  }));
}

// ---------- previsioni ----------
// Per una lista di punti: vento, raffiche, corrente e onde ora per ora. Vento e corrente come vettori
// (u verso est, v verso nord, dove va l'aria o l'acqua), così si possono mediare nel tempo e nello spazio.
const TO_KN = { kn: 1, 'km/h': 1 / 1.852, 'm/s': 1 / 0.514444, mph: 0.868976 };
function forecast(pts, days) {
  const ll = (list) => '?latitude=' + list.map((p) => p.lat.toFixed(3)).join(',') + '&longitude=' + list.map((p) => p.lon.toFixed(3)).join(',') +
    '&timeformat=unixtime&forecast_days=' + days;
  const wind = getJSON('https://api.open-meteo.com/v1/forecast' + ll(pts) + '&hourly=wind_speed_10m,wind_direction_10m,wind_gusts_10m,weather_code,cape,precipitation&wind_speed_unit=kn');
  // Il mare a gruppi di 40 punti, ognuno provato due volte: un errore lascia senza corrente solo quel gruppo.
  const groups = [];
  for (let i = 0; i < pts.length; i += 40) groups.push(pts.slice(i, i + 40));
  const seaGroup = (list) => {
    const url = 'https://marine-api.open-meteo.com/v1/marine' + ll(list) + '&hourly=ocean_current_velocity,ocean_current_direction,wave_height';
    const one = (r) => (Array.isArray(r) ? r : [r]);
    return getJSON(url).catch(() => getJSON(url)).then(one, () => list.map(() => null));
  };
  const sea = Promise.all(groups.map(seaGroup)).then((parts) => [].concat(...parts));
  return Promise.all([wind, sea]).then(([w, s]) => {
    const wl = Array.isArray(w) ? w : [w], sl = s || [];
    const t0 = wl[0].hourly.time[0], nt = wl[0].hourly.time.length;
    const cells = pts.map((p, i) => {
      const h = wl[i].hourly, wk = TO_KN[(wl[i].hourly_units || {}).wind_speed_10m] || 1;
      const c = { wu: [], wv: [], wg: [], cu: null, cv: null, wh: null, wc: [], cape: [], pr: [] };
      for (let k = 0; k < nt; k++) {
        const sp = h.wind_speed_10m[k], d = h.wind_direction_10m[k];
        // La direzione del vento è da dove viene: il vettore va dall'altra parte
        c.wu.push(sp == null || d == null ? null : r1(-sp * wk * Math.sin(d * D2R)));
        c.wv.push(sp == null || d == null ? null : r1(-sp * wk * Math.cos(d * D2R)));
        c.wg.push(h.wind_gusts_10m[k] == null ? null : r1(h.wind_gusts_10m[k] * wk));
        c.wc.push(h.weather_code ? h.weather_code[k] : null);
        c.cape.push(h.cape && h.cape[k] != null ? Math.round(h.cape[k]) : null);
        c.pr.push(h.precipitation && h.precipitation[k] != null ? r1(h.precipitation[k]) : null);
      }
      const m = sl[i] && sl[i].hourly;
      if (m && m.time && m.time.length) {
        const ck = TO_KN[(sl[i].hourly_units || {}).ocean_current_velocity] || 1 / 1.852, off = Math.round((m.time[0] - t0) / H);
        c.cu = []; c.cv = []; c.wh = [];
        for (let k = 0; k < nt; k++) {
          const j = k - off, sp = m.ocean_current_velocity[j], d = m.ocean_current_direction[j], wh = m.wave_height[j];
          // La direzione della corrente è dove va
          c.cu.push(sp == null || d == null ? null : Math.round(sp * ck * Math.sin(d * D2R) * 100) / 100);
          c.cv.push(sp == null || d == null ? null : Math.round(sp * ck * Math.cos(d * D2R) * 100) / 100);
          c.wh.push(wh == null ? null : r1(wh));
        }
      }
      return c;
    });
    return { t0, nt, cells, at: Date.now() };
  });
}
// Indice orario (frazionario) di t in una previsione, o null fuori
function tIdx(d, t) { const f = (t - d.t0) / (d.dt || H); return f < 0 || f > d.nt - 1 ? null : f; }
function lin(arr, f) {
  if (!arr) return null;
  if (arr.length === 1) return arr[0];
  const i = Math.min(Math.floor(f), arr.length - 2), k = f - i, a = arr[i], b = arr[i + 1];
  if (a == null || b == null) return a != null ? a : b;
  return a + (b - a) * k;
}
function cellAt(c, f) {
  const u = lin(c.wu, f), v = lin(c.wv, f);
  if (u == null || v == null) return null;
  const cu = lin(c.cu, f), cv = lin(c.cv, f);
  const wc = c.wc ? c.wc[Math.min(c.wc.length - 1, Math.round(f))] : null;
  return { u, v, g: lin(c.wg, f), ps: lin(c.ps, f), cu: cu == null || cv == null ? null : cu, cv: cu == null || cv == null ? null : cv, wh: lin(c.wh, f),
    wc: wc == null ? null : wc, cape: lin(c.cape, f), pr: lin(c.pr, f) };
}
// Media pesata di alcuni campioni; corrente e onde solo dove il modello del mare le dà
function blend(list) {
  const o = { u: 0, v: 0, g: 0, ps: 0, cu: 0, cv: 0, wh: 0, cape: 0, pr: 0, wc: null }, wt = { w: 0, g: 0, s: 0, c: 0, h: 0, k: 0, p: 0 };
  for (const [s, k] of list) {
    if (!s || k <= 0) continue;
    o.u += s.u * k; o.v += s.v * k; wt.w += k;
    if (s.g != null) { o.g += s.g * k; wt.g += k; }
    if (s.ps != null) { o.ps += s.ps * k; wt.s += k; }
    if (s.cu != null) { o.cu += s.cu * k; o.cv += s.cv * k; wt.c += k; }
    if (s.wh != null) { o.wh += s.wh * k; wt.h += k; }
    if (s.cape != null) { o.cape += s.cape * k; wt.k += k; }
    if (s.pr != null) { o.pr += s.pr * k; wt.p += k; }
    // Il codice del tempo non si media: conta il peggiore dei punti vicini
    if (s.wc != null && k > 0.15) o.wc = Math.max(o.wc == null ? 0 : o.wc, s.wc);
  }
  if (!wt.w) return null;
  return { u: o.u / wt.w, v: o.v / wt.w, g: wt.g ? o.g / wt.g : null, ps: wt.s ? o.ps / wt.s : null, cu: wt.c ? o.cu / wt.c : null, cv: wt.c ? o.cv / wt.c : null, wh: wt.h ? o.wh / wt.h : null,
    cape: wt.k ? o.cape / wt.k : null, pr: wt.p ? o.pr / wt.p : null, wc: o.wc };
}
// Rischio temporali: 0 niente, 1 aria instabile o rovesci, 2 temporale, 3 temporale forte o grandine
function stormLvl(s) {
  if (!s) return 0;
  const wc = s.wc, cape = s.cape || 0, pr = s.pr || 0;
  if (wc === 96 || wc === 97 || wc === 99) return 3;
  if (wc === 95) return 2;
  if (cape >= 1500 && pr >= 0.5) return 2;
  if ((cape >= 800 && pr >= 0.2) || (wc >= 80 && wc <= 82) || cape >= 1500) return 1;
  return 0;
}
const stormTxt = (l) => [L('', ''), L('aria instabile, possibili rovesci', 'unstable air, showers possible'), L('temporale', 'thunderstorm'), L('temporale forte', 'strong thunderstorm')][l];
const stormCol = ['', 'rgba(253,216,53,.38)', 'rgba(251,140,0,.45)', 'rgba(229,57,53,.52)'];
const windKn = (s) => Math.hypot(s.u, s.v);
const windFrom = (s) => (Math.atan2(-s.u, -s.v) * R2D + 360) % 360;
const curKn = (s) => (s.cu == null ? null : Math.hypot(s.cu, s.cv));
const curTo = (s) => (Math.atan2(s.cu, s.cv) * R2D + 360) % 360;
const angDiff = (a, b) => Math.abs((((a - b) % 360) + 540) % 360 - 180);
const sgn180 = (a) => ((((a % 360) + 540) % 360) - 180);
const card8 = (d) => (lang === 'en' ? ['N', 'NE', 'E', 'SE', 'S', 'SW', 'W', 'NW'] : ['N', 'NE', 'E', 'SE', 'S', 'SO', 'O', 'NO'])[Math.round(d / 45) % 8];

// ---------- orari ----------
const fmtWhen = (t) => new Date(t * 1000).toLocaleString(LOCALE, { weekday: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
const fmtHM = (t) => new Date(t * 1000).toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' });
const fmtDur = (s) => { const m = Math.round(s / 60); return (m >= 60 ? Math.floor(m / 60) + ' h ' : '') + (m % 60) + ' min'; };
const fmtAge = (ms) => new Date(ms).toLocaleString(LOCALE, { day: 'numeric', month: 'numeric', hour: '2-digit', minute: '2-digit' });
const nowHour = () => Math.round(Date.now() / 1000 / H) * H;
const ageH = (ms) => (Date.now() - ms) / 3600000;

// ---------- simboli sulla carta ----------
// Barba del vento: l'asta punta da dove viene; penna lunga 10 nodi, corta 5, bandiera 50
const windCol = (k) => (k < 8 ? '#2e7d32' : k < 14 ? '#1565c0' : k < 20 ? '#ef6c00' : k < 27 ? '#d32f2f' : '#7b1fa2');
const curCol = (k) => (k < 0.3 ? '#00838f' : k < 0.6 ? '#1565c0' : k < 1 ? '#6a1b9a' : '#c62828');
function barb(c, x, y, from, kn) {
  const col = windCol(kn);
  c.save(); c.translate(x, y); c.lineCap = 'round'; c.lineJoin = 'round';
  c.beginPath();
  if (kn < 2.5) c.arc(0, 0, 5, 0, 7);
  else {
    c.rotate(from * D2R);
    const len = 26; c.moveTo(0, 0); c.lineTo(0, -len);
    let r = Math.round(kn / 5) * 5, pos = -len;
    if (r < 10) pos += 4;
    while (r >= 50) { c.moveTo(0, pos); c.lineTo(11, pos - 3); c.lineTo(0, pos + 6); pos += 8; r -= 50; }
    while (r >= 10) { c.moveTo(0, pos); c.lineTo(11, pos - 5); pos += 4.5; r -= 10; }
    if (r >= 5) { c.moveTo(0, pos); c.lineTo(6, pos - 2.7); }
  }
  c.strokeStyle = 'rgba(255,255,255,.9)'; c.lineWidth = 4.5; c.stroke();
  c.strokeStyle = col; c.lineWidth = 2; c.stroke();
  c.restore();
  c.fillStyle = col; c.beginPath(); c.arc(x, y, 2.2, 0, 7); c.fill();
}
function arrow(c, x, y, to, kn) {
  const col = curCol(kn), len = Math.min(38, 14 + kn * 24);
  c.save(); c.translate(x, y); c.rotate(to * D2R); c.lineCap = 'round'; c.lineJoin = 'round';
  c.beginPath(); c.moveTo(0, len / 2); c.lineTo(0, -len / 2); c.moveTo(-5, -len / 2 + 7); c.lineTo(0, -len / 2); c.lineTo(5, -len / 2 + 7);
  c.strokeStyle = 'rgba(255,255,255,.9)'; c.lineWidth = 5; c.stroke(); c.strokeStyle = col; c.lineWidth = 2.4; c.stroke();
  c.restore();
  const s = kn < 0.1 ? dec(kn, 2) : dec(kn, 1);
  c.font = '600 11px system-ui, sans-serif'; c.textAlign = 'center'; c.lineJoin = 'round';
  c.lineWidth = 3; c.strokeStyle = 'rgba(255,255,255,.9)'; c.strokeText(s, x, y + 27); c.fillStyle = col; c.fillText(s, x, y + 27);
  c.textAlign = 'start';
}

// La polare (tabella, interpolazione, angoli migliori, disegno) sta in polar.js.
// ================= pianificazione =================
// Punti lungo la rotta e su due linee per lato (a uno e due passi), così le isocrone, che lasciano la linea
// diretta, leggono ancora la previsione dove va la barca.
function samplesOf(pts) {
  const total = pathNm(pts), step = Math.max(3, total / 40), out = [];
  const add = (lat, lon, brg, leg) => {
    for (const k of [0, -1, 1, -2, 2]) {
      const off = k * step;
      out.push({ lat: lat - off * Math.sin(brg * D2R) / 60, lon: lon + off * Math.cos(brg * D2R) / (60 * Math.cos(lat * D2R)), leg });
    }
  };
  let brg = 0;
  for (let k = 0; k < pts.length - 1; k++) {
    const a = pts[k], b = pts[k + 1], d = distBrg(a.lat, a.lon, b.lat, b.lon), n = Math.max(1, Math.ceil(d.nm / step));
    brg = d.brg;
    for (let j = 0; j < n; j++) add(a.lat + (b.lat - a.lat) * j / n, a.lon + (b.lon - a.lon) * j / n, brg, k);
  }
  const z = pts[pts.length - 1];
  add(z.lat, z.lon, brg, pts.length - 1);
  return out;
}
const routeKey = (pts) => 'w:' + pts.map((p) => p.lat.toFixed(4) + ',' + p.lon.toFixed(4)).join(';');
const pointOfSail = (twa) => [L('in prua', 'on the nose'), L('bolina', 'close-hauled'), L('traverso', 'beam reach'), L('lasco', 'broad reach'), L('poppa', 'running')][twa < 40 ? 0 : twa < 70 ? 1 : twa < 110 ? 2 : twa < 150 ? 3 : 4];
// Velocità sull'acqua per angolo al vento senza polare: quella media data è al traverso
const simplePolar = (twa) => (twa < 60 ? 0.85 : twa < 120 ? 1 : twa < 160 ? 0.95 : 0.85);
function nearestCell(pd, lat, lon) {
  const k = Math.cos(lat * D2R);
  let best = 0, bd = Infinity;
  pd.samples.forEach((q, i) => { const d = (q.lat - lat) ** 2 + ((q.lon - lon) * k) ** 2; if (d < bd) { bd = d; best = i; } });
  return best;
}
// Previsione in un punto: i tre campioni più vicini pesati con l'inverso del quadrato della distanza
function wxAt(pd, lat, lon, f) {
  const k = Math.cos(lat * D2R), near = [[Infinity, -1], [Infinity, -1], [Infinity, -1]];
  for (let i = 0; i < pd.samples.length; i++) {
    const q = pd.samples[i], d = (q.lat - lat) ** 2 + ((q.lon - lon) * k) ** 2;
    if (d < near[2][0]) { near[2] = [d, i]; near.sort((a, b) => a[0] - b[0]); }
  }
  if (near[0][0] < 1e-12) return cellAt(pd.cells[near[0][1]], f);
  const list = near.filter((n) => n[1] >= 0), tot = list.reduce((a, n) => a + 1 / n[0], 0);
  return blend(list.map((n) => [cellAt(pd.cells[n[1]], f), 1 / n[0] / tot]));
}
const newLeg = (a, b) => {
  const d = distBrg(a.lat, a.lon, b.lat, b.lon);
  return { from: a.name, to: b.name, nm: d.nm, brg: d.brg, start: null, end: null, maxWs: 0, maxG: 0, minTwa: 180, along: 0, hours: 0,
    maxWh: 0, storm: 0, stormT: null, mid: null, beyond: false, warn: [], info: [], sailed: 0, tacks: 0, gybes: 0, motor: 0, stuck: false };
};
function noteWx(leg, s, t, db) {
  if (!s) { leg.beyond = true; return; }
  const ws = windKn(s), from = windFrom(s);
  leg.maxWs = Math.max(leg.maxWs, ws);
  if (s.g != null) leg.maxG = Math.max(leg.maxG, s.g);
  if (ws >= 8) leg.minTwa = Math.min(leg.minTwa, angDiff(from, db.brg));
  if (s.wh != null) leg.maxWh = Math.max(leg.maxWh, s.wh);
  const sl = stormLvl(s);
  if (sl > leg.storm) { leg.storm = sl; leg.stormT = t; }
  if (1 - db.nm / leg.nm <= 0.5 || !leg.mid) leg.mid = { ws, from, g: s.g, twa: angDiff(from, db.brg) };
}
// Passi di tre minuti verso il waypoint; a vela, col waypoint nell'angolo morto (bolina o poppa piena), su un
// bordo finché lo si prende sull'altro o ci si allontana troppo dalla linea diretta. Vento e corrente dove e
// quando è la barca; la corrente la porta sul fondo. o: {stw, sail, beat, corr, polar, eff}
function simulate(pd, pts, dep, o) {
  const stw = o.stw, DT = 0.05;
  const legs = pts.slice(0, -1).map((a, k) => newLeg(a, pts[k + 1]));
  let t = dep;
  const track = [{ t, lat: pts[0].lat, lon: pts[0].lon }];
  legs.forEach((leg, k) => {
    const A = pts[k], B = pts[k + 1];
    const P = { lat: A.lat, lon: A.lon };
    let side = 0, lastHead = null, n = 0;
    leg.start = t;
    while (n++ < 20000) {
      const db = distBrg(P.lat, P.lon, B.lat, B.lon);
      if (db.nm < 0.02) break;
      const f = tIdx(pd, t), s = f == null ? null : cellAt(pd.cells[nearestCell(pd, P.lat, P.lon)], f);
      let head = db.brg, sp = stw, cu = 0, cv = 0, ws = 0, from = 0;
      noteWx(leg, s, t, db);
      if (s) { ws = windKn(s); from = windFrom(s); if (s.cu != null) { cu = s.cu; cv = s.cv; } }
      if (db.nm < 0.3) { if (o.polar && s) sp = Math.max(2, polarSpeed(o.polar, angDiff(from, db.brg), ws) * o.eff); }
      else if (o.sail && s && ws < 5) leg.motor += DT;
      else if (o.sail && s) {
        const ang = o.polar ? bestAngles(o.polar, ws) : { up: o.beat, down: 160 };
        let cone = null;
        for (const c of [{ c: from, half: ang.up }, { c: from + 180, half: 180 - ang.down }]) {
          const rel = sgn180(db.brg - c.c);
          if (Math.abs(rel) < c.half) { cone = c; if (!side) side = rel >= 0 ? 1 : -1; break; }
        }
        if (cone) {
          head = cone.c + side * cone.half;
          const fromA = distBrg(A.lat, A.lon, P.lat, P.lon), xte = fromA.nm * Math.sin((fromA.brg - leg.brg) * D2R);
          if (o.corr > 0 && xte * Math.sign(Math.sin((head - leg.brg) * D2R)) >= o.corr) { side = -side; head = cone.c + side * cone.half; }
        } else side = 0;
        sp = o.polar ? polarSpeed(o.polar, angDiff(from, head), ws) * o.eff : stw * simplePolar(angDiff(from, head));
        if (o.polar && sp < 2) { leg.motor += DT; head = db.brg; sp = stw; side = 0; }
      }
      head = (head + 360) % 360;
      if (lastHead != null && angDiff(head, lastHead) > 50 && o.sail) {
        const up = angDiff(from, head) < 90 || angDiff(from, lastHead) < 90;
        if (up) leg.tacks++; else leg.gybes++;
        track.push({ t, lat: P.lat, lon: P.lon, turn: up ? 'tack' : 'gybe' });
      }
      lastHead = head;
      const vx = sp * Math.sin(head * D2R) + cu, vy = sp * Math.cos(head * D2R) + cv;
      const sog = Math.max(0.3, Math.hypot(vx, vy));
      let dt = DT;
      const direct = head === (db.brg + 360) % 360;
      if (direct && db.nm <= sog * dt) { dt = db.nm / sog; P.lat = B.lat; P.lon = B.lon; }
      else { P.lat += vy * dt / 60; P.lon += vx * dt / (60 * Math.cos(P.lat * D2R)); }
      leg.along += (cu * Math.sin(leg.brg * D2R) + cv * Math.cos(leg.brg * D2R)) * dt; leg.hours += dt;
      leg.sailed += sog * dt;
      t += dt * H;
      if (n % 3 === 0 || P.lat === B.lat) track.push({ t, lat: P.lat, lon: P.lon });
    }
    if (n >= 20000) leg.stuck = true;
    leg.end = t;
    const last = track[track.length - 1];
    if (last.lat !== B.lat || last.lon !== B.lon) track.push({ t, lat: B.lat, lon: B.lon });
  });
  return finishPlan(legs, track, dep, t, o);
}

// ---------- isocrone ----------
// Dalla partenza si provano tutte le prue ogni pochi minuti; di tutti i punti raggiunti si tiene solo il più
// lontano in ogni direzione (l'isocrona) e da quelli parte il passo dopo. Il primo punto che arriva al waypoint
// dà l'arrivo; tornando indietro si ha la strada più veloce. Una virata o strambata costa due minuti. Ogni tratta
// è una ricerca dentro il corridoio permesso: le isocrone non conoscono la terra, la tengono lontana i waypoint.
const TACK_H = 2 / 60;
function boatSpeed(o, s, head, sailable) {
  if (!s || !sailable) return { sp: o.stw, m: true };
  const ws = windKn(s), twa = angDiff(windFrom(s), head);
  if (o.polar) return { sp: polarSpeed(o.polar, twa, ws) * o.eff, m: false };
  return { sp: twa < o.beat ? 0 : o.stw * simplePolar(twa), m: false };
}
const canSail = (o, s) => !!s && windKn(s) >= 5 && (!o.polar || polarSpeed(o.polar, 90, windKn(s)) * o.eff >= 2);
function isoLeg(pd, A, B, t0, o, snaps, coarse) {
  const SECT = coarse ? 3 : 1.5, HEAD_STEP = coarse ? 10 : 5;
  const kx = 60 * Math.cos(A.lat * D2R), bx = (B.lon - A.lon) * kx, by = (B.lat - A.lat) * 60, D = Math.hypot(bx, by);
  const ll = (n) => ({ lat: A.lat + n.y / 60, lon: A.lon + n.x / kx });
  if (D < 0.02) return { path: [{ t: t0, lat: B.lat, lon: B.lon, h: null, m: false }] };
  const ux = bx / D, uy = by / D, brg = (Math.atan2(bx, by) * R2D + 360) % 360;
  const corr = o.corr > 0 ? o.corr : D / 2 + 2;
  const dt = Math.min(0.5, Math.max(0.05, D / Math.max(2, o.stw * 0.6) / 40));
  let front = [{ x: 0, y: 0, t: t0, p: null, h: null, m: false }], lastSnap = t0;
  for (let it = 0; it < 3000 && front.length; it++) {
    if (front[0].t - t0 > 7 * 24 * H) return null;
    let arr = null;
    for (const p of front) {
      const pos = ll(p), f = tIdx(pd, p.t);
      p.s = f == null ? null : wxAt(pd, pos.lat, pos.lon, f);
      p.ok = canSail(o, p.s);
      const dx = bx - p.x, dy = by - p.y, dB = Math.hypot(dx, dy), hB = (Math.atan2(dx, dy) * R2D + 360) % 360;
      let b = boatSpeed(o, p.s, hB, p.ok);
      if (dB < 0.3) b = { sp: Math.max(2, b.sp), m: b.m };
      const cu = p.s && p.s.cu != null ? p.s.cu : 0, cv = p.s && p.s.cu != null ? p.s.cv : 0;
      const vx = b.sp * Math.sin(hB * D2R) + cu, vy = b.sp * Math.cos(hB * D2R) + cv, along = dB ? (vx * dx + vy * dy) / dB : 1;
      if (b.sp > 0 && along > 0.1 && dB <= along * dt) {
        const ta = p.t + dB / along * H;
        if (!arr || ta < arr.t) arr = { x: bx, y: by, t: ta, p, h: hB, m: b.m };
      }
    }
    if (arr) {
      const path = [];
      for (let n = arr; n; n = n.p) { const q = ll(n); path.push({ t: n.t, lat: q.lat, lon: q.lon, h: n.h, m: n.m }); }
      path.reverse();
      path[path.length - 1].lat = B.lat; path[path.length - 1].lon = B.lon;
      return { path };
    }
    const best = new Map();
    for (const p of front) {
      const cu = p.s && p.s.cu != null ? p.s.cu : 0, cv = p.s && p.s.cu != null ? p.s.cv : 0;
      const heads = [];
      for (let h = 0; h < 360; h += HEAD_STEP) heads.push(h);
      if (p.ok) {
        const from = windFrom(p.s), a = o.polar ? bestAngles(o.polar, windKn(p.s)) : { up: o.beat, down: 160 };
        heads.push(from + a.up, from - a.up, from + a.down, from - a.down);
      }
      for (let h of heads) {
        h = (h + 360) % 360;
        const b = boatSpeed(o, p.s, h, p.ok);
        if (b.sp < 0.3) continue;
        let step = dt;
        if (p.h != null && !b.m && !p.m && angDiff(h, p.h) > 50) step -= TACK_H;
        const x = p.x + (b.sp * Math.sin(h * D2R) + cu) * step, y = p.y + (b.sp * Math.cos(h * D2R) + cv) * step;
        const along = x * ux + y * uy, xte = x * uy - y * ux;
        if (Math.abs(xte) > corr || along < -corr || along > D + corr) continue;
        const r = x * x + y * y, sec = Math.round(sgn180(Math.atan2(x, y) * R2D - brg) / SECT), old = best.get(sec);
        if (!old || r > old.r) best.set(sec, { x, y, r, t: p.t + dt * H, p, h, m: b.m, sec });
      }
    }
    front = [...best.values()];
    if (snaps && front.length && front[0].t - lastSnap >= H - 1) {
      lastSnap = front[0].t;
      snaps.push(front.slice().sort((a, b) => a.sec - b.sec).map((n) => { const q = ll(n); return [q.lat, q.lon]; }));
    }
  }
  return null;
}
function simulateIso(pd, pts, dep, o, keepSnaps, coarse) {
  const legs = pts.slice(0, -1).map((a, k) => newLeg(a, pts[k + 1])), snaps = keepSnaps ? [] : null;
  let t = dep;
  const track = [{ t, lat: pts[0].lat, lon: pts[0].lon }];
  for (let k = 0; k < legs.length; k++) {
    const leg = legs[k], B = pts[k + 1], r = isoLeg(pd, pts[k], B, t, o, snaps, coarse);
    if (!r) return null;
    leg.start = t;
    let lastHead = null;
    for (let i = 1; i < r.path.length; i++) {
      const a = r.path[i - 1], b = r.path[i], dt = (b.t - a.t) / H, f = tIdx(pd, a.t);
      const s = f == null ? null : wxAt(pd, a.lat, a.lon, f);
      noteWx(leg, s, a.t, distBrg(a.lat, a.lon, B.lat, B.lon));
      if (s && s.cu != null) leg.along += (s.cu * Math.sin(leg.brg * D2R) + s.cv * Math.cos(leg.brg * D2R)) * dt;
      leg.hours += dt;
      leg.sailed += distBrg(a.lat, a.lon, b.lat, b.lon).nm;
      if (b.m) leg.motor += dt;
      if (lastHead != null && s && !b.m && angDiff(b.h, lastHead) > 50) {
        const from = windFrom(s), up = angDiff(from, b.h) < 90 || angDiff(from, lastHead) < 90;
        if (up) leg.tacks++; else leg.gybes++;
        track.push({ t: a.t, lat: a.lat, lon: a.lon, turn: up ? 'tack' : 'gybe' });
      }
      lastHead = b.m ? null : b.h;
      track.push({ t: b.t, lat: b.lat, lon: b.lon });
    }
    t = r.path[r.path.length - 1].t;
    leg.end = t;
  }
  const res = finishPlan(legs, track, dep, t, o);
  res.iso = true; res.snaps = snaps;
  return res;
}
function finishPlan(legs, track, dep, t, o) {
  let maxWs = 0, maxG = 0, w = 0;
  for (const g of legs) {
    g.along = g.hours ? g.along / g.hours : 0;
    if (g.maxG >= 25 || g.maxWs >= 22) g.warn.push([2, L('Vento forte: ', 'Strong wind: ') + g.maxWs.toFixed(0) + ' kn, ' + L('raffiche ', 'gusts ') + g.maxG.toFixed(0)]);
    else if (g.maxWs >= 16 || g.maxG >= 20) g.warn.push([1, L('Vento fresco: ', 'Fresh wind: ') + g.maxWs.toFixed(0) + ' kn, ' + L('raffiche ', 'gusts ') + g.maxG.toFixed(0)]);
    if (!o.sail && g.minTwa < 40) g.warn.push([1, L('Vento in prua: a vela si bordeggia, ci vuole più tempo', 'Wind on the nose: under sail you tack, it takes longer')]);
    if (o.sail && (g.tacks || g.gybes)) {
      g.info.push((g.tacks ? g.tacks + ' ' + (g.tacks === 1 ? L('virata', 'tack') : L('virate', 'tacks')) : '') + (g.tacks && g.gybes ? ', ' : '') +
        (g.gybes ? g.gybes + ' ' + (g.gybes === 1 ? L('strambata', 'gybe') : L('strambate', 'gybes')) : '') + ' · ' +
        L('percorse ', 'sailed ') + fmtNm(g.sailed) + ' NM (+' + Math.round((g.sailed / g.nm - 1) * 100) + '%)');
    }
    if (o.sail && g.motor >= 0.5) g.warn.push([1, L('Vento debole per ', 'Light wind for ') + fmtDur(g.motor * H) + L(': a motore', ': motoring')]);
    if (g.along <= -0.8) g.warn.push([1, L('Corrente contraria ', 'Foul current ') + dec(-g.along) + ' kn']);
    if (g.storm >= 2) g.warn.push([2, (g.storm === 3 ? L('Temporali forti previsti', 'Strong thunderstorms forecast') : L('Rischio temporali', 'Thunderstorm risk')) + L(' verso le ', ' around ') + fmtHM(g.stormT)]);
    else if (g.storm === 1) g.warn.push([1, L('Aria instabile: possibili rovesci verso le ', 'Unstable air: showers possible around ') + fmtHM(g.stormT)]);
    if (g.maxWh >= 2) g.warn.push([2, L('Mare formato: onda ', 'Rough sea: waves ') + dec(g.maxWh) + ' m']);
    else if (g.maxWh >= 1.25) g.warn.push([1, L('Mare mosso: onda ', 'Moderate sea: waves ') + dec(g.maxWh) + ' m']);
    if (g.beyond) g.warn.push([1, L('Oltre la previsione: dati incompleti', 'Beyond the forecast: data missing')]);
    if (g.stuck) g.warn.push([2, L('La barca non avanza contro vento e corrente', 'The boat makes no headway against wind and current')]);
    g.level = g.warn.reduce((m, x) => Math.max(m, x[0]), 0);
    maxWs = Math.max(maxWs, g.maxWs); maxG = Math.max(maxG, g.maxG); w = Math.max(w, g.level);
  }
  return { dep, end: t, legs, track, maxWs, maxG, level: w, nm: legs.reduce((s, g) => s + g.nm, 0), sailed: legs.reduce((s, g) => s + g.sailed, 0),
    tacks: legs.reduce((s, g) => s + g.tacks, 0), gybes: legs.reduce((s, g) => s + g.gybes, 0) };
}
function planPos(r, t) {
  const tr = r.track;
  if (t <= tr[0].t || t > tr[tr.length - 1].t) return null;
  for (let i = 1; i < tr.length; i++) {
    if (tr[i].t >= t) { const a = tr[i - 1], b = tr[i], k = (t - a.t) / (b.t - a.t || 1); return { lat: a.lat + (b.lat - a.lat) * k, lon: a.lon + (b.lon - a.lon) * k }; }
  }
  return null;
}

// Funzioni di calcolo esportate per le prove automatiche.
export const _test = { simulate, simulateIso, genPolar, parsePolar, formatPolar, polarSpeed, bestAngles, cellAt, stormLvl, samplesOf };

/**
 * Schede Meteo e Pianifica della vista Rotte.
 * env: { map, panel, mapBox, getUd(), routeWps(r), followRoute(id), isShown(kind) }
 */
export function createMeteo(env) {
  const { map, panel, mapBox } = env;
  // Previsione scaricata (Open-Meteo, tenuta dal Raspberry per tutti gli schermi) e file GRIB aperto.
  let omGrid = load('grid'), gribGrid = null, gribInfo = null, grid = omGrid;
  const mx = { src: load('src') === 'grib' ? 'grib' : 'om', layer: load('layer') || null, last: load('last') || 'wind', time: nowHour(), busy: false, tried: 0, err: null, noCur: false };
  const plan = Object.assign({ route: null, dep: null, stw: 5, sail: false, iso: true, beat: 45, corr: 1, useP: true, eff: 90, lwl: 8.5, kind: 'cruiser' }, load('plan') || {});
  plan.show = false; plan.res = null; plan.alts = null; plan.name = '';
  let planData = load('planData');
  let kind = null;           // scheda aperta: 'meteo' | 'plan' | null
  let lastView = null;       // ultima vista della carta (per scaricare l'area giusta)
  let planMsg = '', planBusy = false, altGen = 0, polEdit = false, polMsg = '';

  // Riquadro con i valori nel punto toccato
  const tip = document.createElement('div');
  tip.className = 'mx-tip'; tip.hidden = true;
  mapBox.appendChild(tip);
  tip.addEventListener('click', (e) => { if (e.target.closest('[data-mx="tip-close"]')) tip.hidden = true; });

  const coversLL = (lat, lon, g = grid) => !!g && lat >= g.lats[0] && lat <= g.lats[g.lats.length - 1] && lon >= g.lons[0] && lon <= g.lons[g.lons.length - 1];
  function coversView(v = lastView) {
    if (!v || !v.w) return true;
    const a = v.ll(0, 0), b = v.ll(v.w, v.h);
    return !!grid && coversLL(a.lat, a.lon) && coversLL(b.lat, b.lon);
  }
  function gridAt(lat, lon, f, g = grid) {
    const nla = g.lats.length, nlo = g.lons.length;
    const fy = (lat - g.lats[0]) / (g.lats[nla - 1] - g.lats[0]) * (nla - 1), fx = (lon - g.lons[0]) / (g.lons[nlo - 1] - g.lons[0]) * (nlo - 1);
    if (!(fy >= 0 && fy <= nla - 1 && fx >= 0 && fx <= nlo - 1)) return null;
    const y0 = Math.min(Math.floor(fy), nla - 2), x0 = Math.min(Math.floor(fx), nlo - 2), ky = fy - y0, kx = fx - x0;
    const c = (y, x) => cellAt(g.cells[y * nlo + x], f);
    return blend([[c(y0, x0), (1 - ky) * (1 - kx)], [c(y0, x0 + 1), (1 - ky) * kx], [c(y0 + 1, x0), ky * (1 - kx)], [c(y0 + 1, x0 + 1), ky * kx]]);
  }
  // Previsione per l'area della carta (un terzo in più per lato), se la carta esce dall'area o se ha più di 3 ore
  function ensureGrid(force) {
    const v = lastView;
    if (onGrib() || mx.busy || !v || !v.w) return;
    const fresh = grid && Date.now() - grid.at < 3 * H * 1000 && coversView(v);
    if (!force && (fresh || (mx.err && Date.now() - mx.tried < 60000) || Date.now() - mx.tried < 3000)) return;
    const a = v.ll(-v.w / 3, -v.h / 3), b = v.ll(v.w * 4 / 3, v.h * 4 / 3);
    const area = { s: Math.min(a.lat, b.lat), n: Math.max(a.lat, b.lat), w: Math.min(a.lon, b.lon), e: Math.max(a.lon, b.lon), force: !!force };
    mx.busy = true; mx.tried = Date.now(); mx.err = null; refresh();
    const done = (g) => { omGrid = g; save('grid', g); pick(); mx.busy = false; clampTime(); refresh(); map.redraw(); };
    const fail = (e) => { mx.busy = false; mx.err = String((e && e.message) || e); refresh(); };
    // Prima il Raspberry: scarica e tiene la previsione per tutti gli schermi
    coreJSON('/api/v1/meteo/area', { method: 'POST', body: area }, 60000).then(done, (e) => {
      // Senza core (anteprima) o senza internet sul Raspberry: lo schermo prova da solo
      // e, se ci riesce, lascia la previsione al Raspberry.
      browserGrid(area).then((g) => {
        done(g);
        if (e.core) coreJSON('/api/v1/meteo/grid', { method: 'PUT', body: g }).catch(() => {});
      }, () => fail(e.core ? e : new Error(L('niente internet', 'no internet'))));
    });
  }
  function browserGrid(area) {
    const n = 10, lats = [], lons = [];
    for (let i = 0; i < n; i++) { lats.push(area.s + (area.n - area.s) * i / (n - 1)); lons.push(area.w + (area.e - area.w) * i / (n - 1)); }
    const pts = [];
    for (const la of lats) for (const lo of lons) pts.push({ lat: la, lon: lo });
    return forecast(pts, 4).then((d) => ({ lats: lats.map((x) => Math.round(x * 1000) / 1000), lons: lons.map((x) => Math.round(x * 1000) / 1000), t0: d.t0, nt: d.nt, dt: H, cells: d.cells, at: d.at, src: 'open-meteo' }));
  }
  // Griglia mostrata: il GRIB se scelto e aperto, altrimenti la previsione scaricata
  const onGrib = () => mx.src === 'grib' && !!gribGrid;
  function pick() {
    grid = onGrib() ? gribGrid : omGrid;
    if (onGrib() && mx.layer && mx.layer !== 'wind') mx.layer = 'wind';
  }
  // Allinea lo schermo al Raspberry: previsione più recente scaricata da lui (anche da solo, per la
  // zona della barca) e file GRIB aperto da qualunque schermo.
  let syncing = false;
  function sync() {
    if (syncing) return;
    syncing = true;
    coreJSON('/api/v1/meteo').then(async (st) => {
      let changed = false;
      if (st.grid && (!omGrid || st.grid.at > omGrid.at)) {
        const g = await coreJSON('/api/v1/meteo/grid').catch(() => null);
        if (g) { omGrid = g; save('grid', g); changed = true; }
      }
      if (st.grib && (!gribGrid || gribGrid.at !== st.grib.at)) {
        const g = await coreJSON('/api/v1/meteo/grid?src=grib').catch(() => null);
        if (g) { gribGrid = g; gribInfo = st.grib; changed = true; }
      } else if (!st.grib && gribGrid) { gribGrid = null; gribInfo = null; changed = true; }
      if (changed) { pick(); clampTime(); refresh(); map.redraw(); }
    }).catch(() => {}).finally(() => { syncing = false; });
  }
  sync();
  setInterval(() => { if (mx.layer || kind) sync(); }, 5 * 60 * 1000);
  function openGrib(f) {
    if (f.size > 40 * 1024 * 1024) { mx.gribMsg = L('File troppo grande (al massimo 40 MB)', 'File too large (40 MB at most)'); refresh(); return; }
    mx.gribMsg = L('Leggo il file…', 'Reading the file…'); refresh();
    fetch('/api/v1/meteo/grib?name=' + encodeURIComponent(f.name), { method: 'POST', body: f, signal: AbortSignal.timeout(120000) })
      .then((r) => r.json().then((j) => { if (!r.ok || !j.ok) throw new Error(j.error || 'HTTP ' + r.status); return j; }))
      .then(() => { mx.gribMsg = ''; mx.src = 'grib'; save('src', 'grib'); gribGrid = null; sync(); }, (e) => { mx.gribMsg = L('File non letto: ', 'File not read: ') + e.message; refresh(); });
  }
  function dropGrib() {
    coreJSON('/api/v1/meteo/grib', { method: 'DELETE' }).catch(() => {}).finally(() => { gribGrid = null; gribInfo = null; mx.src = 'om'; save('src', 'om'); pick(); refresh(); map.redraw(); });
  }
  function clampTime() {
    if (!grid) return;
    const lo = Math.max(grid.t0, nowHour() - H), hi = grid.t0 + (grid.nt - 1) * (grid.dt || H);
    mx.time = Math.max(lo, Math.min(hi, mx.time));
  }
  function setLayer(k) {
    mx.layer = k; save('layer', k);
    if (k) { mx.last = k; save('last', k); clampTime(); ensureGrid(k === 'storm' && !!grid && !grid.cells[0].wc); }
    tip.hidden = true;
    refresh(); map.redraw();
  }

  // ---------- disegno sulla carta (chiamato da map.js dopo carta, rotte e barche) ----------
  function overlay(c, v) {
    lastView = v;
    if (plan.show && plan.res) drawPlan(c, v);
    if (!mx.layer) return;
    if (!grid || !coversView(v)) ensureGrid(false);
    if (!grid) return;
    const f = tIdx(grid, mx.time);
    if (f == null) return;
    if (mx.layer === 'storm') { drawStorms(c, v, f); return; }
    const step = 72;
    let seen = 0, cur = 0;
    for (let y = step / 2; y < v.h; y += step) {
      for (let x = step / 2; x < v.w; x += step) {
        const p = v.ll(x, y), s = gridAt(p.lat, p.lon, f);
        if (!s) continue;
        seen++;
        if (mx.layer === 'wind') barb(c, x, y, windFrom(s), windKn(s));
        else if (s.cu != null) { cur++; if (curKn(s) >= 0.01) arrow(c, x, y, curTo(s), curKn(s)); }
      }
    }
    const none = mx.layer === 'current' && seen > 0 && cur === 0;
    if (none !== mx.noCur) { mx.noCur = none; setTimeout(refresh, 0); }
  }
  // Pioggia in blu, aria instabile in giallo, temporali in arancio e rosso, un fulmine dove è previsto
  const off = document.createElement('canvas');
  function drawStorms(c, v, f) {
    const step = 12, nw = Math.ceil(v.w / step) + 1, nh = Math.ceil(v.h / step) + 1;
    off.width = nw; off.height = nh;
    const o = off.getContext('2d'), img = o.createImageData(nw, nh), d = img.data;
    const RGBA = [[253, 216, 53, 0.42], [251, 140, 0, 0.5], [229, 57, 53, 0.58]];
    for (let j = 0; j < nh; j++) {
      for (let i = 0; i < nw; i++) {
        const p = v.ll(i * step, j * step), s = gridAt(p.lat, p.lon, f);
        if (!s) continue;
        const l = stormLvl(s), pr = s.pr || 0;
        const col = l ? RGBA[l - 1] : pr >= 2 ? [33, 150, 243, 0.38] : pr >= 0.3 ? [33, 150, 243, 0.22] : null;
        if (!col) continue;
        const k = (j * nw + i) * 4;
        d[k] = col[0]; d[k + 1] = col[1]; d[k + 2] = col[2]; d[k + 3] = Math.round(col[3] * 255);
      }
    }
    o.putImageData(img, 0, 0);
    c.save(); c.imageSmoothingEnabled = true; c.imageSmoothingQuality = 'high';
    c.drawImage(off, 0, 0, nw, nh, 0, 0, nw * step, nh * step);
    c.restore();
    c.font = '20px system-ui, sans-serif'; c.textAlign = 'center'; c.textBaseline = 'middle';
    for (let y = 36; y < v.h; y += 72) {
      for (let x = 36; x < v.w; x += 72) {
        const p = v.ll(x, y), l = stormLvl(gridAt(p.lat, p.lon, f));
        if (l < 2) continue;
        c.lineWidth = 3; c.strokeStyle = 'rgba(255,255,255,.9)'; c.strokeText('⚡', x, y); c.fillStyle = l === 3 ? '#b71c1c' : '#e65100'; c.fillText('⚡', x, y);
      }
    }
    c.textBaseline = 'alphabetic'; c.textAlign = 'start';
  }
  function drawPlan(c, v) {
    const r = plan.res, pts = r.track.map((q) => v.px(q.lat, q.lon));
    c.save(); c.lineJoin = 'round'; c.lineCap = 'round';
    if (r.snaps) {
      c.strokeStyle = 'rgba(21,101,192,.5)'; c.lineWidth = 1.5;
      for (const line of r.snaps) { c.beginPath(); line.forEach((q, i) => { const [x, y] = v.px(q[0], q[1]); i ? c.lineTo(x, y) : c.moveTo(x, y); }); c.stroke(); }
    }
    c.beginPath(); pts.forEach((p, i) => (i ? c.lineTo(p[0], p[1]) : c.moveTo(p[0], p[1])));
    c.strokeStyle = 'rgba(255,255,255,.9)'; c.lineWidth = 6; c.stroke();
    c.setLineDash([10, 7]); c.strokeStyle = '#ff8f00'; c.lineWidth = 3; c.stroke(); c.setLineDash([]);
    for (const q of r.track) {
      if (!q.turn) continue;
      const [x, y] = v.px(q.lat, q.lon);
      c.beginPath(); c.arc(x, y, 4, 0, 7); c.fillStyle = '#fff'; c.fill(); c.lineWidth = 2; c.strokeStyle = q.turn === 'tack' ? '#ff8f00' : '#00838f'; c.stroke();
    }
    c.font = '600 12px system-ui, sans-serif'; c.textAlign = 'left';
    const times = [r.dep].concat(r.legs.map((g) => g.end));
    (r.wps || []).forEach((p, i) => {
      if (times[i] == null) return;
      const [x, y] = v.px(p.lat, p.lon), s = fmtHM(times[i]);
      c.lineWidth = 3; c.strokeStyle = 'rgba(255,255,255,.95)'; c.strokeText(s, x + 13, y + 16); c.fillStyle = '#b35c00'; c.fillText(s, x + 13, y + 16);
    });
    const at = planPos(r, mx.time);
    if (at) { const [x, y] = v.px(at.lat, at.lon); c.fillStyle = '#ff8f00'; c.strokeStyle = '#fff'; c.lineWidth = 3; c.beginPath(); c.arc(x, y, 8, 0, 7); c.fill(); c.stroke(); }
    c.restore();
  }

  // Tocco sul mare con uno strato acceso: vento, corrente e onde in quel punto
  function tap(ll) {
    if (!mx.layer || !grid) return false;
    const f = tIdx(grid, mx.time), s = f == null ? null : gridAt(ll.lat, ll.lon, f);
    if (!s) return false;
    const lines = [`${L('Vento', 'Wind')} <b>${windKn(s).toFixed(0)} kn</b> ${L('da', 'from')} ${card8(windFrom(s))} (${pad3(windFrom(s))}°)${s.g != null ? ` · ${L('raffiche', 'gusts')} ${s.g.toFixed(0)} kn` : ''}`];
    if (s.cu != null) lines.push(`${L('Corrente', 'Current')} ${dec(curKn(s))} kn ${L('verso', 'towards')} ${card8(curTo(s))} (${pad3(curTo(s))}°)`);
    if (s.wh != null) lines.push(`${L('Onda', 'Waves')} ${dec(s.wh)} m`);
    if (s.ps != null) lines.push(`${L('Pressione', 'Pressure')} ${Math.round(s.ps)} hPa`);
    const sl = stormLvl(s);
    if (sl || (s.pr || 0) >= 0.1 || s.cape != null) lines.push((sl ? `<b class="${sl > 1 ? 'mx-bad' : 'mx-warn'}">${stormTxt(sl)}</b> · ` : '') + `${L('pioggia', 'rain')} ${dec(s.pr || 0)} mm/h${s.cape != null ? ` · CAPE ${Math.round(s.cape)} J/kg` : ''}`);
    tip.innerHTML = `<div class="mx-tip-head"><b>${esc(fmtWhen(mx.time))}</b><button class="set-btn" data-mx="tip-close">×</button></div>${lines.map((x) => `<div>${x}</div>`).join('')}
      <div class="rt-hint">${ll.lat.toFixed(4)}, ${ll.lon.toFixed(4)} · ${onGrib() ? 'GRIB ' + gribName() : `${L('previsione Open-Meteo del', 'Open-Meteo forecast of')} ${esc(fmtAge(grid.at))}`}</div>`;
    tip.hidden = false;
    return true;
  }

  // ---------- barra del tempo (comune alle due schede) ----------
  const timeRange = () => {
    // con il piano sulla carta la barra va dalla partenza all'arrivo (un'ora prima e dopo)
    if (plan.show && plan.res) return [Math.floor(plan.res.dep / H) * H - H, Math.ceil(plan.res.end / H) * H + H];
    return grid ? [Math.max(grid.t0, nowHour() - H), grid.t0 + (grid.nt - 1) * (grid.dt || H)] : null;
  };
  // Passo della barra: un'ora, o quello del file GRIB (spesso 3 ore)
  const tStep = () => (plan.show && plan.res ? H : (grid && grid.dt) || H);
  function timeBar() {
    const rg = timeRange();
    if (!rg) return '';
    return `<div class="mx-time"><button class="set-btn" data-mx="prev">◀</button><b class="mx-when">${esc(fmtWhen(mx.time))}</b><button class="set-btn" data-mx="next">▶</button></div>
      <input type="range" class="mx-slide" min="${rg[0]}" max="${rg[1]}" step="${tStep()}" value="${mx.time}">`;
  }
  function planOnMapNote() {
    if (!(plan.show && plan.res)) return '';
    const r = plan.res, pos = mx.time >= r.dep && mx.time <= r.end;
    return `<div class="mx-plan-note"><span>${L('Piano', 'Plan')}: ${esc(plan.name)} · ${pos ? L('barca alla posizione stimata', 'boat at the estimated position') : mx.time < r.dep ? L('prima della partenza', 'before departure') : L('arrivata', 'arrived')}</span>
      <button class="set-btn" data-mx="plan-off">${L('Togli dalla carta', 'Remove from chart')}</button></div>`;
  }
  function legend() {
    if (mx.layer === 'storm') return [['rgba(33,150,243,.5)', L('pioggia', 'rain')], [stormCol[1], L('instabile', 'unstable')], [stormCol[2], L('temporale', 'storm')], [stormCol[3], L('forte', 'strong')]]
      .map((x) => `<span><i style="background:${x[0]}"></i>${x[1]}</span>`).join('');
    if (mx.layer === 'current') return [[0.2, '< 0,3'], [0.4, '0,3-0,6'], [0.8, '0,6-1'], [1.2, '> 1']].map((x) => `<span><i style="background:${curCol(x[0])}"></i>${lang === 'en' ? x[1].replace(/,/g, '.') : x[1]}</span>`).join('') + '<span>kn</span>';
    if (mx.layer === 'wind') return [[5, '< 8'], [10, '8-14'], [16, '14-20'], [22, '20-27'], [30, '> 27']].map((x) => `<span><i style="background:${windCol(x[0])}"></i>${x[1]}</span>`).join('') + '<span>kn</span>';
    return '';
  }
  const gribName = () => esc((gribInfo && gribInfo.name) || (gribGrid && gribGrid.name) || 'GRIB') + (gribGrid && gribGrid.model ? ' · ' + esc(gribGrid.model) : '');
  function statusNote() {
    if (onGrib() && grid) {
      const end = grid.t0 + (grid.nt - 1) * (grid.dt || H), past = end * 1000 < Date.now();
      return `GRIB ${gribName()} · ${L('fino a', 'until')} ${esc(fmtWhen(end))}${past ? ` <b class="mx-warn">(${L('scaduto', 'expired')})</b>` : ''}${!coversView() ? ' · ' + L('la carta esce dall\'area del file', 'the chart goes beyond the file area') : ''}`;
    }
    if (mx.layer === 'current' && mx.noCur && !mx.busy) return L('Nessun dato di corrente per quest\'area: tocca Aggiorna per riscaricare', 'No current data for this area: tap Refresh to download again');
    if (mx.busy) return L('Scarico le previsioni…', 'Downloading the forecast…');
    if (mx.err) return grid ? `<b class="mx-warn">${L('Senza internet', 'No internet')}</b>: ${L('previsioni del', 'forecast of')} ${esc(fmtAge(grid.at))}` : `<b class="mx-warn">${L('Nessuna previsione: serve internet sul Raspberry o su questo schermo', 'No forecast yet: internet needed on the Raspberry or on this screen')}</b>`;
    if (!grid) return mx.layer ? '' : L('Scegli Vento, Corrente o Temporali per scaricare le previsioni dell\'area della carta.', 'Choose Wind, Current or Storms to download the forecast for the chart area.');
    const old = ageH(grid.at) >= 6 ? ` <b class="mx-warn">(${L('vecchie di', 'old:')} ${Math.round(ageH(grid.at))} h)</b>` : '';
    if (!coversView()) return L('Parte della carta è fuori dall\'area scaricata: tocca Aggiorna', 'Part of the chart is outside the downloaded area: tap Refresh');
    return `Open-Meteo · ${esc(fmtAge(grid.at))}${old}`;
  }

  // ---------- scheda Meteo ----------
  function sourceRow() {
    if (!gribGrid) return '';
    const b = (k, t) => `<button data-mx="src" data-k="${k}" class="${(onGrib() ? 'grib' : 'om') === k ? 'on' : ''}">${t}</button>`;
    return `<div class="seg mx-src">${b('om', L('Previsione scaricata', 'Downloaded forecast'))}${b('grib', L('File GRIB', 'GRIB file'))}</div>`;
  }
  function renderMeteo() {
    const b = (k, t) => `<button data-mx="layer" data-k="${k}" class="${mx.layer === k ? 'on' : ''}">${t}</button>`;
    return `<div class="rt-card"><div class="rt-title">${L('Meteo sulla carta', 'Weather on the chart')}</div>
      ${sourceRow()}
      <div class="seg mx-layers">${b('wind', L('Vento', 'Wind'))}${onGrib() ? '' : b('current', L('Corrente', 'Current')) + b('storm', L('Temporali', 'Storms'))}${b('', L('Spento', 'Off'))}</div>
      ${mx.layer ? timeBar() + `<div class="mx-leg">${legend()}</div>` : ''}
      ${planOnMapNote()}
      <div class="mx-note"><span>${statusNote()}</span>${mx.layer && !onGrib() ? `<button class="set-btn" data-mx="refresh" ${mx.busy ? 'disabled' : ''}>${L('Aggiorna', 'Refresh')}</button>` : ''}</div>
      <div class="rt-hint">${L('Tocca il mare sulla carta per vento, corrente e onda in quel punto. Il Raspberry scarica da solo le previsioni della zona della barca quando ha internet e le tiene per tutti gli schermi: senza internet si vedono le ultime, con la loro data.', 'Tap the sea on the chart for wind, current and waves at that point. The Raspberry downloads the forecast for the boat\'s area by itself when it has internet and keeps it for every screen: with no internet the last one is shown, with its date.')}</div></div>
      <div class="rt-card"><div class="rt-title">${L('File GRIB', 'GRIB file')}</div>
      <div class="rt-btns"><label class="set-btn mx-file">${L('Apri file GRIB', 'Open GRIB file')}<input type="file" data-mx="grib-file" hidden></label>
      ${gribGrid ? `<button class="set-btn" data-mx="grib-drop">${L('Togli il file', 'Remove the file')}</button>` : ''}</div>
      <div class="rt-hint">${esc(mx.gribMsg || '') || (gribGrid ? `${gribName()} · ${L('aperto il', 'opened on')} ${esc(fmtAge(gribGrid.at))}` : L('Per esempio da Saildocs, XyGrib, Windy o PredictWind (GRIB1 o GRIB2, vento a 10 m). Si apre su tutti gli schermi.', 'For example from Saildocs, XyGrib, Windy or PredictWind (GRIB1 or GRIB2, 10 m wind). It opens on every screen.'))}</div></div>
      <div class="rt-hint">${L('Previsioni Open-Meteo: un aiuto, non sostituiscono bollettini e carte ufficiali.', 'Open-Meteo forecasts: an aid, they do not replace official bulletins and charts.')}</div>`;
  }

  // ---------- scheda Pianifica ----------
  const localInput = (t) => { const d = new Date(t * 1000 - new Date(t * 1000).getTimezoneOffset() * 60000); return d.toISOString().slice(0, 16); };
  const savePlan = () => save('plan', { route: plan.route, dep: plan.dep, stw: plan.stw, sail: plan.sail, iso: plan.iso, beat: plan.beat, corr: plan.corr, useP: plan.useP, eff: plan.eff, lwl: plan.lwl, kind: plan.kind });
  // La polare della barca sta nel core (Setup → Barca), uguale su tutti gli schermi; senza core resta
  // quella di questo schermo, come prima.
  let corePol = null;
  const loadCorePolar = () => fetchCorePolar().then((p) => {
    const was = corePol && corePol.polar.key;
    corePol = p;
    if ((p && p.polar.key) !== was) { angleMemo.clear(); if (plan.res) compute(false); refresh(); }
  });
  loadCorePolar();
  function getPolar() {
    if (corePol) return corePol.polar;
    let txt = load('polar');
    if (!txt) { txt = formatPolar(genPolar(plan.lwl, plan.kind)); save('polar', txt); }
    try { const p = parsePolar(txt); p.key = txt.length + ':' + txt.slice(-40); return p; } catch { return null; }
  }
  const routesOk = () => env.getUd().routes.filter((r) => env.routeWps(r).length >= 2);
  function polarSummary() {
    const p = getPolar();
    if (!p) return `<div class="mx-warn">${L('Polare non valida: aprila e correggila', 'Polar not valid: open and fix it')}</div>`;
    const a = bestAngles(p, 12), b = bestAngles(p, 6);
    return `<div class="rt-hint">${L('Con 12 nodi: bolina', 'At 12 knots: upwind')} ${a.up}° ${L('a', 'at')} ${dec(polarSpeed(p, a.up, 12))} kn, ${L('traverso', 'beam reach')} ${dec(polarSpeed(p, 90, 12))} kn, ${L('poppa', 'downwind')} ${a.down}°. ${L('Con 6 nodi: bolina', 'At 6 knots: upwind')} ${b.up}°, ${L('traverso', 'beam reach')} ${dec(polarSpeed(p, 90, 6))} kn.</div>`;
  }
  function polarEditor() {
    const p = getPolar();
    if (corePol) {
      const from = corePol.origin === 'file' ? L('tabella', 'table') + (corePol.name ? ' ' + esc(corePol.name) : '')
        : L('stima per', 'estimate for') + ' ' + dec(corePol.lwl) + ' m ' + L('al galleggiamento', 'waterline');
      return `<div class="rt-card mx-pol"><div class="rt-title">${L('Polare della barca', "The boat's polar")}</div>
      <canvas class="mx-polcv"></canvas>
      <div class="rt-hint">${L('È la polare della barca, la stessa su tutti gli schermi', "It is the boat's polar, the same on every screen")} (${from}). ${L('Si cambia in Setup → Barca.', 'Change it in Setup → Boat.')}</div>
      <div class="rt-btns"><a class="set-btn" href="setup.html#boat">${L('Apri il Setup', 'Open Setup')}</a><button class="set-btn" data-mx="pol-close">${L('Chiudi', 'Close')}</button></div></div>`;
    }
    const opt = (k, t) => `<option value="${k}" ${plan.kind === k ? 'selected' : ''}>${t}</option>`;
    return `<div class="rt-card mx-pol"><div class="rt-title">${L('Polare della barca', "The boat's polar")}</div>
      ${p ? '<canvas class="mx-polcv"></canvas>' : ''}
      <div class="mx-row"><label>${L('Galleggiamento (m)', 'Waterline (m)')}<input class="set-input mx-in" inputmode="decimal" data-pl="lwl" value="${dec(plan.lwl)}"></label>
      <label>${L('Tipo di barca', 'Kind of boat')}<select class="rt-select" data-pl="kind">${opt('light', L('Crociera veloce', 'Fast cruiser'))}${opt('cruiser', L('Crociera', 'Cruiser'))}${opt('heavy', L('Crociera pesante', 'Heavy cruiser'))}</select></label></div>
      <div class="rt-btns"><button class="set-btn" data-mx="pol-gen">${L('Genera', 'Make')}</button>
      <label class="set-btn mx-file">${L('Importa file (.pol, .csv, .txt)', 'Import file (.pol, .csv, .txt)')}<input type="file" data-mx="pol-file" hidden></label></div>
      <textarea class="mx-poltxt" spellcheck="false" data-i18n-skip>${esc(load('polar') || '')}</textarea>
      <div class="rt-btns"><button class="set-btn primary" data-mx="pol-save">${L('Salva la tabella', 'Save the table')}</button><button class="set-btn" data-mx="pol-close">${L('Chiudi', 'Close')}</button></div>
      <div class="rt-hint mx-polmsg">${esc(polMsg) || L('La polare generata è una stima per una barca da crociera: se hai la polare del cantiere o ORC della tua barca importala. Formato: prima riga TWA\\TWS e le velocità del vento, poi una riga per angolo; separatori ; tab o spazi.', 'The generated polar is an estimate for a cruising boat: if you have the builder or ORC polar of your boat, import it. Format: first row TWA\\TWS and the wind speeds, then a row per angle; separators ; tab or spaces.')}</div></div>`;
  }
  function renderPlan() {
    const ud = env.getUd(), routes = routesOk();
    if (!routes.find((r) => r.id === plan.route)) plan.route = routes.length ? routes[0].id : null;
    if (!plan.dep || plan.dep < nowHour() - 6 * H) plan.dep = nowHour() + H;
    let h = `<div class="rt-card"><div class="rt-title">${L('Pianifica la traversata', 'Plan the passage')}</div>`;
    if (!routes.length) return h + `<div class="rt-sub">${L('Prima crea una rotta con almeno due waypoint, nella scheda Rotte.', 'First make a route with at least two waypoints, in the Routes tab.')}</div></div>`;
    const sel = (k, list) => `<select class="rt-select" data-pl="${k}">${list.map(([v, t]) => `<option value="${v}" ${String(plan[k]) === String(v) ? 'selected' : ''}>${t}</option>`).join('')}</select>`;
    h += `<div class="mx-form">
      <label>${L('Rotta', 'Route')}<select class="rt-select" data-pl="route">${routes.map((r) => `<option value="${r.id}" ${r.id === plan.route ? 'selected' : ''}>${esc(r.name)} (${fmtNm(pathNm(env.routeWps(r)))} NM)</option>`).join('')}</select></label>
      <label>${L('Partenza', 'Departure')}<input type="datetime-local" class="set-input mx-in" data-pl="dep" value="${localInput(plan.dep)}"></label>
      <label>${plan.sail && plan.useP ? L('Velocità a motore (nodi)', 'Speed under engine (knots)') : L('Velocità media sull\'acqua (nodi)', 'Average speed through the water (knots)')}<input class="set-input mx-in" inputmode="decimal" data-pl="stw" value="${dec(plan.stw)}"></label>
      <label class="rt-radio"><input type="checkbox" data-pl="sail" ${plan.sail ? 'checked' : ''}> ${L('A vela: simula i bordi', 'Under sail: simulate tacking')}</label>`;
    if (plan.sail) {
      h += `<label>${L('Come scegliere i bordi', 'How to choose the tacks')}${sel('iso', [[true, L('Isocrone: la strada più veloce col vento previsto', 'Isochrones: the fastest way with the forecast wind')], [false, L('Bordi semplici sulle lay-line', 'Simple tacks on the laylines')]])}</label>
        <label>${L('Velocità a vela', 'Speed under sail')}${sel('useP', [[true, L('Dalla polare della barca', "From the boat's polar")], [false, L('Velocità media fissa', 'Fixed average speed')]])}</label>`;
      h += plan.useP ? `${polarSummary()}<label>${L('Rendimento rispetto alla polare (%)', 'Efficiency against the polar (%)')}<input class="set-input mx-in" inputmode="numeric" data-pl="eff" value="${plan.eff}"></label>
          <div class="rt-btns"><button class="set-btn" data-mx="pol-edit">${corePol ? L('Polare della barca: vedi', "Boat's polar: view") : L('Polare: vedi, modifica, importa', 'Polar: view, edit, import')}</button></div>`
        : `<label>${L('Angolo di bolina dal vento (gradi)', 'Beating angle to the wind (degrees)')}<input class="set-input mx-in" inputmode="numeric" data-pl="beat" value="${plan.beat}"></label>`;
      h += `<label>${L('Allontanamento massimo dalla rotta diretta (miglia, 0 = nessun limite)', 'Furthest off the direct line (miles, 0 = no limit)')}<input class="set-input mx-in" inputmode="decimal" data-pl="corr" value="${dec(plan.corr)}"></label>
        <div class="rt-hint">${plan.iso ? L('Le isocrone provano tutte le prue ogni pochi minuti, con vento e corrente di quel posto e di quell\'ora, e tengono la strada che arriva prima. Ogni virata conta due minuti. Non conoscono la terra: tieni i waypoint al largo di coste e isole. Con poco vento si va a motore.', 'The isochrones try every heading every few minutes, with the wind and current of that place and hour, and keep the way that arrives first. Each tack counts two minutes. They do not know the land: keep the waypoints off coasts and islands. In light wind it motors.')
    : L('Col vento in prua la barca bordeggia: vira quando può prendere il waypoint sull\'altro bordo o quando si allontana troppo dalla rotta. Con poco vento si va a motore.', 'With the wind on the nose the boat tacks: when it can fetch the waypoint on the other tack, or when it gets too far off the route. In light wind it motors.')}</div>`;
    }
    h += `</div><div class="rt-btns"><button class="set-btn primary" data-mx="compute" ${planBusy ? 'disabled' : ''}>${L('Calcola', 'Compute')}</button></div>
      <div class="rt-hint">${planBusy ? L('Scarico le previsioni…', 'Downloading the forecast…') : planMsg || L('Vento, corrente e onde da Open-Meteo lungo la rotta. La corrente cambia la velocità sul fondo e quindi gli orari.', 'Wind, current and waves from Open-Meteo along the route. The current changes the speed over ground, and so the times.')}</div></div>`;
    if (plan.sail && plan.useP && polEdit) h += polarEditor();
    h += renderResult(ud);
    h += `<div class="rt-hint">${L('Stima dalle previsioni: non sostituisce bollettini, carte ufficiali e il giudizio del comandante.', 'An estimate from forecasts: it does not replace official bulletins, charts and the skipper\'s judgement.')}</div>`;
    return h;
  }
  function renderResult(ud) {
    const r = plan.res;
    if (!r || plan.routeId !== plan.route) return '';
    const lv = (g) => (g.level ? ` mx-w${g.level}` : '');
    const turns = (a) => (a.tacks ? `, ${a.tacks} ${a.tacks === 1 ? L('virata', 'tack') : L('virate', 'tacks')}` : '') + (a.gybes ? `, ${a.gybes} ${a.gybes === 1 ? L('strambata', 'gybe') : L('strambate', 'gybes')}` : '');
    let h = `<div class="rt-card${lv(r)}"><div class="rt-title" data-i18n-skip>${esc(plan.name)}</div>
      <div class="mx-kv"><span>${L('Distanza', 'Distance')}</span><span>${fmtNm(r.nm)} NM</span>
      <span>${L('Partenza', 'Departure')}</span><span>${esc(fmtWhen(r.dep))}</span>
      <span>${L('Arrivo stimato', 'Estimated arrival')}</span><span><b>${esc(fmtWhen(r.end))}</b></span>
      ${plan.sail && (r.tacks || r.gybes) ? `<span>${L('Percorse', 'Sailed')}</span><span>${fmtNm(r.sailed)} NM${turns(r)}</span>` : ''}
      <span>${L('Durata', 'Time')}</span><span>${fmtDur(r.end - r.dep)} · ${L('media', 'average')} ${dec(r.sailed / ((r.end - r.dep) / H || 1))} kn</span>
      <span>${L('Vento massimo', 'Strongest wind')}</span><span>${r.maxWs.toFixed(0)} kn, ${L('raffiche', 'gusts')} ${r.maxG.toFixed(0)} kn</span>
      ${r.iso ? `<span>${L('Bordi', 'Tacks')}</span><span>${L('dalle isocrone', 'from the isochrones')}</span>` : ''}</div>
      ${r.isoFail ? `<div class="mx-warn">⚠ ${L('Le isocrone non trovano una strada entro l\'allontanamento massimo: bordi semplici', 'The isochrones find no way within the furthest distance off the line: simple tacks')}</div>` : ''}
      ${plan.show ? timeBar() + planOnMapNote() : ''}
      <div class="rt-btns"><button class="set-btn primary" data-mx="plan-map">${L('Mostra sulla carta', 'Show on the chart')}</button>
      <button class="set-btn" data-mx="plan-follow" ${ud.route === plan.route ? 'disabled' : ''}>${ud.route === plan.route ? L('Rotta già seguita', 'Route being followed') : L('Segui la rotta', 'Follow the route')}</button></div></div>`;
    r.legs.forEach((g, i) => {
      const m = g.mid;
      h += `<div class="rt-card${lv(g)}"><div class="rt-title">${i + 1}. <bdi data-i18n-skip>${esc(g.from)}</bdi> → <bdi data-i18n-skip>${esc(g.to)}</bdi></div>
        <div class="rt-sub">${fmtNm(g.nm)} NM · ${L('rotta', 'course')} ${pad3(g.brg)}° · ${esc(fmtHM(g.start))} → ${esc(fmtHM(g.end))}</div>
        ${m ? `<div class="rt-sub">${L('Vento', 'Wind')} ${m.ws.toFixed(0)} kn ${L('da', 'from')} ${card8(m.from)} (${pad3(m.from)}°)${m.g != null ? `, ${L('raffiche', 'gusts')} ${m.g.toFixed(0)}` : ''} · ${pointOfSail(m.twa)}${g.maxWs > m.ws + 3 ? ` · ${L('fino a', 'up to')} ${g.maxWs.toFixed(0)} kn` : ''}</div>` : ''}
        ${Math.abs(g.along) >= 0.1 ? `<div class="rt-sub">${L('Corrente', 'Current')} ${dec(Math.abs(g.along))} kn ${g.along > 0 ? L('a favore', 'with you') : L('contro', 'against')}</div>` : ''}
        ${g.maxWh ? `<div class="rt-sub">${L('Onda fino a', 'Waves up to')} ${dec(g.maxWh)} m</div>` : ''}
        ${g.info.map((x) => `<div class="rt-sub">${esc(x)}</div>`).join('')}
        ${g.warn.map((w) => `<div class="mx-w mx-w${w[0]}">⚠ ${esc(w[1])}</div>`).join('')}</div>`;
    });
    if (plan.alts) {
      h += `<div class="rt-card"><div class="rt-title">${L('Altri orari di partenza', 'Other departure times')}</div>
        ${plan.alts.map((a) => `<button class="mx-alt${a.off === 0 ? ' on' : ''}" data-mx="alt" data-off="${a.off}"><span>${a.off ? `+${a.off} h · ` : ''}${esc(fmtWhen(a.dep))} → ${esc(fmtHM(a.end))}<br>${L('vento max', 'max wind')} ${a.maxWs.toFixed(0)} kn, ${L('raffiche', 'gusts')} ${a.maxG.toFixed(0)} · ${fmtDur(a.end - a.dep)}</span>${a.level ? `<b class="mx-w${a.level}">⚠</b>` : ''}</button>`).join('')}
        <div class="rt-hint">${L('Tocca un orario per sceglierlo come partenza.', 'Tap a time to make it the departure.')}</div></div>`;
    }
    return h;
  }
  function compute(download) {
    const ud = env.getUd(), r = ud.routes.find((x) => x.id === plan.route);
    if (!r) return;
    const pts = env.routeWps(r);
    if (pts.length < 2) return;
    const key = routeKey(pts);
    savePlan();
    const run = () => {
      plan.name = r.name; plan.routeId = r.id;
      const o = { stw: plan.stw, sail: plan.sail, beat: plan.beat, corr: plan.corr, polar: plan.sail && plan.useP ? getPolar() : null, eff: plan.eff / 100 };
      const one = (d, main) => {
        if (!(plan.sail && plan.iso)) return simulate(planData, pts, d, o);
        const x = simulateIso(planData, pts, d, o, main, !main);
        return x || Object.assign(simulate(planData, pts, d, o), { isoFail: true });
      };
      plan.res = Object.assign(one(plan.dep, true), { wps: pts });
      plan.alts = [Object.assign({}, plan.res, { off: 0 })];
      refresh(); map.redraw();
      // Gli altri orari di partenza uno alla volta, per non bloccare lo schermo
      const gen = ++altGen, dep = plan.dep, offs = [3, 6, 12, 24, 48];
      const next = (i) => {
        if (gen !== altGen || i >= offs.length) return;
        plan.alts.push(Object.assign(one(dep + offs[i] * H, false), { off: offs[i] }));
        refresh();
        setTimeout(() => next(i + 1), 0);
      };
      setTimeout(() => next(0), 0);
    };
    const samples = samplesOf(pts);
    const from = (d) => (d.src === 'grib' ? `${L('Vento dal file GRIB', 'Wind from the GRIB file')} ${esc(d.name || '')}` : `${L('Previsioni del', 'Forecast of')} ${fmtAge(d.at)}`);
    const use = (d, msg) => { planData = d; save('planData', d); planBusy = false; planMsg = msg || from(d); run(); };
    // Col file GRIB scelto nella scheda Meteo si pianifica con quello, se copre la rotta
    if (onGrib()) {
      const d = planFromGrid(gribGrid, samples, key);
      if (d) { use(d); return; }
    }
    const have = planData && planData.key === key && planData.src !== 'grib' && !!planData.cells?.[0]?.wc;
    // Una previsione di meno di tre ore per la stessa rotta si riusa senza scaricare
    if (have && (!download || Date.now() - planData.at < 3 * H * 1000)) { planMsg = from(planData); run(); return; }
    if (!download && !have) return;
    planBusy = true; refresh();
    const body = { key, days: 7, pts: samples.map((s) => ({ lat: s.lat, lon: s.lon, leg: s.leg })) };
    // Prima il Raspberry (la tiene per tutti gli schermi), poi lo schermo da solo
    coreJSON('/api/v1/meteo/points', { method: 'POST', body }, 120000)
      .catch((e) => forecast(samples, 7).then((d) => {
        const v = Object.assign(d, { key, dt: H, samples: body.pts, src: 'open-meteo' });
        if (e.core) coreJSON('/api/v1/meteo/points', { method: 'PUT', body: v }).catch(() => {});
        return v;
      }))
      .then((d) => use(d), async () => {
        // Senza internet: quella del Raspberry per questa rotta, quella dello schermo, o la griglia
        const kept = await coreJSON('/api/v1/meteo/points').catch(() => null);
        const old = [kept, have ? planData : null].filter((x) => x && x.key === key).sort((a, b) => b.at - a.at)[0];
        if (old) { use(old, `${L('Senza internet: uso le previsioni del', 'No internet: using the forecast of')} ${fmtAge(old.at)}`); return; }
        const g = planFromGrid(gribGrid, samples, key) || planFromGrid(omGrid, samples, key);
        if (g) { use(g, `${L('Senza internet', 'No internet')}: ${from(g)}`); return; }
        planBusy = false;
        planMsg = L('Previsioni non scaricate: serve internet sul Raspberry o su questo schermo, o un file GRIB che copra la rotta (scheda Meteo).', 'Forecast not downloaded: internet needed on the Raspberry or on this screen, or a GRIB file covering the route (Weather tab).');
        refresh();
      });
  }
  // Previsione lungo la rotta presa da una griglia (file GRIB o previsione della zona), se copre
  // tutti i punti: serve in mare senza internet.
  function planFromGrid(g, samples, key) {
    if (!g || !samples.every((s) => coversLL(s.lat, s.lon, g))) return null;
    const n = g.nt, cells = samples.map((s) => {
      const c = { wu: [], wv: [], wg: [], cu: [], cv: [], wh: [], wc: [], cape: [], pr: [] };
      for (let k = 0; k < n; k++) {
        const x = gridAt(s.lat, s.lon, k, g);
        c.wu.push(x ? Math.round(x.u * 10) / 10 : null); c.wv.push(x ? Math.round(x.v * 10) / 10 : null);
        c.wg.push(x && x.g != null ? Math.round(x.g * 10) / 10 : null);
        c.cu.push(x && x.cu != null ? x.cu : null); c.cv.push(x && x.cv != null ? x.cv : null);
        c.wh.push(x && x.wh != null ? x.wh : null); c.wc.push(x && x.wc != null ? x.wc : null);
        c.cape.push(x && x.cape != null ? x.cape : null); c.pr.push(x && x.pr != null ? x.pr : null);
      }
      return c;
    });
    return { key, samples: samples.map((s) => ({ lat: s.lat, lon: s.lon, leg: s.leg })), t0: g.t0, nt: n, dt: g.dt || H, cells, at: g.at, src: g.src, name: g.name };
  }
  function showPlanOnMap() {
    const r = plan.res;
    let la0 = 90, la1 = -90, lo0 = 180, lo1 = -180;
    for (const q of r.track) { la0 = Math.min(la0, q.lat); la1 = Math.max(la1, q.lat); lo0 = Math.min(lo0, q.lon); lo1 = Math.max(lo1, q.lon); }
    plan.show = true;
    map.fitBounds(la0, la1, lo0, lo1);
    mx.time = Math.round(r.dep / H) * H;
    refresh(); map.redraw();
  }

  // ---------- eventi del pannello ----------
  function render(k) { if (k === 'plan' && kind !== 'plan') loadCorePolar(); kind = k; panel.innerHTML = k === 'plan' ? renderPlan() : renderMeteo(); afterRender(); }
  function refresh() { if (kind && env.isShown(kind)) render(kind); }
  function afterRender() {
    const cv = panel.querySelector('.mx-polcv'), p = cv && getPolar();
    if (p) drawPolar(cv, p);
  }
  const setTime = (t) => {
    mx.time = t;
    const rg = timeRange();
    if (rg) mx.time = Math.max(rg[0], Math.min(rg[1], mx.time));
    panel.querySelectorAll('.mx-when').forEach((el) => { el.textContent = fmtWhen(mx.time); });
    panel.querySelectorAll('.mx-slide').forEach((el) => { el.value = mx.time; });
    map.redraw();
    if (!tip.hidden) tip.hidden = true;
  };
  panel.addEventListener('input', (e) => { if (kind && e.target.classList.contains('mx-slide')) setTime(+e.target.value); });
  panel.addEventListener('change', (e) => {
    if (!kind) return;
    const el = e.target, k = el.dataset.pl;
    if (el.dataset.mx === 'grib-file') { const f = el.files && el.files[0]; el.value = ''; if (f) openGrib(f); return; }
    if (el.dataset.mx === 'pol-file') {
      const f = el.files && el.files[0];
      if (f) f.text().then((txt) => { try { save('polar', formatPolar(parsePolar(txt))); polAfter(L('Importata: ', 'Imported: ') + f.name); } catch (err) { polMsg = L('File non riconosciuto: ', 'File not recognised: ') + err.message; refresh(); } });
      return;
    }
    if (!k) return;
    const v = el.type === 'checkbox' ? el.checked : el.value;
    const again = () => { savePlan(); if (plan.res) compute(false); refresh(); };
    if (k === 'route') { plan.route = +v; plan.res = null; plan.alts = null; plan.show = false; savePlan(); refresh(); map.redraw(); }
    else if (k === 'dep') { const d = new Date(v); if (!isNaN(d)) { plan.dep = Math.round(d.getTime() / 1000); again(); } }
    else if (k === 'stw') { const x = num(v); if (x > 0 && x < 40) { plan.stw = x; again(); } else refresh(); }
    else if (k === 'sail') { plan.sail = v; again(); }
    else if (k === 'iso') { plan.iso = v === 'true'; again(); }
    else if (k === 'useP') { plan.useP = v === 'true'; again(); }
    else if (k === 'eff') { const x = num(v); if (x >= 40 && x <= 120) { plan.eff = x; again(); } else refresh(); }
    else if (k === 'beat') { const x = num(v); if (x >= 25 && x <= 80) { plan.beat = x; again(); } else refresh(); }
    else if (k === 'corr') { const x = num(v); if (x >= 0 && x <= 50) { plan.corr = x; again(); } else refresh(); }
    else if (k === 'lwl' || k === 'kind') { /* si applicano con Genera */ }
  });
  function polAfter(msg) { polMsg = msg; angleMemo.clear(); savePlan(); if (plan.res) compute(false); refresh(); }
  panel.addEventListener('click', (e) => {
    if (!kind) return;
    const b = e.target.closest('[data-mx]');
    if (!b) return;
    const a = b.dataset.mx;
    if (a === 'layer') setLayer(b.dataset.k || null);
    else if (a === 'prev') setTime(mx.time - tStep());
    else if (a === 'next') setTime(mx.time + tStep());
    else if (a === 'src') { mx.src = b.dataset.k === 'grib' && gribGrid ? 'grib' : 'om'; save('src', mx.src); pick(); clampTime(); refresh(); map.redraw(); }
    else if (a === 'grib-drop') dropGrib();
    else if (a === 'refresh') { if (!lastView) map.redraw(); ensureGrid(true); }
    else if (a === 'plan-off') { plan.show = false; refresh(); map.redraw(); }
    else if (a === 'compute') compute(true);
    else if (a === 'plan-map') showPlanOnMap();
    else if (a === 'plan-follow') { env.followRoute(plan.route); setTimeout(refresh, 600); }
    else if (a === 'alt') { const o = +b.dataset.off; if (o) { plan.dep += o * H; savePlan(); compute(false); } }
    else if (a === 'pol-edit') { polEdit = !polEdit; refresh(); if (polEdit) panel.querySelector('.mx-pol')?.scrollIntoView({ behavior: 'smooth', block: 'nearest' }); }
    else if (a === 'pol-close') { polEdit = false; polMsg = ''; refresh(); }
    else if (a === 'pol-gen') {
      const v = num(panel.querySelector('[data-pl="lwl"]')?.value);
      if (!(v >= 3 && v <= 40)) { polMsg = L('Lunghezza tra 3 e 40 metri', 'Length between 3 and 40 metres'); refresh(); return; }
      plan.lwl = v; plan.kind = panel.querySelector('[data-pl="kind"]')?.value || plan.kind;
      save('polar', formatPolar(genPolar(plan.lwl, plan.kind)));
      polAfter(`${L('Polare generata per', 'Polar made for')} ${dec(v)} m.`);
    } else if (a === 'pol-save') {
      try { save('polar', formatPolar(parsePolar(panel.querySelector('.mx-poltxt').value))); polAfter(L('Tabella salvata.', 'Table saved.')); }
      catch (err) { polMsg = L('Non salvata: ', 'Not saved: ') + err.message; refresh(); }
    }
  });

  return {
    overlay,
    tap,
    render,
    hide: () => { kind = null; },
    /** Un waypoint della rotta pianificata è cambiato: il piano non vale più. */
    routeChanged: (routeId) => { if (plan.res && plan.routeId === routeId) { plan.res = null; plan.alts = null; plan.show = false; map.redraw(); } },
  };
}
