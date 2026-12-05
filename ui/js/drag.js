// Finestrelle spostabili col dito (pilota, telecamera verso l'allarme): si trascinano dalla
// testata, restano sempre dentro lo schermo e la posizione si ricorda per schermo
// (localStorage, chiave scelta da chi chiama). Un tocco senza trascinare chiama onTap.

function load(key) { try { return JSON.parse(localStorage.getItem(key)) || {}; } catch { return {}; } }
function save(key, v) { try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* ignorato */ } }

export function makeDraggable(el, handle, key, { onTap } = {}) {
  const st = load(key);
  handle.classList.add('drag-handle');
  function place() {
    if (el.hidden || !el.isConnected) return;
    if (!Number.isFinite(st.x) || !Number.isFinite(st.y)) {
      el.style.left = ''; el.style.top = ''; el.style.right = ''; el.style.bottom = '';
      return;
    }
    const r = el.getBoundingClientRect();
    const x = Math.max(4, Math.min(innerWidth - r.width - 4, st.x));
    const y = Math.max(4, Math.min(innerHeight - r.height - 4, st.y));
    el.style.left = `${x}px`; el.style.top = `${y}px`; el.style.right = 'auto'; el.style.bottom = 'auto';
  }
  addEventListener('resize', place);
  let drag = null, moved = false;
  handle.addEventListener('pointerdown', (e) => {
    if (e.target.closest('button')) return;
    const r = el.getBoundingClientRect();
    drag = { id: e.pointerId, dx: e.clientX - r.left, dy: e.clientY - r.top, x0: e.clientX, y0: e.clientY };
    moved = false;
    handle.setPointerCapture(e.pointerId);
  });
  handle.addEventListener('pointermove', (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    if (!moved && Math.hypot(e.clientX - drag.x0, e.clientY - drag.y0) < 6) return;
    moved = true;
    el.classList.add('dragging');
    st.x = e.clientX - drag.dx; st.y = e.clientY - drag.dy;
    place();
  });
  const end = (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    drag = null;
    el.classList.remove('dragging');
    if (moved) { const r = el.getBoundingClientRect(); st.x = r.left; st.y = r.top; save(key, st); }
    else if (!e.target.closest('button')) onTap?.();
  };
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
  return {
    place: () => requestAnimationFrame(place),
    get: (k) => st[k],
    set: (k, v) => { st[k] = v; save(key, st); },
  };
}
