// Cielo vero attorno alla barca 3D della Home: cupola con il colore del giorno o della notte,
// stelle (catalogo Hipparcos fino a magnitudine 6, da d3-celestial), costellazioni, Sole, Luna con
// la fase e pianeti, calcolati qui senza internet dalla posizione, dall'ora e dalla prua
// (astronomy-engine, MIT). Sull'orizzonte i gradi veri con N, E, S, O.
//
// Sistema della scena: prua verso -z, dritta verso +x, alto +y. Tutto il cielo sta in un gruppo
// orientato al nord vero; il gruppo gira di "prua" attorno all'asse verticale.

import * as THREE from 'three';

const D2R = Math.PI / 180;
const R = 290;   // raggio della cupola (la camera vede fino a 400)

let astroP = null;
function loadAstronomy() {
  astroP ??= new Promise((ok, ko) => {
    if (window.Astronomy) return ok(window.Astronomy);
    const s = document.createElement('script');
    s.src = new URL('../vendor/astronomy/astronomy.browser.min.js', import.meta.url).href;
    s.onload = () => ok(window.Astronomy); s.onerror = ko;
    document.head.appendChild(s);
  });
  return astroP;
}

// direzione nella scena per azimut vero e altezza (gradi), con il nord verso -z
function dir(az, alt, r = R) {
  const a = az * D2R, h = alt * D2R;
  return new THREE.Vector3(Math.sin(a) * Math.cos(h) * r, Math.sin(h) * r, -Math.cos(a) * Math.cos(h) * r);
}

// alt/az da ascensione retta e declinazione (gradi), con il tempo siderale locale (gradi)
function horiz(ra, dec, lst, lat) {
  const H = (lst - ra) * D2R, d = dec * D2R, p = lat * D2R;
  const sinAlt = Math.sin(d) * Math.sin(p) + Math.cos(d) * Math.cos(p) * Math.cos(H);
  const alt = Math.asin(Math.max(-1, Math.min(1, sinAlt)));
  const az = Math.atan2(-Math.cos(d) * Math.sin(H), Math.sin(d) * Math.cos(p) - Math.cos(d) * Math.sin(p) * Math.cos(H));
  return [((az / D2R) + 360) % 360, alt / D2R];
}

function bvColor(bv) {
  // indice di colore -> colore della stella (azzurre, bianche, gialle, arancio)
  const t = Math.max(-0.4, Math.min(2, bv));
  const c = new THREE.Color();
  if (t < 0) c.setRGB(0.75, 0.85, 1); else if (t < 0.5) c.setRGB(0.92 + t * 0.16, 0.95, 1 - t * 0.2);
  else if (t < 1.2) c.setRGB(1, 0.95 - (t - 0.5) * 0.2, 0.85 - (t - 0.5) * 0.45); else c.setRGB(1, 0.78, 0.55);
  return c;
}

export function textSprite(text, color, size = 0.011) {
  const cv = document.createElement('canvas'), k = cv.getContext('2d');
  k.font = '600 30px system-ui, sans-serif';
  const w = Math.ceil(k.measureText(text).width) + 16;
  cv.width = w; cv.height = 44;
  k.font = '600 30px system-ui, sans-serif'; k.textBaseline = 'middle';
  k.lineWidth = 6; k.strokeStyle = 'rgba(0,0,0,0.55)'; k.strokeText(text, 8, 22);
  k.fillStyle = color; k.fillText(text, 8, 22);
  const tex = new THREE.CanvasTexture(cv); tex.colorSpace = THREE.SRGBColorSpace;
  const sp = new THREE.Sprite(new THREE.SpriteMaterial({ map: tex, transparent: true, depthWrite: false, depthTest: false, sizeAttenuation: false }));
  sp.scale.set(size * w / 44, size, 1);
  sp.center.set(-0.12, 0.5);   // il testo parte a destra del punto
  sp.renderOrder = -5;
  return sp;
}

