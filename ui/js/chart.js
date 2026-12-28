// Carta nautica semplificata (fase 0): geografia inventata in SVG, nord in alto.
// In fase 3 verrà sostituita da MapLibre GL con tile vettoriali offline.

import { LAND, SHALLOW, CONTOURS, PLACES, ROUTE, toXY } from './world.js';
import { deg } from './units.js';

const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const polyPath = (pts) => 'M' + pts.map(([x, y]) => `${x.toFixed(3)},${y.toFixed(3)}`).join('L') + 'Z';

export function createChart(container, { onFollowChange } = {}) {
  container.innerHTML = `
    <svg>
      <rect class="sea" x="0" y="0" width="100%" height="100%"/>
      <g id="world">
        ${SHALLOW.map((p) => `<path class="shallow" d="${polyPath(p)}"/>`).join('')}
        ${CONTOURS.map((p) => `<path class="contour" d="${polyPath(p)}"/>`).join('')}
        <g id="grid"></g>
        ${LAND.map((l) => `<path class="land" d="${polyPath(l.poly)}"/>`).join('')}
        <path class="route" d="${'M' + [...ROUTE.waypoints, ROUTE.waypoints[0]].map((w) => `${w.x},${w.y}`).join('L')}"/>
        <path class="track" id="track"/>
      </g>
      <g id="screen"></g>
    </svg>`;

  const svg = container.querySelector('svg');
  const world = svg.querySelector('#world');
  const grid = svg.querySelector('#grid');
  const screen = svg.querySelector('#screen');
  const trackEl = svg.querySelector('#track');

  const view = { cx: 0, cy: 0, scale: 70, follow: true };
  // cog/sog/heading: null quando non arrivano (o sono scaduti); stale = posizione non aggiornata.
  const boat = { x: 0, y: 0, cog: null, sog: null, heading: null, stale: true };
  const MOVING_MS = 0.5 * 0.514444;   // sotto mezzo nodo la rotta GPS non dice dove punta la barca
  let track = [];
  let ais = [];
  let nextWp = 1;
  let nextWpReal = null;
  // demo = geografia inventata (isola, rotta): solo per le anteprime senza core, che la accendono
  // con setDemo(true). Si parte senza, così a bordo non compare mentre ci si collega.
  let demo = false;
  svg.classList.add('no-demo');

  const size = () => ({ w: container.clientWidth, h: container.clientHeight });
  const toScreen = (x, y) => {
    const { w, h } = size();
    return [w / 2 + (x - view.cx) * view.scale, h / 2 - (y - view.cy) * view.scale];
  };

  function drawGrid() {
    const { w, h } = size();
    const halfW = w / 2 / view.scale, halfH = h / 2 / view.scale;
    const step = view.scale > 40 ? 1 : 5;
    let d = '';
    for (let x = Math.floor((view.cx - halfW) / step) * step; x <= view.cx + halfW; x += step) d += `M${x},${view.cy - halfH}V${view.cy + halfH}`;
    for (let y = Math.floor((view.cy - halfH) / step) * step; y <= view.cy + halfH; y += step) d += `M${view.cx - halfW},${y}H${view.cx + halfW}`;
    grid.innerHTML = `<path class="grid" d="${d}"/>`;
  }

  function render() {
    const { w, h } = size();
    if (view.follow) {
      // La barca sta leggermente in basso: si vede più mare davanti.
      const look = 0.18 * (h / view.scale);
      view.cx = boat.x + Math.sin(boat.cog) * look * 0.6;
      view.cy = boat.y + Math.cos(boat.cog) * look * 0.6;
    }
    world.setAttribute('transform', `translate(${w / 2} ${h / 2}) scale(${view.scale} ${-view.scale}) translate(${-view.cx} ${-view.cy})`);
    drawGrid();
    trackEl.setAttribute('d', track.length > 1 ? 'M' + track.map(([x, y]) => `${x.toFixed(4)},${y.toFixed(4)}`).join('L') : '');

    let s = '';
    if (demo) {
      for (const p of PLACES) {
        const [px, py] = toScreen(p.x, p.y);
        s += `<text class="place" x="${px}" y="${py}" text-anchor="middle">${p.name}</text>`;
      }
      for (const l of LAND.slice(0, 2)) {
        const [px, py] = toScreen(...l.label);
        s += `<text class="place" x="${px}" y="${py}" text-anchor="middle">${l.name}</text>`;
      }
      ROUTE.waypoints.forEach((wp, i) => {
        const [px, py] = toScreen(wp.x, wp.y);
        s += `<circle class="wp${i === nextWp ? ' next' : ''}" cx="${px}" cy="${py}" r="${i === nextWp ? 8 : 6}"/>`;
        s += `<text class="wp-label" data-i18n-skip x="${px + 12}" y="${py - 10}">${esc(wp.name)}</text>`;
      });
    } else if (nextWpReal && Number.isFinite(nextWpReal.lat)) {
      // Waypoint attivo inviato dal plotter (frase RMB).
      const q = toXY(nextWpReal.lat, nextWpReal.lon);
      const [px, py] = toScreen(q.x, q.y);
      s += `<circle class="wp next" cx="${px}" cy="${py}" r="8"/>`;
      s += `<text class="wp-label" data-i18n-skip x="${px + 12}" y="${py - 10}">${esc(nextWpReal.name ?? '')}</text>`;
    }

    // Barche LoRa (verdi) e navi AIS (azzurre), in rosso con rischio di collisione.
    for (const a of ais) {
      if (!Number.isFinite(a.lat)) continue;
      const p = toXY(a.lat, a.lon);
      const [px, py] = toScreen(p.x, p.y);
      const len = (a.sog * 1.943844 / 6) * view.scale; // vettore 10 minuti
      const cls = a.alarm ? ' t-alarm' : a.src === 'ais' ? ' t-ais' : '';
      s += `<g class="tgt${cls}" transform="translate(${px} ${py}) rotate(${deg(a.cog)})">
        <line class="ais-vec" x1="0" y1="0" x2="0" y2="${-len}"/>
        <path class="ais" d="M0,-10 L6,8 L0,4 L-6,8 Z"/></g>
        <text class="ais-label${cls}" data-i18n-skip x="${px + 10}" y="${py + 16}">${esc(a.name || (a.src === 'ais' ? `MMSI ${a.mmsi}` : ''))}</text>`;
    }

    // Barca: vettore COG 10 minuti (solo con COG e SOG validi), sagoma orientata secondo la prua
    // vera; senza prua, se la barca si muove, secondo il COG (scritto accanto); ferma e senza prua,
    // un simbolo senza direzione.
    const [bx, by] = toScreen(boat.x, boat.y);
    const moving = Number.isFinite(boat.cog) && Number.isFinite(boat.sog) && boat.sog >= MOVING_MS;
    if (moving && !boat.stale) {
      const vlen = (boat.sog * 1.943844 / 6) * view.scale;
      s += `<g transform="translate(${bx} ${by}) rotate(${deg(boat.cog)})"><line class="cog-vec" x1="0" y1="0" x2="0" y2="${-vlen}"/></g>`;
    }
    const dir = Number.isFinite(boat.heading) ? boat.heading : (moving ? boat.cog : null);
    const cls = boat.stale ? 'ownship stale' : 'ownship';
    if (dir === null) {
      s += `<g transform="translate(${bx} ${by})"><circle r="22" fill="var(--accent)" opacity="0.15"/>
        <circle class="${cls}" r="7"/></g>`;
    } else {
      s += `<g transform="translate(${bx} ${by}) rotate(${deg(dir)})">
        <circle r="22" fill="var(--accent)" opacity="0.15"/>
        <path class="${cls}" d="M0,-16 C6,-10 8,0 7,9 L5,14 L-5,14 L-7,9 C-8,0 -6,-10 0,-16 Z"/></g>`;
      if (!Number.isFinite(boat.heading)) s += `<text class="ais-label" x="${bx + 18}" y="${by + 4}">COG</text>`;
    }
    if (boat.stale) s += `<text class="ais-label" x="${bx + 18}" y="${by - 12}">posizione non aggiornata</text>`;

    // Barra di scala.
    const nmPx = view.scale >= 40 ? view.scale : view.scale * 5;
    const nmLabel = view.scale >= 40 ? '1 nm' : '5 nm';
    s += `<g transform="translate(${w - 24 - nmPx} ${h - 28})">
      <path class="scale" d="M0,-6V0H${nmPx}V-6" fill="none"/>
      <text class="scale-label" x="${nmPx / 2}" y="-10" text-anchor="middle">${nmLabel}</text></g>`;
    screen.innerHTML = s;
  }

  // --- Interazione: trascina, pizzica, rotella ---
  const pointers = new Map();
  let pinchStart = null;
  const setFollow = (v) => { view.follow = v; onFollowChange?.(v); };

  container.addEventListener('pointerdown', (e) => {
    container.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, [e.clientX, e.clientY]);
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      pinchStart = { d: Math.hypot(a[0] - b[0], a[1] - b[1]), scale: view.scale };
    }
  });
  container.addEventListener('pointermove', (e) => {
    if (!pointers.has(e.pointerId)) return;
    const prev = pointers.get(e.pointerId);
    pointers.set(e.pointerId, [e.clientX, e.clientY]);
    if (pointers.size === 1) {
      const dx = e.clientX - prev[0], dy = e.clientY - prev[1];
      if (Math.abs(dx) + Math.abs(dy) > 0) {
        if (view.follow) setFollow(false);
        view.cx -= dx / view.scale;
        view.cy += dy / view.scale;
        render();
      }
    } else if (pointers.size === 2 && pinchStart) {
      const [a, b] = [...pointers.values()];
      const d = Math.hypot(a[0] - b[0], a[1] - b[1]);
      zoomTo(pinchStart.scale * (d / pinchStart.d));
    }
  });
  const up = (e) => { pointers.delete(e.pointerId); if (pointers.size < 2) pinchStart = null; };
  container.addEventListener('pointerup', up);
  container.addEventListener('pointercancel', up);
  container.addEventListener('wheel', (e) => { e.preventDefault(); zoomTo(view.scale * (e.deltaY < 0 ? 1.15 : 1 / 1.15)); }, { passive: false });

  function zoomTo(s) { view.scale = Math.max(12, Math.min(600, s)); render(); }

  new ResizeObserver(render).observe(container);

  return {
    zoom: (f) => zoomTo(view.scale * f),
    recenter: () => { setFollow(true); render(); },
    // Mostra o nasconde la geografia inventata della simulazione.
    setDemo(on) {
      demo = on;
      svg.classList.toggle('no-demo', !on);
      render();
    },
    seedTrack(points) { track = points.map((p) => { const q = toXY(p.lat, p.lon); return [q.x, q.y]; }); },
    update({ position, cog, sog, heading, aisTargets, nextWpIndex, nextWpPos }) {
      nextWpReal = nextWpPos ?? null;
      const named = ROUTE.waypoints.findIndex((w) => w.name === nextWpPos?.name);
      if (named >= 0) nextWp = named;
      boat.stale = !position;
      if (position) {
        const p = toXY(position.lat, position.lon);
        boat.x = p.x; boat.y = p.y;
        const last = track[track.length - 1];
        if (!last || Math.hypot(last[0] - p.x, last[1] - p.y) > 0.02) {
          track.push([p.x, p.y]);
          if (track.length > 3000) track.shift();
        }
      }
      // Un valore scaduto arriva come undefined: non si tiene l'ultimo, sembrerebbe ancora valido.
      boat.cog = Number.isFinite(cog) ? cog : null;
      boat.sog = Number.isFinite(sog) ? sog : null;
      boat.heading = Number.isFinite(heading) ? heading : null;
      if (aisTargets) ais = aisTargets;
      if (Number.isInteger(nextWpIndex)) nextWp = nextWpIndex;
      render();
    },
  };
}
