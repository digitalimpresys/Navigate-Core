// Allarmi sullo schermo, con suono: uomo a mare, ancora, collisione LoRa. Gli allarmi li decide il
// core (alarm.mob, alarm.anchor, lora.alarm): qui si mostrano e si suonano. "Silenzia" toglie il
// suono per due minuti su questo schermo; l'allarme resta finché la causa c'è.
// Anche il pulsante MOB, sempre visibile nella barra in alto.

import * as store from './store.js';
import { confirmBox } from './routes.js';

const D2R = Math.PI / 180;
const SILENCE_MS = 120000;
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

// ---------- Suono (Web Audio: niente file) ----------
let ac = null;
function audio() {
  if (!ac) { try { ac = new (window.AudioContext || window.webkitAudioContext)(); } catch { return null; } }
  if (ac.state === 'suspended') ac.resume().catch(() => {});
  return ac;
}
// Il browser fa partire l'audio solo dopo un tocco: si prepara al primo.
addEventListener('pointerdown', () => audio(), { once: true, capture: true });

function tones(seq) {
  const a = audio();
  if (!a) return;
  let t = a.currentTime + 0.02;
  for (const [f, d] of seq) {
    if (f) {
      const o = a.createOscillator(), g = a.createGain();
      o.type = 'square'; o.frequency.value = f;
      g.gain.setValueAtTime(0.0001, t);
      g.gain.exponentialRampToValueAtTime(0.25, t + 0.01);
      g.gain.setValueAtTime(0.25, t + d - 0.02);
      g.gain.exponentialRampToValueAtTime(0.0001, t + d);
      o.connect(g).connect(a.destination);
      o.start(t); o.stop(t + d + 0.02);
    }
    t += d;
  }
}
const SOUNDS = {
  mob: { every: 2500, seq: [[1300, 0.18], [850, 0.18], [1300, 0.18], [850, 0.18], [1300, 0.18], [850, 0.18]] },
  anchor: { every: 3000, seq: [[1000, 0.3], [0, 0.15], [1000, 0.3], [0, 0.15], [1000, 0.3]] },
  collision: { every: 4000, seq: [[1600, 0.12], [0, 0.08], [1600, 0.12], [0, 0.08], [1600, 0.12]] },
};

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const m = 2 * 6371000 * Math.asin(Math.sqrt(h));
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) / D2R + 360) % 360;
  return { m, brg };
}
const fmtDist = (m) => (m < 1000 ? `${Math.round(m)} m` : `${(m / 1852).toFixed(2).replace('.', ',')} NM`);

/**
 * opts.coreBase() → URL del core o null (simulazione nel browser)
 * opts.openApp(name), opts.showMob() → porta la carta sul punto MOB
 */