function discTexture(draw) {
  const cv = document.createElement('canvas'); cv.width = cv.height = 128;
  draw(cv.getContext('2d'));
  const t = new THREE.CanvasTexture(cv); t.colorSpace = THREE.SRGBColorSpace; return t;
}
const glowTex = () => discTexture((k) => {
  const g = k.createRadialGradient(64, 64, 0, 64, 64, 64);
  g.addColorStop(0, 'rgba(255,255,255,1)'); g.addColorStop(0.18, 'rgba(255,245,210,0.95)'); g.addColorStop(0.4, 'rgba(255,220,150,0.35)'); g.addColorStop(1, 'rgba(255,200,120,0)');
  k.fillStyle = g; k.fillRect(0, 0, 128, 128);
});
// Luna: parte illuminata secondo la fase (0 nuova, 180 piena); crescente illuminata a destra.
function moonTexture(phase) {
  return discTexture((k) => {
    const r = 54, f = Math.cos(phase * D2R), waxing = phase < 180;
    k.translate(64, 64);
    k.beginPath(); k.arc(0, 0, r, 0, 7); k.fillStyle = 'rgba(40,48,66,0.9)'; k.fill();
    k.beginPath();
    k.arc(0, 0, r, -Math.PI / 2, Math.PI / 2, !waxing);
    k.ellipse(0, 0, Math.abs(f) * r, r, 0, Math.PI / 2, -Math.PI / 2, (f > 0) === waxing ? !waxing : waxing);
    k.fillStyle = '#f2f1e8'; k.shadowColor = '#fff'; k.shadowBlur = 10; k.fill();
  });
}

