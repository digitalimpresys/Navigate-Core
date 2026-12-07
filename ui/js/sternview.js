// La nostra barca vista da poppa per la schermata Strada: lo stesso modello 3D della Home,
// disegnato solo quando cambia qualcosa (sbandamento, vele, dimensioni), non a ogni fotogramma.
import * as THREE from 'three';
import { buildSailboat, buildMotorboat } from './boat3d.js';
import { watchBoatKind } from './boatkind.js';

export function createSternView(canvas) {
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.5));
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.1;
  // Solo l'opera morta: deriva e timone sott'acqua non si vedono.
  renderer.clippingPlanes = [new THREE.Plane(new THREE.Vector3(0, 1, 0), -0.05)];

  const scene = new THREE.Scene();
  const hemi = new THREE.HemisphereLight(0xdfefff, 0x1a2633, 0.9);
  scene.add(hemi);
  const sun = new THREE.DirectionalLight(0xffffff, 1.3);
  sun.position.set(-10, 26, 18);
  scene.add(sun);

  // Da dietro e un po' dall'alto: specchio di poppa in primo piano, prua lontana.
  const camera = new THREE.PerspectiveCamera(30, 1, 0.5, 200);
  camera.position.set(0, 5.6, 37);
  let m = null, kind = '';
  // Vela o motore (Setup → Barca): per ora cambia solo il disegno.
  function setKind(k) {
    if (k === kind) return;
    kind = k;
    if (m) scene.remove(m.boat);
    m = k === 'motor' ? buildMotorboat() : buildSailboat();
    m.cover.visible = m.furled.visible = false; // vele alzate: niente copriranda né fiocco avvolto
    m.rig.scale.y = 0.8; // albero un po' più corto: più spazio per la strada e le barche
    scene.add(m.boat);
    camera.lookAt(0, k === 'motor' ? 4.2 : 7.2, -3);
    last = '';
  }

  let roll = 0, boom = 0, jib = 0, belly = 0.15, up = true, theme = '', w = 0, h = 0, last = '', lost = false;
  // La GPU può perdere il contesto: intanto si usa il disegno 2D, poi si ridisegna.
  canvas.addEventListener('webglcontextlost', (e) => { e.preventDefault(); lost = true; last = ''; });
  canvas.addEventListener('webglcontextrestored', () => { lost = false; last = ''; });
  function render() {
    const r = canvas.getBoundingClientRect();
    if (lost || r.width < 10 || r.height < 10) return;
    const key = `${kind} ${r.width}x${r.height} ${roll.toFixed(3)} ${boom.toFixed(3)} ${jib.toFixed(3)} ${belly} ${up} ${theme}`;
    if (key === last) return; // niente di nuovo da disegnare
    last = key;
    if (r.width !== w || r.height !== h) {
      w = r.width; h = r.height;
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
    }
    // + = sbandata a dritta (x positivo è la dritta del modello): l'albero va verso destra.
    m.boat.rotation.z = -roll;
    m.boomPivot.rotation.y = boom;
    m.jibPivot.rotation.y = jib;
    // la pancia delle vele va sottovento: si specchia quando le vele sono a sinistra
    m.main.scale.x = m.jib.scale.x = belly;
    // vele ammainate come nella Home: con luce di fonda o fanale di via (motore) accesi
    m.main.visible = m.jib.visible = up;
    m.cover.visible = m.furled.visible = !up;
    renderer.render(scene, camera);
  }

  watchBoatKind((k) => { setKind(k); render(); });

  return {
    /** rollRad: null se non si deve inclinare; awaRad: null se il vento non c'è (vele al centro). */
    set({ rollRad, awaRad, sailsUp }) {
      up = sailsUp !== false;
      roll = Number.isFinite(rollRad) ? Math.max(-0.6, Math.min(0.6, rollRad)) : 0;
      if (Number.isFinite(awaRad)) {
        // Vento da dritta (awa > 0): vele a sinistra; più largo il vento, più aperte le vele.
        const a = Math.abs(Math.atan2(Math.sin(awaRad), Math.cos(awaRad)));
        const side = Math.sin(awaRad) >= 0 ? -1 : 1;
        boom = side * Math.min(1.25, Math.max(0.12, a * 0.5));
        jib = side * Math.min(0.75, Math.max(0.1, a * 0.3));
        belly = side;
      } else { boom = 0; jib = 0; belly = 0.15; }
    },
    /** Luci come nella Home: giorno, notte, notte rossa. */
    setTheme(t) {
      theme = t;
      const day = t === 'day', red = t === 'red';
      hemi.intensity = day ? 1.3 : red ? 0.25 : 0.9;
      sun.intensity = day ? 1.9 : red ? 0.15 : 1.3;
      hemi.color.set(red ? 0xff6a50 : 0xdfefff);
      sun.color.set(red ? 0xff5040 : 0xffffff);
      // sartiame: rosso di notte rossa
      m.boat.traverse((o) => { if (o.isLine) o.material.color.set(red ? 0x8a2a20 : 0x8796a6); });
    },
    get ok() { return !lost; },
    render,
  };
}