export function initAlarms(opts) {
  const bar = document.getElementById('alarm-bar');
  const silenced = {};          // id → fino a quando
  const lastSound = {};
  const pending = {};           // id → stato mostrato prima (per riaprire il suono a un allarme nuovo)

  function active() {
    const out = [];
    const mob = store.get('alarm.mob');
    if (mob && Number.isFinite(mob.lat)) {
      const p = store.get('nav.position');
      const d = p && Number.isFinite(p.lat) ? distBrg(p, mob) : null;
      const min = Number.isFinite(mob.t) ? Math.max(0, Math.floor((Date.now() - mob.t) / 60000)) : null;
      out.push({
        id: 'mob', level: 'mob', title: 'UOMO A MARE',
        text: `${esc(mob.name || 'MOB')}${d ? ` · <b>${fmtDist(d.m)}</b> · rotta <b>${String(Math.round(d.brg) % 360).padStart(3, '0')}°</b>` : ' · posizione barca non disponibile'}${min !== null ? ` · ${min} min fa` : ''}`,
        btns: [['show', 'Mostra'], ['mute', 'Silenzia'], ['mob-clear', 'Chiudi MOB']],
      });
    }
    const an = store.get('alarm.anchor');
    if (an) {
      out.push({
        id: 'anchor', level: 'bad', title: 'ANCORA',
        text: an.reason === 'gps' ? 'posizione GPS persa: non si può controllare l\'ancora'
          : `la barca è a <b>${Math.round(an.distance)} m</b> dall'ancora (raggio ${Math.round(an.radius)} m)`,
        btns: [['anchor', 'Apri Ancora'], ['mute', 'Silenzia']],
      });
    }
    const col = store.get('lora.alarm');
    if (col) {
      out.push({ id: 'collision', level: 'bad', title: 'RISCHIO COLLISIONE', text: esc(col), btns: [['mute', 'Silenzia']] });
    }
    return out;
  }

  function render() {
    const list = active();
    const now = Date.now();
    bar.hidden = !list.length;
    bar.innerHTML = list.map((a) => {
      const muted = silenced[a.id] > now;
      return `<div class="alarm alarm-${a.level}" data-id="${a.id}">
        <div class="alarm-text"><span class="alarm-title">${a.title}</span> ${a.text}${muted ? ' <span class="alarm-muted">· suono silenziato</span>' : ''}</div>
        <div class="alarm-btns">${a.btns.filter(([k]) => !(k === 'mute' && muted)).map(([k, l]) => `<button class="set-btn" data-alarm="${k}">${l}</button>`).join('')}</div>
      </div>`;
    }).join('');
    document.body.classList.toggle('mob-active', list.some((a) => a.id === 'mob'));
    for (const a of list) {
      const s = SOUNDS[a.id];
      if (!pending[a.id]) { pending[a.id] = true; lastSound[a.id] = 0; }
      if (silenced[a.id] > now || now - (lastSound[a.id] || 0) < s.every) continue;
      lastSound[a.id] = now;
      tones(s.seq);
    }
    for (const id of Object.keys(pending)) if (!list.some((a) => a.id === id)) { delete pending[id]; delete silenced[id]; }
  }

  bar.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-alarm]');
    if (!b) return;
    const id = b.closest('[data-id]').dataset.id;
    const k = b.dataset.alarm;
    if (k === 'mute') silenced[id] = Date.now() + SILENCE_MS;
    if (k === 'show') opts.showMob();
    if (k === 'anchor') opts.openApp('anchor');
    if (k === 'mob-clear') {
      if (await confirmBox('Chiudere l\'allarme uomo a mare? Il punto MOB viene tolto dai waypoint.', 'Chiudi MOB')) {
        await fetch(`${opts.coreBase()}/api/v1/mob/clear`, { method: 'POST' }).catch(() => {});
      }
    }
    render();
  });
  store.onUpdate(render);
  setInterval(render, 1000);

  // ---------- Pulsante MOB ----------
  const btn = document.getElementById('mob-btn');
  btn.addEventListener('click', async () => {
    audio();
    const base = opts.coreBase();
    const now = new Date();
    const hhmm = now.toLocaleTimeString('it-IT', { hour: '2-digit', minute: '2-digit' });
    if (base === null) { notice('MOB non disponibile', 'Lo schermo non è collegato al core di bordo.'); return; }
    btn.disabled = true;
    try {
      const r = await fetch(`${base}/api/v1/mob`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: `MOB ${hhmm}` }),
      });
      const j = await r.json().catch(() => ({}));
      if (!r.ok) throw new Error(j.error || `errore ${r.status}`);
      opts.showMob();
    } catch (err) {
      tones(SOUNDS.mob.seq);
      notice('MOB NON SALVATO', `${esc(err.message === 'Failed to fetch' ? 'Il core non risponde' : err.message)}.<br>Annota l'ora: <b>${now.toLocaleTimeString('it-IT')}</b> e non perdere di vista la persona.`);
    } finally {
      btn.disabled = false;
    }
  });

  function notice(title, html) {
    const d = document.createElement('div');
    d.className = 'dlg-back';
    d.innerHTML = `<div class="dlg glass dlg-alarm"><div class="dlg-title">${esc(title)}</div><div class="dlg-body">${html}</div>
      <div class="dlg-btns"><button class="set-btn primary">OK</button></div></div>`;
    document.body.appendChild(d);
    d.querySelector('button').onclick = () => d.remove();
  }

  return { render };
}
