import { lang, t } from './i18n.js';
// Scena centrale: barca a vela vista dall'alto in prospettiva, su anello bussola
// prua-in-alto. Grafica originale del progetto, interamente SVG.

import { deg } from './units.js';
import { watchBoatKind } from './boatkind.js';

const R = 205;          // raggio anello bussola
const MAST = [0, -38];  // posizione albero
const TACK = [0, -116]; // punto di mura del fiocco

// Barca a motore (Setup → Barca): scafo più largo con lo specchio di poppa dritto.
const HULL_M = 'M0,-126 C27,-100 45,-52 46,0 L46,106 Q46,113 39,113 L-39,113 Q-46,113 -46,106 L-46,0 C-45,-52 -27,-100 0,-126 Z';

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
  <svg class="scene" viewBox="-260 -260 520 520" aria-label="Barca">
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

    <g id="wind-true" style="display:none">${windArrow('wind-true', 'R')}</g>
    <g id="wind-app" style="display:none">${windArrow('wind-app', 'A')}</g>

    <g id="boat">
      <ellipse class="shadow" cx="10" cy="12" rx="46" ry="124"/>
      <g id="boat-motor" hidden>
        <rect class="deck" x="-40" y="110" width="80" height="13" rx="3"/>
        <path class="hull-shade" d="${HULL_M}"/>
        <path class="hull" d="${scaled(HULL_M, 0.95)}"/>
        <path class="deck" d="${scaled(HULL_M, 0.87)}"/>
        <path class="rail" d="${scaled(HULL_M, 0.92)}"/>
        <rect class="hatch" x="-10" y="-92" width="20" height="15" rx="3"/>
        <path class="cabin" d="M-33,-36 Q-31,-62 0,-68 Q31,-62 33,-36 L35,44 L-35,44 Z"/>
        <path class="glass" d="M-29,-34 Q-25,-52 0,-56 Q25,-52 29,-34 L30,-22 Q0,-34 -30,-22 Z"/>
        <rect class="cockpit" x="-39" y="50" width="78" height="58" rx="9"/>
        <rect class="hatch" x="-34" y="94" width="68" height="10" rx="3"/>
        <rect class="roof" x="-31" y="-18" width="62" height="70" rx="9"/>
        <circle class="radome" cx="0" cy="8" r="10"/>
        <circle class="mast" cx="0" cy="-8" r="3.5"/>
      </g>
      <g id="boat-sail">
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
    </g>
  </svg>
  <div class="cw-name" data-i18n-skip hidden></div>
  <svg class="cw-tri" viewBox="-10 -9 20 18" hidden><path d="M-9,-8 h18 l-9,15 z"/></svg>
  <div class="boat-legend"><span><i style="background:var(--app-wind)"></i>Vento apparente</span><span><i style="background:var(--true-wind)"></i>Vento reale</span></div>`;

  const $ = (id) => container.querySelector('#' + id);
  const el = {
    compass: $('compass'), wTrue: $('wind-true'), wApp: $('wind-app'),
    jib: $('jib'), jibSail: $('jib-sail'), main: $('main'), mainSail: $('main-sail'), mainSeam: $('main-seam'),
    wpName: container.querySelector('.cw-name'), wpTri: container.querySelector('.cw-tri'), wake: $('wake'), waves: [...$('waves').children], boat: $('boat'),
  };

  // Larghezza del riquadro, per muovere l'indicazione del waypoint lungo il bordo in alto.
  let cw = 0, nameW = 0, wpShown = '';
  new ResizeObserver(() => { cw = container.clientWidth; nameW = 0; container.classList.toggle('low', container.clientHeight < 320); }).observe(container);

  // Valori visualizzati, interpolati in modo fluido verso quelli ricevuti.
  let wpLabel = '';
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

    // Waypoint attivo, come nella Strada: staccato dalla bussola, nome in alto e triangolino
    // sotto che scorrono lungo il bordo superiore (centro = dritto di prua, bordi = 90°).
    // Oltre i 90° si ferma nell'angolo con la freccia di lato e "WP 135° a dritta".
    if (wpBtw !== null && cw) {
      const rel = (((wpBtw - shown.hdg) % 360) + 540) % 360 - 180;
      const behind = Math.abs(rel) > 90, d = Math.round(Math.abs(rel));
      const txt = behind ? `WP ${d}°${d === 180 ? '' : ' ' + t(rel > 0 ? 'a dritta' : 'a sinistra')}` : wpLabel;
      if (txt !== wpShown) { el.wpName.textContent = wpShown = txt; nameW = 0; }
      if (!nameW) nameW = el.wpName.offsetWidth;
      const x = cw / 2 + Math.max(-1, Math.min(1, rel / 90)) * (cw / 2 - 20);
      el.wpTri.style.transform = `translate(${(x - 10).toFixed(1)}px, 0) rotate(${behind ? (rel > 0 ? -90 : 90) : 0}deg)`;
      el.wpName.style.transform = `translate(${Math.max(4, Math.min(cw - nameW - 4, x - nameW / 2)).toFixed(1)}px, 0)`;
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

  // Vela o motore (Setup → Barca): cambia solo il disegno.
  watchBoatKind((k) => {
    $('boat-sail').toggleAttribute('hidden', k === 'motor');
    $('boat-motor').toggleAttribute('hidden', k !== 'motor');
  });

  return {
    update({ heading, cog, awa, twa, sog, roll, wp }) {
      const b = wp && Number.isFinite(wp.btw) ? deg(wp.btw) : null;
      wpBtw = b;
      el.wpName.hidden = b === null; el.wpTri.toggleAttribute('hidden', b === null);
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
