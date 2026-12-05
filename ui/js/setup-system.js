// Setup → Sistema → Aggiornamenti (fase 7). Il core passa la richiesta a navigate-aggiorna
// (POST /api/v1/system/update); lo stato arriva da GET /api/v1/system/update. Durante
// l'installazione il core si riavvia: la pagina continua a chiedere finché non risponde.

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

const FASI = {
  fatto: ['good', '✓'], aggiornato: ['good', '✓'], disponibile: ['warn', '●'],
  scarico: ['', '…'], prova: ['', '…'], errore: ['bad', '✕'],
};

export function initSystem(io) {
  const root = $('#su-system');
  let st = null;
  let timer = null;

  async function refresh() {
    let r = null;
    try { r = await io.api('GET', '/api/v1/system/update'); } catch { r = null; }
    st = r?.ok ? r.json : null;
    render();
    const busy = st && (st.pending || ['scarico', 'prova'].includes(st.state?.fase));
    clearTimeout(timer);
    // mentre lavora (o mentre il core riparte) si ricontrolla spesso
    if (busy || !st) timer = setTimeout(refresh, 2000);
  }

  function render() {
    const el = root.querySelector('#sy-update');
    if (!st) { el.innerHTML = '<p class="muted">Il core non risponde (forse si sta riavviando con la versione nuova)…</p>'; return; }
    if (!st.available) {
      el.innerHTML = '<p class="muted">Gli aggiornamenti non sono installati su questo sistema: sul Raspberry lancia <code>./deploy/raspberry-pi/install.sh</code> una volta.</p>';
      return;
    }
    const s = st.state || {};
    const [cls, mark] = FASI[s.fase] || ['', ''];
    const when = s.quando ? new Date(s.quando).toLocaleString('it-IT', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }) : '';
    const busy = st.pending || ['scarico', 'prova'].includes(s.fase);
    el.innerHTML = `
      <div class="sy-row"><span>Versione in uso</span><b>${esc(st.version || '—')}</b></div>
      <div class="sy-row"><span>Canale degli aggiornamenti</span><b>${esc(st.channel || 'main')}</b></div>
      <div class="sy-row"><span>Versione precedente</span><b>${esc(st.previous || '—')}</b></div>
      <div class="sy-row"><span>Ultima operazione</span><span class="su-msg ${cls}">${s.messaggio ? `${mark} ${esc(s.messaggio)}${when ? ` · ${when}` : ''}` : '—'}</span></div>
      <div class="sy-btns">
        <button class="set-btn" data-act="check" ${busy ? 'disabled' : ''}>Controlla</button>
        <button class="set-btn primary" data-act="install" ${busy ? 'disabled' : ''}>Installa l'ultima versione</button>
        <button class="set-btn" data-act="back" ${busy || !st.previous ? 'disabled' : ''}>Torna alla precedente</button>
      </div>
      ${busy ? '<p class="muted">Sto lavorando: durante l\'installazione lo schermo si ricarica da solo.</p>' : ''}`;
  }

  root.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-act]');
    if (!b) return;
    const action = b.dataset.act;
    if (action !== 'check' && !(await io.confirm(action === 'install'
      ? 'Installare l\'ultima versione? Il core si riavvia (qualche secondo senza dati); se la versione nuova non parte, torna da sola a quella di adesso.'
      : 'Tornare alla versione precedente? Il core si riavvia.'))) return;
    let r = null;
    try { r = await io.api('POST', '/api/v1/system/update', { action }); } catch { r = null; }
    if (!r?.ok) { io.msg(r?.json?.error || 'Richiesta non inviata', 'bad'); return; }
    io.msg('');
    setTimeout(refresh, 800);
  });

  return { refresh, render };
}
