// Setup → Attivazione. Navigate Core Major parte in dimostrazione: per usarlo a bordo serve il codice
// di attivazione, valido solo per questo Raspberry. GET /api/v1/licenza dà lo stato e il codice
// del Pi; POST /api/v1/licenza { code, name, accept, confirms } attiva (prima volta: con le
// condizioni d'uso), { code } rinnova, { renewUrl } cambia l'indirizzo del rinnovo automatico.

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const dmy = (iso) => (iso ? iso.split('-').reverse().join('/') : '—');

// Le conferme devono essere tante quante CONFIRMS in core/src/licenza.rs.
export const CONFIRMS = [
  'Ho inserito nel Setup i dati della mia barca (nome, misure, pescaggio): quelli di fabbrica erano solo un esempio.',
  'Ho impostato e controllato impianto elettrico, ingressi, uscite e pannello come sono davvero a bordo, e provato ogni interruttore.',
  'Ho controllato sensori, allarmi, telecamere e mappe e le soglie degli allarmi sono adatte alla mia barca.',
  'So che Navigate Core Major è un aiuto alla navigazione: a bordo tengo le carte nautiche ufficiali e la responsabilità della condotta resta del comandante.',
];

export const TERMS = `
<p><b>Condizioni d'uso di Navigate Core Major</b> (versione 1)</p>
<ol>
  <li>Navigate Core Major è un sistema di aiuto alla navigazione e alla gestione della barca. Non sostituisce le carte nautiche ufficiali, gli strumenti di bordo obbligatori, la guardia e il buon senso marinaresco.</li>
  <li>Mappe, profondità, segnali, dati AIS, meteo, previsioni, allarmi e riconoscimento con le telecamere possono essere incompleti, in ritardo o sbagliati. Le decisioni di navigazione restano sempre del comandante.</li>
  <li>Chi attiva Navigate Core Major dichiara di aver impostato e controllato tutte le impostazioni per la propria barca (impianto elettrico, ingressi e uscite, pannello, sensori, allarmi, telecamere). Le impostazioni di fabbrica sono solo un esempio dimostrativo e non vanno usate così come sono.</li>
  <li>I comandi delle uscite (luci, pompe, servizi) agiscono sull'impianto della barca: il collegamento elettrico va fatto a regola d'arte da personale qualificato, con le protezioni previste. Il venditore non risponde di danni dovuti a collegamenti o impostazioni sbagliate.</li>
  <li>Il codice di attivazione vale solo per questo Raspberry e fino alla data indicata. Alla scadenza navigazione, allarmi e pannello continuano a funzionare; il Setup non salva più modifiche fino al rinnovo.</li>
  <li>Il software si fornisce così com'è. Nei limiti consentiti dalla legge, il venditore non risponde di danni diretti o indiretti dovuti all'uso o al mancato funzionamento di Navigate Core Major.</li>
</ol>`;

