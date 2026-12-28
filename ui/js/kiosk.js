// Uscita dal kiosk al desktop del Raspberry, senza tastiera:
import "./version-watch.js";
// - pulsante "Esci al desktop" in Plancia > Impostazioni
// - pressione lunga (1,5 s) sul logo Navigate in alto a sinistra, da qualsiasi pagina
// Il comando va al server locale, che fa chiudere Chromium allo script del kiosk.

let dialog;

function ensureDialog() {
  if (dialog) return dialog;
  dialog = document.createElement('div');
  dialog.className = 'kiosk-dialog';
  dialog.innerHTML = `
    <div class="kd-box glass" role="dialog" aria-modal="true" aria-labelledby="kd-title">
      <h2 id="kd-title">Uscire al desktop?</h2>
      <p id="kd-text">L'infotainment si chiude e torni al desktop del Raspberry. Per riaprirlo: menu &gt; Accessori &gt; Navigate Core Major, oppure riavvia.</p>
      <div class="kd-btns">
        <button class="kd-cancel">Annulla</button>
        <button class="kd-ok">Esci al desktop</button>
      </div>
    </div>`;
  document.body.appendChild(dialog);
  dialog.querySelector('.kd-cancel').addEventListener('click', () => dialog.classList.remove('open'));
  dialog.addEventListener('click', (e) => { if (e.target === dialog) dialog.classList.remove('open'); });
  dialog.querySelector('.kd-ok').addEventListener('click', async () => {
    const text = dialog.querySelector('#kd-text');
    try {
      const r = await fetch('/api/v1/kiosk/exit', { method: 'POST' });
      if (!r.ok) throw new Error(String(r.status));
      text.textContent = 'Chiusura in corso…';
    } catch {
      text.textContent = 'Comando non disponibile qui: funziona solo sullo schermo di bordo, con il server installato da install.sh.';
    }
  });
  return dialog;
}

export function askExitToDesktop() {
  const d = ensureDialog();
  d.querySelector('#kd-text').textContent = "L'infotainment si chiude e torni al desktop del Raspberry. Per riaprirlo: menu > Accessori > Navigate Core Major, oppure riavvia.";
  d.classList.add('open');
}

export function initKioskExit() {
  const brand = document.querySelector('.brand');
  if (brand) {
    let timer;
    const cancel = () => { clearTimeout(timer); brand.classList.remove('pressing'); };
    brand.addEventListener('pointerdown', () => {
      brand.classList.add('pressing');
      timer = setTimeout(() => { cancel(); askExitToDesktop(); }, 1500);
    });
    ['pointerup', 'pointerleave', 'pointercancel'].forEach((t) => brand.addEventListener(t, cancel));
    brand.addEventListener('contextmenu', (e) => e.preventDefault());
  }
  document.querySelectorAll('[data-action="exit-desktop"]').forEach((b) => b.addEventListener('click', askExitToDesktop));
}
