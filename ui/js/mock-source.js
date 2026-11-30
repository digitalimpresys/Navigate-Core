// Generatore di dati simulati: una barca a vela che percorre una rotta attorno
// a un'isola inventata. Emette messaggi nello stesso formato del WebSocket del core.

import { ROUTE, SHOALS, distToLand, toLatLon } from './world.js';
import { M_PER_NM, RAD } from './units.js';

const KN = 1 / 1.943844;      // nodi -> m/s
const TIME_SCALE = 30;        // simulazione accelerata: 1 s reale = 30 s di navigazione
const TICK_MS = 250;          // 4 aggiornamenti al secondo

// Polare semplificata: frazione della velocità del vento reale in funzione del TWA.
const POLAR = [[0, 0], [35, 0.36], [45, 0.5], [60, 0.58], [90, 0.62], [120, 0.6], [150, 0.5], [180, 0.42]];
function polar(twaDeg) {
  const a = Math.abs(twaDeg);
  for (let i = 1; i < POLAR.length; i++) {
    const [a1, k1] = POLAR[i];
    const [a0, k0] = POLAR[i - 1];
    if (a <= a1) return k0 + ((a - a0) / (a1 - a0)) * (k1 - k0);
  }
  return 0.42;
}

const wrap = (d) => ((d % 360) + 540) % 360 - 180;