export function initLicenza(io) {
  const root = $('#su-licenza');
  let st = null;
  let busy = false;

  async function refresh() {
    let r = null;
    try { r = await io.api('GET', '/api/v1/licenza'); } catch { r = null; }
    st = r?.ok ? r.json : null;
    render();
  }

  function stateLine() {
    if (!st) return '<p class="muted">Il core non risponde…</p>';
    if (!st.enforced) return '<p class="su-state good">✓ Questa versione non chiede il codice di attivazione.</p>';
    const n = st.serial != null ? ` · codice n. ${esc(st.serial)}` : '';
    switch (st.state) {
      case 'valid': return `<p class="su-state good">✓ Attivato fino al ${dmy(st.expires)} (${st.daysLeft} giorni)${n}</p>`;
      case 'expiring': return `<p class="su-state warn">● Il codice scade il ${dmy(st.expires)}: mancano ${st.daysLeft} giorni. Chiedi il rinnovo e incolla qui il codice nuovo${n}</p>`;
      case 'expired': return `<p class="su-state bad">✕ Il codice è scaduto il ${dmy(st.expires)}. Navigazione, allarmi e pannello funzionano, ma il Setup non salva più finché non incolli un codice nuovo${n}</p>`;
      default: return '<p class="su-state warn">● Non attivato: Navigate Core Major resta in modalità dimostrazione (dati simulati, scritta DEMO).</p>';
    }
  }

  function render(err, ok) {
    if (!root) return;
    const first = st && st.enforced && !(st.accepted && st.accepted.terms >= st.termsVersion);
    const acc = st?.accepted;
    root.querySelector('#li-body').innerHTML = `
      ${stateLine()}
      <div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">1</span><span>Codice di questo Raspberry</span></div>
        <p class="muted-s mp-sub">Mandalo a chi ti ha venduto Navigate Core Major: ti risponde con il codice di attivazione, che vale solo per questo Raspberry.</p>
        <div class="sp-btns"><b style="font-size:28px;letter-spacing:.12em;font-family:ui-monospace,monospace">${esc(st?.pi || '—')}</b>
          <button class="set-btn" id="li-copy" ${st?.pi ? '' : 'disabled'}>Copia</button></div>
      </div>
      <div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">2</span><span>${first ? 'Attiva Navigate Core Major' : 'Codice nuovo (rinnovo)'}</span></div>
        <label class="su-field su-span2"><span>Codice di attivazione (incollalo tutto, anche su più righe)</span>
          <textarea id="li-code" rows="3" spellcheck="false" autocapitalize="characters" style="font-family:ui-monospace,monospace;font-size:15px;min-height:84px"></textarea></label>
        ${first ? `
          <div class="li-terms su-span2" style="grid-column:1/-1;width:100%;box-sizing:border-box;max-height:260px;overflow:auto;border:1px solid var(--line);border-radius:12px;padding:4px 14px;margin:10px 0;font-size:14px">${TERMS}</div>
          ${CONFIRMS.map((t, i) => `<label class="su-check"><input type="checkbox" data-li-conf="${i}"> <span>${esc(t)}</span></label>`).join('')}
          <label class="su-check"><input type="checkbox" id="li-accept"> <span><b>Ho letto e accetto le condizioni d'uso</b> e mi prendo la responsabilità delle impostazioni.</span></label>
          <label class="su-field su-span2"><span>Nome e cognome di chi accetta (comandante o armatore)</span><input id="li-name" type="text" maxlength="80"></label>` : ''}
        <div class="sp-btns"><button class="set-btn primary" id="li-go" ${busy ? 'disabled' : ''}>${first ? 'Accetta e attiva' : 'Usa il codice nuovo'}</button>
          ${err ? `<span class="su-state bad">${esc(err)}</span>` : ''}${ok ? `<span class="su-state good">${esc(ok)}</span>` : ''}</div>
        ${acc ? `<p class="muted-s">Condizioni accettate da ${esc(acc.name)} il ${dmy(String(acc.when || '').slice(0, 10))}.</p>` : ''}
      </div>
      <div class="su-card mp-card" style="display:flex;flex-direction:column;gap:10px">
        <div class="pw-step"><span class="pw-n">3</span><span>Rinnovo automatico (facoltativo)</span></div>
        <p class="muted-s mp-sub">Una volta al mese, quando c'è Internet, il Raspberry cerca qui un codice nuovo per sé e lo usa da solo. Senza Internet non succede niente: il codice vale fino alla sua data.</p>
        <div class="sp-btns"><input id="li-url" class="set-input" type="text" placeholder="https://…" value="${esc(st?.renewUrl || '')}" style="flex:1;min-height:44px;font-size:15px;padding:0 10px;border-radius:10px">
          <button class="set-btn" id="li-url-save">Salva</button></div>
        ${st?.lastOnline ? `<p class="muted-s">Ultimo controllo riuscito: ${dmy(String(st.lastOnline).slice(0, 10))}.</p>` : ''}
      </div>`;
    root.querySelector('#li-copy')?.addEventListener('click', async () => {
      try { await navigator.clipboard.writeText(st.pi); render(null, 'Codice del Pi copiato'); } catch { render('Copia non riuscita: scrivilo a mano'); }
    });
    root.querySelector('#li-go').addEventListener('click', activate);
    root.querySelector('#li-url-save').addEventListener('click', async () => {
      let r = null;
      try { r = await io.api('POST', '/api/v1/licenza', { renewUrl: root.querySelector('#li-url').value.trim() }); } catch { r = null; }
      if (!r?.ok) return render(r?.json?.error || (r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Non salvato, riprova'));
      st = r.json.licenza; render(null, 'Indirizzo salvato');
    });
  }

  async function activate() {
    const code = root.querySelector('#li-code').value.trim();
    if (!code) return render('Incolla il codice di attivazione');
    const body = { code };
    if (root.querySelector('#li-accept')) {
      const confirms = [...root.querySelectorAll('[data-li-conf]')];
      if (confirms.some((c) => !c.checked)) return render('Spunta tutte le conferme sulle impostazioni della barca');
      if (!root.querySelector('#li-accept').checked) return render('Per attivare bisogna accettare le condizioni d\'uso');
      const name = root.querySelector('#li-name').value.trim();
      if (name.length < 3) return render('Scrivi nome e cognome di chi accetta');
      Object.assign(body, { accept: true, name, confirms: CONFIRMS });
    }
    if (busy) return;
    busy = true;
    let r = null;
    try { r = await io.api('POST', '/api/v1/licenza', body); } catch { r = null; }
    busy = false;
    if (!r?.ok) {
      render(r?.json?.error || (r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Il core non ha risposto, riprova'));
      const ta = root.querySelector('#li-code'); if (ta) ta.value = code;
      return;
    }
    st = r.json.licenza;
    render(null, `Attivato fino al ${dmy(st.expires)}: la dimostrazione è spenta.`);
  }

  return { refresh };
}
