// Dopo un aggiornamento (navigate-aggiorna, Setup → Sistema) la pagina si ricarica da sola, sullo
// schermo del Pi e sui tablet: ogni 20 s si guarda version.json e, se è cambiato, si ricarica.
// Non mentre si scrive in un campo (si riprova al giro dopo).

let first = null;

async function check() {
  let txt = null;
  try {
    const r = await fetch('version.json', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
    if (r.ok) txt = (await r.text()).trim();
  } catch { /* core che si riavvia: si riprova */ }
  if (!txt) return;
  if (first === null) { first = txt; return; }
  if (txt === first) return;
  const a = document.activeElement;
  if (a && /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName)) return;
  location.reload();
}

if (!window.__ncVersionWatch) {
  window.__ncVersionWatch = true;
  check();
  setInterval(check, 20000);
}