export function createSky(scene) {
  const group = new THREE.Group();   // orientato al nord vero
  scene.add(group);

  // ---- cupola: colore dal Sole (giorno, crepuscolo, notte), sotto l'orizzonte il mare lontano ----
  const domeMat = new THREE.ShaderMaterial({
    side: THREE.BackSide, depthWrite: false,
    uniforms: { day: { value: 0 }, sun: { value: new THREE.Vector3(0, -1, 0) }, red: { value: 0 } },
    vertexShader: 'varying vec3 vDir; void main(){ vDir = normalize(position); gl_Position = projectionMatrix * modelViewMatrix * vec4(position,1.0); }',
    fragmentShader: `
      uniform float day; uniform vec3 sun; uniform float red; varying vec3 vDir;
      void main(){
        float h = vDir.y;
        vec3 nTop = vec3(0.008,0.016,0.045), nHor = vec3(0.07,0.11,0.21);
        vec3 dTop = vec3(0.18,0.42,0.72), dHor = vec3(0.78,0.88,0.95);
        float k = pow(clamp(h,0.0,1.0), 0.45);
        vec3 sky = mix(mix(nHor,nTop,k), mix(dHor,dTop,k), day);
        // crepuscolo: arancio vicino al Sole quando è basso
        float near = max(dot(vDir, normalize(sun)), 0.0);
        float dusk = smoothstep(0.25,-0.05,abs(sun.y)) * (1.0 - smoothstep(0.0,0.35,h));
        sky += vec3(0.55,0.28,0.08) * pow(near,3.0) * dusk;
        // mare lontano sotto l'orizzonte
        vec3 sea = mix(vec3(0.02,0.07,0.12), vec3(0.25,0.45,0.6), day);
        vec3 col = h < 0.0 ? mix(sky, sea, smoothstep(0.0,-0.06,h)) : sky;
        if (red > 0.5) col = vec3(dot(col, vec3(0.5,0.3,0.2)) * 0.6, 0.0, 0.0);
        gl_FragColor = vec4(col,1.0);
      }`,
  });
  const dome = new THREE.Mesh(new THREE.SphereGeometry(R + 5, 48, 32), domeMat);
  dome.renderOrder = -20; dome.frustumCulled = false;
  scene.add(dome);   // la cupola non gira: dipende solo dal Sole, che si passa già ruotato

  // ---- stelle ----
  const starMat = new THREE.ShaderMaterial({
    transparent: true, depthWrite: false, blending: THREE.AdditiveBlending,
    uniforms: { fade: { value: 1 }, red: { value: 0 }, dpr: { value: Math.min(window.devicePixelRatio || 1, 2) } },
    vertexShader: `attribute float size; attribute vec3 color; varying vec3 vC; varying float vA; uniform float dpr;
      void main(){ vC = color; vec4 p = modelViewMatrix * vec4(position,1.0);
        vA = smoothstep(-2.0, 3.0, position.y / ${R}.0 * 57.3);   // sotto l'orizzonte spariscono
        gl_PointSize = size * dpr; gl_Position = projectionMatrix * p; }`,
    fragmentShader: `uniform float fade; uniform float red; varying vec3 vC; varying float vA;
      void main(){ float d = length(gl_PointCoord - 0.5); float a = 1.0 - smoothstep(0.22, 0.5, d);
        vec3 c = red > 0.5 ? vec3(dot(vC,vec3(0.33)),0.05,0.05) : vC; gl_FragColor = vec4(c, a * fade * vA); }`,
  });
  const starGeo = new THREE.BufferGeometry();
  const stars = new THREE.Points(starGeo, starMat);
  stars.renderOrder = -15; stars.frustumCulled = false;
  group.add(stars);
  const lineMat = new THREE.LineBasicMaterial({ color: 0x8fb0e8, transparent: true, opacity: 0.3, depthWrite: false });
  const lines = new THREE.LineSegments(new THREE.BufferGeometry(), lineMat);
  lines.renderOrder = -16; lines.frustumCulled = false;
  group.add(lines);
  const labels = new THREE.Group(); group.add(labels);

  // ---- Sole, Luna, pianeti ----
  const sunSp = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex(), color: 0xfff2cc, transparent: true, depthWrite: false, blending: THREE.AdditiveBlending }));
  sunSp.scale.setScalar(55); sunSp.renderOrder = -12; group.add(sunSp);
  let moonPhase = -1;
  const moonSp = new THREE.Sprite(new THREE.SpriteMaterial({ transparent: true, depthWrite: false }));
  moonSp.scale.setScalar(16); moonSp.renderOrder = -11; group.add(moonSp);
  const PLANETS = [['Venere', 'Venus', '#fff6d8'], ['Marte', 'Mars', '#ff9b73'], ['Giove', 'Jupiter', '#ffe9c4'], ['Saturno', 'Saturn', '#f3e1a6'], ['Mercurio', 'Mercury', '#e0d8c8']];
  const planets = PLANETS.map(([name, body, col]) => {
    const sp = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex(), color: col, transparent: true, depthWrite: false, blending: THREE.AdditiveBlending }));
    sp.scale.setScalar(7); sp.renderOrder = -12;
    const lab = textSprite(name, '#ffe6b0', 0.011);
    group.add(sp, lab);
    return { name, body, sp, lab };
  });

  // ---- rosa dei venti sul bordo del mare attorno alla barca (fissa rispetto al nord) ----
  const RING = 58;
  const ticks = [];
  for (let a = 0; a < 360; a += 10) {
    const card = { 0: 'N', 90: 'E', 180: 'S', 270: 'O' }[a];
    const p0 = dir(a, 0, RING), p1 = dir(a, 0, RING - (a % 30 ? 1.6 : 3.2)); p0.y = p1.y = 0.09;
    ticks.push(p0.x, p0.y, p0.z, p1.x, p1.y, p1.z);
    if (a % 30 === 0) {
      const lab = textSprite(card || String(a).padStart(3, '0'), card === 'N' ? '#ff6b6b' : '#cfdcf0', card ? 0.017 : 0.012);
      lab.position.copy(dir(a, 0, RING - 5.2)); lab.position.y = 0.3; lab.center.set(0.5, 0.5); lab.renderOrder = 1; lab.material.depthTest = true; group.add(lab);
    }
  }
  for (let a = 0; a < 360; a += 2) { const q0 = dir(a, 0, RING), q1 = dir(a + 2, 0, RING); ticks.push(q0.x, 0.09, q0.z, q1.x, 0.09, q1.z); }
  const tickGeo = new THREE.BufferGeometry(); tickGeo.setAttribute('position', new THREE.Float32BufferAttribute(ticks, 3));
  const tickMat = new THREE.LineBasicMaterial({ color: 0xb8c8de, transparent: true, opacity: 0.7, depthWrite: false });
  const tickLines = new THREE.LineSegments(tickGeo, tickMat); tickLines.renderOrder = 1; group.add(tickLines);

  let cat = null, A = null, last = { t: 0, lat: null, lon: null }, info = null, dayK = 0, redMode = false;
  fetch(new URL('../vendor/sky/stars.json', import.meta.url)).then((r) => r.json()).then((j) => { cat = j; last.t = 0; }).catch(() => {});
  loadAstronomy().then((x) => { A = x; last.t = 0; }).catch(() => {});

  // Ricalcola le posizioni (ogni 30 s o se la barca si è spostata di molto).
  function compute(lat, lon, date) {
    const lst = (A.SiderealTime(date) * 15 + lon + 360) % 360;
    if (cat) {
      const n = cat.stars.length, pos = new Float32Array(n * 3), col = new Float32Array(n * 3), size = new Float32Array(n);
      cat.stars.forEach(([ra, dec, mag, bv], i) => {
        const [az, alt] = horiz(ra, dec, lst, lat), p = dir(az, alt);
        pos.set([p.x, p.y, p.z], i * 3);
        const c = bvColor(bv); col.set([c.r, c.g, c.b], i * 3);
        size[i] = Math.max(2.2, 10.5 - mag * 1.6);   // le più deboli almeno 2,4 px (leggibili sul tablet)
      });
      starGeo.setAttribute('position', new THREE.BufferAttribute(pos, 3));
      starGeo.setAttribute('color', new THREE.BufferAttribute(col, 3));
      starGeo.setAttribute('size', new THREE.BufferAttribute(size, 1));
      const lp = [];
      for (const seg of cat.lines) for (let i = 1; i < seg.length; i++) {
        const [a1, h1] = horiz(seg[i - 1][0], seg[i - 1][1], lst, lat), [a2, h2] = horiz(seg[i][0], seg[i][1], lst, lat);
        if (h1 < -1 && h2 < -1) continue;
        const p = dir(a1, h1, R - 1), q = dir(a2, h2, R - 1); lp.push(p.x, p.y, p.z, q.x, q.y, q.z);
      }
      lines.geometry.dispose(); lines.geometry = new THREE.BufferGeometry(); lines.geometry.setAttribute('position', new THREE.Float32BufferAttribute(lp, 3));
      labels.clear();
      for (const [ra, dec, name] of cat.names) {
        const [az, alt] = horiz(ra, dec, lst, lat); if (alt < 2) continue;
        const sp = textSprite(name, 'rgba(200,215,255,0.85)', 0.009); sp.position.copy(dir(az, alt, R - 2)); labels.add(sp);
      }
    }
    const obs = new A.Observer(lat, lon, 0);
    const body = (b) => { const eq = A.Equator(b, date, obs, true, true); const h = A.Horizon(date, obs, eq.ra, eq.dec, 'normal'); return [h.azimuth, h.altitude]; };
    const [saz, salt] = body('Sun'), [maz, malt] = body('Moon');
    sunSp.position.copy(dir(saz, Math.max(salt, -3), R - 8)); sunSp.visible = salt > -2;
    dayK = THREE.MathUtils.smoothstep(salt, -8, 4);
    const ph = A.MoonPhase(date), illum = A.Illumination('Moon', date).phase_fraction;
    if (Math.abs(ph - moonPhase) > 2) { moonPhase = ph; moonSp.material.map?.dispose(); moonSp.material.map = moonTexture(ph); moonSp.material.needsUpdate = true; }
    moonSp.position.copy(dir(maz, malt, R - 10)); moonSp.visible = malt > -1;
    for (const p of planets) {
      const [az, alt] = body(p.body), pos = dir(az, alt, R - 6);
      p.sp.position.copy(pos); p.lab.position.copy(pos);
      const show = alt > 0 && (dayK < 0.6 || (p.body === 'Venus' && dayK < 1));
      p.sp.visible = p.lab.visible = show;
    }
    const sunDir = dir(saz, salt, 1);
    info = { sunAlt: salt, moonAlt: malt, moonIllum: illum, moonWaxing: ph < 180, sunDir, obs, date };
  }

  return {
    group,
    /** lat, lon in gradi, heading in radianti (prua vera), date: Date */
    update({ lat, lon, heading, date = new Date() }) {
      if (!A || !Number.isFinite(lat) || !Number.isFinite(lon)) return;
      const moved = last.lat === null || Math.abs(lat - last.lat) + Math.abs(lon - last.lon) > 0.05;
      if (moved || date - last.t > 30000) { compute(lat, lon, date); last = { t: +date, lat, lon }; }
      group.rotation.y = Number.isFinite(heading) ? heading : 0;
      if (info) domeMat.uniforms.sun.value.copy(info.sunDir).applyAxisAngle(new THREE.Vector3(0, 1, 0), group.rotation.y);
      domeMat.uniforms.day.value = dayK;
      starMat.uniforms.fade.value = 1 - dayK;
      lineMat.opacity = 0.3 * (1 - dayK);
      labels.visible = dayK < 0.5;
      tickMat.color.set(dayK > 0.5 ? 0x1d3b5c : 0xb8c8de);
    },
    setRed(on) { redMode = on; domeMat.uniforms.red.value = on ? 1 : 0; starMat.uniforms.red.value = on ? 1 : 0; },
    get day() { return dayK; },
    /** Orari di alba e tramonto del Sole e della Luna e fase, per la riga sotto il saluto. */
    times() {
      if (!A || !info) return null;
      const s = (b, d) => A.SearchRiseSet(b, info.obs, d, info.date, 1)?.date ?? null;
      return { sunrise: s('Sun', +1), sunset: s('Sun', -1), moonrise: s('Moon', +1), moonset: s('Moon', -1), illum: info.moonIllum, waxing: info.moonWaxing, red: redMode };
    },
  };
}