export function startMock(onMessage) {
  const wps = ROUTE.waypoints;
  const s = {
    x: -1.6, y: 3.7, hdg: 40, stw: 7, wpIndex: 2,
    t: 0, twdBase: 300, soc: 0.86, fuel: 0.72, water: 0.58,
  };
  const ais = [
    { mmsi: 247000101, name: 'MARE CHIARO', x: -6, y: 9, cog: 120, sog: 11 },
    { mmsi: 247000202, name: 'LIBECCIO', x: 7, y: -4, cog: 330, sog: 6.5 },
  ];

  const routeActive = {
    name: ROUTE.name,
    waypoints: wps.map((w) => ({ name: w.name, ...toLatLon(w.x, w.y) })),
  };

  function step(dtSim) {
    s.t += dtSim;
    const tws = 13.5 + 2.2 * Math.sin(s.t / 420) + 0.8 * Math.sin(s.t / 37);
    const twd = s.twdBase + 6 * Math.sin(s.t / 600) + 2 * Math.sin(s.t / 53);

    // Pilota automatico simulato: punta al prossimo waypoint.
    let wp = wps[s.wpIndex];
    let dx = wp.x - s.x, dy = wp.y - s.y;
    let dist = Math.hypot(dx, dy);
    if (dist < 0.08) {
      s.wpIndex = (s.wpIndex + 1) % wps.length;
      wp = wps[s.wpIndex];
      dx = wp.x - s.x; dy = wp.y - s.y; dist = Math.hypot(dx, dy);
    }
    const btw = (Math.atan2(dx, dy) / RAD + 360) % 360;
    const err = wrap(btw - s.hdg);
    s.hdg = (s.hdg + Math.max(-6, Math.min(6, err)) * Math.min(1, dtSim / 6) + 360) % 360;
    const hdgNoise = 2.5 * Math.sin(s.t / 9) + 1.2 * Math.sin(s.t / 3.1);
    const hdg = (s.hdg + hdgNoise + 360) % 360;

    const twa = wrap(twd - hdg);
    const target = Math.min(7.6, tws * polar(twa));
    s.stw += (target - s.stw) * Math.min(1, dtSim / 20);

    // Corrente leggera verso est.
    const cur = { x: 0.25, y: 0.05 };
    const vx = s.stw * Math.sin(hdg * RAD) + cur.x;
    const vy = s.stw * Math.cos(hdg * RAD) + cur.y;
    s.x += (vx * dtSim) / 3600;
    s.y += (vy * dtSim) / 3600;
    const sog = Math.hypot(vx, vy);
    const cog = (Math.atan2(vx, vy) / RAD + 360) % 360;

    // Vento apparente (riferimento barca: x dritta, y prua).
    const wx = -tws * Math.sin(twa * RAD);
    const wy = -tws * Math.cos(twa * RAD) - s.stw;
    const aws = Math.hypot(wx, wy);
    const awa = Math.atan2(-wx, -wy) / RAD;

    // Profondità dalla distanza dalla costa, con secca.
    let depth = 2.6 + 48 * (1 - Math.exp(-distToLand(s.x, s.y) / 1.3));
    for (const sh of SHOALS) {
      const d = Math.hypot(sh.x - s.x, sh.y - s.y);
      if (d < sh.r * 2) depth = Math.min(depth, 4.2 + (d / (sh.r * 2)) * 20);
    }
    depth += 0.15 * Math.sin(s.t / 2.3);

    // Cross track error sulla tratta corrente.
    const prev = wps[(s.wpIndex - 1 + wps.length) % wps.length];
    const lx = wp.x - prev.x, ly = wp.y - prev.y;
    const ll = Math.hypot(lx, ly) || 1;
    const xte = ((s.x - prev.x) * ly - (s.y - prev.y) * lx) / ll; // >0 = a dritta della rotta

    // Energia.
    const solar = Math.max(0, 180 + 90 * Math.sin(s.t / 900));
    const load = 95 + 25 * Math.sin(s.t / 120);
    const current = (solar - load) / 12.8;
    s.soc = Math.min(1, Math.max(0.05, s.soc + (current * dtSim) / 3600 / 400));
    const voltage = 12.1 + s.soc * 1.0 + current * 0.01;
    s.fuel = Math.max(0, s.fuel - dtSim * 1e-7);

    for (const a of ais) {
      a.x += (a.sog * Math.sin(a.cog * RAD) * dtSim) / 3600;
      a.y += (a.sog * Math.cos(a.cog * RAD) * dtSim) / 3600;
      if (Math.hypot(a.x, a.y) > 25) { a.x = -a.x * 0.6; a.y = -a.y * 0.6; }
    }

    const etaMs = Date.now() + ((dist / Math.max(sog, 0.5)) * 3600 * 1000);

    return {
      'nav.position': toLatLon(s.x, s.y),
      'nav.heading': hdg * RAD,
      'nav.cog': cog * RAD,
      'nav.sog': sog * KN,
      'nav.stw': s.stw * KN,
      'nav.depth': depth,
      'nav.roll': Math.max(-25, Math.min(25, -Math.sign(awa) * aws * 0.9)) * RAD,
      'wind.aws': aws * KN,
      'wind.awa': awa * RAD,
      'wind.tws': tws * KN,
      'wind.twa': twa * RAD,
      'wind.twd': ((twd + 360) % 360) * RAD,
      'env.waterTemp': 17.8 + 0.3 * Math.sin(s.t / 800),
      'env.airTemp': 19.4 + 0.6 * Math.sin(s.t / 500),
      'env.pressure': 101580 + 40 * Math.sin(s.t / 1500),
      'route.active': routeActive,
      'route.nextWp': { index: s.wpIndex, name: wp.name, ...toLatLon(wp.x, wp.y) },
      'route.dtw': dist * M_PER_NM,
      'route.btw': btw * RAD,
      'route.xte': xte * M_PER_NM,
      'route.eta': etaMs,
      'elec.battery.house.voltage': voltage,
      'elec.battery.house.current': current,
      'elec.battery.house.soc': s.soc,
      'elec.solar.power': solar,
      'tank.fuel.level': s.fuel,
      'tank.water.level': s.water,
      'ais.targets': ais.map((a) => ({ mmsi: a.mmsi, name: a.name, ...toLatLon(a.x, a.y), cog: a.cog * RAD, sog: a.sog * KN })),
      'sys.gnss.fix': '3D',
      'sys.gnss.sats': 11 + Math.round(Math.sin(s.t / 300) * 2),
    };
  }

  onMessage({ type: 'snapshot', ts: Date.now(), values: step(0) });
  // Pre-avvio: qualche minuto di navigazione per avere già una traccia.
  const history = [];
  for (let i = 0; i < 90; i++) { const v = step(10); history.push(v['nav.position']); }
  onMessage({ type: 'delta', ts: Date.now(), values: { ...step(0), 'sim.trackHistory': history } });

  const id = setInterval(() => {
    onMessage({ type: 'delta', ts: Date.now(), values: step((TICK_MS / 1000) * TIME_SCALE) });
  }, TICK_MS);
  return () => clearInterval(id);
}
