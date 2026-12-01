// La nostra barca vista da poppa per la schermata Strada: lo stesso modello 3D della Home,
// disegnato solo quando cambia qualcosa (sbandamento, vele, dimensioni), non a ogni fotogramma.
import * as THREE from 'three';
import { buildSailboat } from './boat3d.js';

export function createSternView(canvas) {
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.5));
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.1;
  // Solo l'opera morta: deriva e timone sott'acqua non si vedono.
  renderer.clippingPlanes = [new THREE.Plane(new THREE.Vector3(0, 1, 0), -0.05)];

  const scene = new THREE.Scene();
  scene.add(new THREE.HemisphereLight(0xdfefff, 0x1a2633, 0.9));
  const sun = new THREE.DirectionalLight(0xffffff, 1.3);
  sun.position.set(-10, 26, 18);
  scene.add(sun);

  const m = buildSailboat();
  scene.add(m.boat);
  // Da dietro e un po' dall'alto: specchio di poppa in primo piano, prua lontana.
  const camera = new THREE.PerspectiveCamera(27, 1, 0.5, 200);
  camera.position.set(0, 5.2, 31);
  camera.lookAt(0, 5.6, -3);

  let roll = 0, boom = 0, jib = 0, w = 0, h = 0, last = '';
  function render() {
    const r = canvas.getBoundingClientRect();
    if (r.width < 10 || r.height < 10) return;
    const key = `${r.width}x${r.height} ${roll.toFixed(3)} ${boom.toFixed(3)} ${jib.toFixed(3)}`;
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
    renderer.render(scene, camera);
  }

  return {
    /** rollRad: null se non si deve inclinare; awaRad: null se il vento non c'è (vele al centro). */
    set({ rollRad, awaRad }) {
      roll = Number.isFinite(rollRad) ? Math.max(-0.6, Math.min(0.6, rollRad)) : 0;
      if (Number.isFinite(awaRad)) {
        // Vento da dritta (awa > 0): vele a sinistra; più largo il vento, più aperte le vele.
        const a = Math.abs(Math.atan2(Math.sin(awaRad), Math.cos(awaRad)));
        const side = Math.sin(awaRad) >= 0 ? -1 : 1;
        boom = side * Math.min(1.25, Math.max(0.12, a * 0.5));
        jib = side * Math.min(0.75, Math.max(0.1, a * 0.3));
      } else { boom = 0; jib = 0; }
    },
    render,
  };
}
