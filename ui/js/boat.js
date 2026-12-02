import { lang, t } from './i18n.js';
// Scena centrale: barca a vela vista dall'alto in prospettiva, su anello bussola
// prua-in-alto. Grafica originale del progetto, interamente SVG.

import { deg } from './units.js';

const R = 205;          // raggio anello bussola
const MAST = [0, -38];  // posizione albero
const TACK = [0, -116]; // punto di mura del fiocco

const HULL = 'M0,-124 C27,-94 41,-42 41,8 C41,58 37,94 31,114 Q0,121 -31,114 C-37,94 -41,58 -41,8 C-41,-42 -27,-94 0,-124 Z';

function scaled(path, f) {
  return path.replace(/-?\d+(\.\d+)?/g, (n) => String(+(n * f).toFixed(2)));
}

function compassTicks() {
  let s = '';
  for (let a = 0; a < 360; a += 5) {
    const major = a % 30 === 0;
    const r1 = R - (major ? 14 : 7);
    const t = (a * Math.PI) / 180;
    const x1 = Math.sin(t) * R, y1 = -Math.cos(t) * R;
    const x2 = Math.sin(t) * r1, y2 = -Math.cos(t) * r1;
    s += `<line class="tick${major ? ' major' : ''}" x1="${x1.toFixed(1)}" y1="${y1.toFixed(1)}" x2="${x2.toFixed(1)}" y2="${y2.toFixed(1)}"/>`;
    if (major) {
      const card = { 0: 'N', 90: 'E', 180: 'S', 270: lang === 'en' ? 'W' : 'O' }[a];
      const rl = R - 30;
      const x = Math.sin(t) * rl, y = -Math.cos(t) * rl;
      s += card
        ? `<text class="card${a === 0 ? ' n' : ''}" x="${x.toFixed(1)}" y="${y.toFixed(1)}" transform="rotate(${a} ${x.toFixed(1)} ${y.toFixed(1)})">${card}</text>`
        : `<text class="deg" x="${x.toFixed(1)}" y="${y.toFixed(1)}" transform="rotate(${a} ${x.toFixed(1)} ${y.toFixed(1)})">${a}</text>`;
    }
  }
  return s;
}

function windArrow(cls, letter) {
  // Freccia sul bordo esterno che punta verso il centro (da dove arriva il vento).
  return `<g class="${cls}">
    <path d="M0,${-R + 6} l-11,-22 q11,6 22,0 z"/>
    <circle cx="0" cy="${-R - 30}" r="11"/>
    <text class="wind-label" x="0" y="${-R - 30}" fill="var(--bg)">${letter}</text>
  </g>`;
}

export function createBoat(container) {
  const waves = Array.from({ length: 46 }, () => ({
    x: Math.random() * 360 - 180,
    y: Math.random() * 360 - 180,
    w: 8 + Math.random() * 16,
  }));

  container.innerHTML = `
  <svg class="scene" viewBox="-285 -285 570 570" aria-label="Barca">
    <defs>
      <radialGradient id="waterGrad" cx="0" cy="0" r="${R}" gradientUnits="userSpaceOnUse">
        <stop offset="0" stop-color="var(--water-1)"/>
        <stop offset="0.75" stop-color="var(--water-1)" stop-opacity="0.55"/>
        <stop offset="1" stop-color="var(--water-2)" stop-opacity="0"/>
      </radialGradient>
      <filter id="sailShadow" x="-50%" y="-50%" width="200%" height="200%"><feDropShadow dx="3" dy="4" stdDeviation="3" flood-color="#000" flood-opacity="0.45"/></filter>
      <filter id="blur8" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="8"/></filter>
      <clipPath id="waterClip"><circle r="${R - 18}"/></clipPath>
      <clipPath id="deckClip"><path d="${scaled(HULL, 0.86)}"/></clipPath>
    </defs>

    <circle class="water" r="${R}"/>
    <g clip-path="url(#waterClip)">
      <g id="waves">${waves.map(() => '<path class="ripple" stroke-width="1.6" stroke-linecap="round"/>').join('')}</g>
      <g id="wake">
        <path class="wake" d="M-26,112 Q-60,190 -95,250" stroke-width="2" stroke-dasharray="6 10"/>
        <path class="wake" d="M26,112 Q60,190 95,250" stroke-width="2" stroke-dasharray="6 10"/>
        <path class="wake" d="M0,118 L0,250" stroke-width="10" stroke-opacity="0.08"/>
      </g>
    </g>

    <circle class="ring-bg" r="${R - 8}"/>
    <g id="compass">${compassTicks()}</g>
    <path class="lubber" d="M0,${-R + 2} l-8,-14 h16 z"/>

    <line class="hdg-vec" x1="0" y1="-132" x2="0" y2="${-R + 40}"/>

    <g id="wind-true">${windArrow('wind-true', 'R')}</g>
    <g id="wind-app">${windArrow('wind-app', 'A')}</g>

    <g id="wp-mark" style="display:none"><path class="wp-tri" d="M0,${-R - 44} l-10,-17 h20 z"/></g>
    <circle id="wp-probe" r="1" fill="none"/>
    <text id="wp-name" class="wp-name" data-i18n-skip style="display:none"></text>

    <g id="boat">
      <ellipse class="shadow" cx="10" cy="12" rx="44" ry="124"/>
      <path class="hull-shade" d="${HULL}"/>
      <path class="hull" d="${scaled(HULL, 0.95)}"/>
      <path class="deck" d="${scaled(HULL, 0.86)}"/>
      <g clip-path="url(#deckClip)">
        ${Array.from({ length: 13 }, (_, i) => `<line class="plank" x1="${-36 + i * 6}" y1="-120" x2="${-36 + i * 6}" y2="120"/>`).join('')}
      </g>
      <rect class="cabin" x="-24" y="-52" width="48" height="98" rx="16"/>
      <rect class="hatch" x="-11" y="-30" width="22" height="18" rx="4"/>
      <rect class="hatch" x="-8" y="8" width="16" height="12" rx="3"/>
      <rect class="cockpit" x="-26" y="56" width="52" height="50" rx="10"/>
      <circle class="wheel" cx="0" cy="92" r="13"/>
      <line class="rig" x1="0" y1="-38" x2="34" y2="-28"/>
      <line class="rig" x1="0" y1="-38" x2="-34" y2="-28"/>
      <line class="rig" x1="0" y1="-38" x2="0" y2="-120"/>
      <line class="rig" x1="0" y1="-38" x2="0" y2="114"/>

      <g id="jib">
        <path class="sail" id="jib-sail"/>
      </g>
      <g id="main">
        <path class="sail" id="main-sail"/>
        <path class="sail-seam" id="main-seam"/>
        <line class="boom" x1="0" y1="-38" x2="0" y2="74"/>
      </g>
      <circle class="mast" cx="0" cy="-38" r="5"/>
    </g>
  </svg>
  <div class="boat-legend"><span><i style="background:var(--app-wind)"></i>Vento apparente</span><span><i style="background:var(--true-wind)"></i>Vento reale</span></div>`;

  const $ = (id) => container.querySelector('#' + id);
  const el = {
    compass: $('compass'), wTrue: $('wind-true'), wApp: $('wind-app'),
    jib: $('jib'), jibSail: $('jib-sail'), main: $('main'), mainSail: $('main-sail'), mainSeam: $('main-seam'),
    wpMark: $('wp-mark'), wpName: $('wp-name'), wake: $('wake'), waves: [...$('waves').children], boat: $('boat'),
  };

  // Fin dove si vede la scena verso il basso (la prospettiva la taglia): si misura con un punto
  // di prova, in unità del disegno, a ogni cambio di misura del riquadro.
  const probe = $('wp-probe');
  function measure() {
    // sopra la legenda in basso, per non scriverci sopra
    const lg = container.querySelector('.boat-legend')?.getBoundingClientRect();
    const lim = (lg && lg.height ? lg.top : container.getBoundingClientRect().bottom) - 4;
    if (!lim) return;
    let y = 285;
    for (; y > 120; y -= 5) { probe.setAttribute('cy', y); if (probe.getBoundingClientRect().bottom <= lim) break; }
    yMax = y;
  }
  new ResizeObserver(measure).observe(container);

  // Valori visualizzati, interpolati in modo fluido verso quelli ricevuti.
  let wpLabel = '', yMax = 200;
  let wpBtw = null; // rilevamento del waypoint attivo (gradi), null senza waypoint
  const shown = { hdg: 0, awa: 40, twa: 50, sog: 0, roll: 0, boom: 10, side: 1 };
  let target = { ...shown };
  const lerpAngle = (a, b, k) => a + ((((b - a) % 360) + 540) % 360 - 180) * k;

  function setSails(awaDeg) {
    const a = Math.abs(((awaDeg + 540) % 360) - 180);
    const side = awaDeg >= 0 ? 1 : -1; // vento da dritta -> boma a sinistra
    const boom = Math.max(6, Math.min(82, (a - 18) * 0.58));
    return { boom, side };
  }

  let last = performance.now();
  function frame(now) {
    const dt = Math.min(0.1, (now - last) / 1000);
    last = now;
    const k = 1 - Math.exp(-dt * 4);

    shown.hdg = lerpAngle(shown.hdg, target.hdg, k);
    shown.awa = lerpAngle(shown.awa, target.awa, k);
    shown.twa = lerpAngle(shown.twa, target.twa, k);
    shown.sog += (target.sog - shown.sog) * k;
    shown.roll += (target.roll - shown.roll) * k;

    const { boom, side } = setSails(shown.awa);
    shown.boom += (boom - shown.boom) * k * 0.6;
    shown.side += (side - shown.side) * k * 0.8; // passaggio morbido in virata/abbattuta

    el.compass.setAttribute('transform', `rotate(${-shown.hdg})`);
    el.wApp.setAttribute('transform', `rotate(${shown.awa})`);
    el.wTrue.setAttribute('transform', `rotate(${shown.twa})`);

    // Waypoint attivo: triangolino arancione su un cerchio più largo delle frecce del vento, con
    // il nome accanto (sopra se è davanti, di lato e spostato in su o in giù altrimenti, così non
    // copre le frecce). Se finirebbe sotto il bordo del riquadro si ferma più in alto, vuoto,
    // con la scritta "WP 170° a dritta".
    if (wpBtw !== null) {
      let rel = (((wpBtw - shown.hdg) % 360) + 540) % 360 - 180;
      const RT = R + 52; // centro del triangolino
      const lim = Math.acos(Math.max(-1, Math.min(1, -(yMax - 44) / RT))) * 180 / Math.PI;
      const pinned = Math.abs(rel) > lim;
      const d = Math.round(Math.abs(rel));
      const txt = pinned ? `WP ${d}°${d === 180 ? '' : ' ' + t(rel > 0 ? 'a dritta' : 'a sinistra')}` : wpLabel;
      if (pinned) rel = (rel < 0 ? -1 : 1) * lim;
      const tr = (rel * Math.PI) / 180, sn = Math.sin(tr), cs = Math.cos(tr);
      el.wpMark.setAttribute('transform', `rotate(${rel.toFixed(1)})`);
      el.wpMark.classList.toggle('off', pinned);
      let x, y, anchor = 'middle';
      if (Math.abs(sn) < 0.35 && cs > 0) { x = sn * (R + 71); y = -cs * (R + 71); }
      else {
        x = sn * RT + (sn > 0 ? 10 : -10); y = -cs * RT + (cs >= 0 ? -26 : 34);
        anchor = sn > 0 ? 'end' : 'start';
        x = Math.max(-281, Math.min(281, x));
      }
      el.wpName.setAttribute('x', x.toFixed(1));
      el.wpName.setAttribute('y', Math.max(-275, y).toFixed(1));
      el.wpName.setAttribute('text-anchor', anchor);
      if (el.wpName.textContent !== txt) el.wpName.textContent = txt;
    }

    // Randa: ruota attorno all'albero verso sottovento, con pancia.
    const sgn = shown.side;
    const rot = shown.boom * sgn;
    const belly = -44 * sgn;
    el.main.setAttribute('transform', `rotate(${rot} ${MAST[0]} ${MAST[1]})`);
    el.mainSail.setAttribute('d', `M0,-38 Q${belly},16 0,74 Q${belly * 0.35},16 0,-38 Z`);
    el.mainSeam.setAttribute('d', `M0,-10 Q${belly * 0.7},18 0,46`);

    // Fiocco: ruota attorno al punto di mura, limitato dalle sartie.
    const jibRot = Math.min(shown.boom * 0.75, 38) * sgn;
    const jb = -30 * sgn;
    el.jib.setAttribute('transform', `rotate(${jibRot} ${TACK[0]} ${TACK[1]})`);
    el.jibSail.setAttribute('d', `M0,-116 Q${jb},-72 0,-34 Q${jb * 0.3},-72 0,-116 Z`);

    // Sbandamento: leggera compressione laterale e spostamento.
    const roll = Math.max(-25, Math.min(25, shown.roll));
    el.boat.setAttribute('transform', `translate(${roll * 0.5} 0) scale(${1 - Math.abs(roll) / 200} 1)`);

    // Onde che scorrono a poppa in base alla velocità.
    const v = shown.sog * 6 * dt;
    el.waves.forEach((p, i) => {
      const w = waves[i];
      w.y += v;
      if (w.y > 190) { w.y -= 380; w.x = Math.random() * 360 - 180; }
      p.setAttribute('d', `M${(w.x - w.w / 2).toFixed(1)},${w.y.toFixed(1)} q${(w.w / 2).toFixed(1)},-4 ${w.w.toFixed(1)},0`);
    });
    el.wake.style.opacity = Math.min(1, shown.sog / 6).toFixed(2);
    const dash = (now / 1000) * shown.sog * 8;
    el.wake.querySelectorAll('path').forEach((p) => p.setAttribute('stroke-dashoffset', (-dash).toFixed(1)));

    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  return {
    update({ heading, cog, awa, twa, sog, roll, wp }) {
      const b = wp && Number.isFinite(wp.btw) ? deg(wp.btw) : null;
      wpBtw = b;
      el.wpMark.style.display = el.wpName.style.display = b === null ? 'none' : '';
      wpLabel = b === null ? '' : String(wp.name || 'WP');
      // Senza prua (giroscopio spento o assente) la barca segue il COG quando si muove.
      if (Number.isFinite(heading)) target.hdg = deg(heading);
      else if (Number.isFinite(cog) && Number.isFinite(sog) && sog >= 0.5 * 0.514444) target.hdg = deg(cog);
      if (Number.isFinite(awa)) target.awa = deg(awa);
      if (Number.isFinite(twa)) target.twa = deg(twa);
      // Senza anemometro le frecce del vento spariscono invece di restare ferme.
      el.wApp.style.display = Number.isFinite(awa) ? '' : 'none';
      el.wTrue.style.display = Number.isFinite(twa) ? '' : 'none';
      target.sog = Number.isFinite(sog) ? sog * 1.943844 : 0;
      // Sbandamento scaduto: la barca torna dritta invece di restare inclinata.
      target.roll = Number.isFinite(roll) ? deg(roll) : 0;
    },
  };
}
