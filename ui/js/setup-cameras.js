// Setup → Telecamere: le telecamere IP di bordo (per esempio Tapo) che il core legge in RTSP e
// mostra nella pagina Telecamere. Nome, indirizzo e qualità si salvano con "Salva"; utente e
// password dell'"account telecamera" si mandano a parte (PUT /api/v1/setup/camera-login), restano
// solo sul Raspberry e non tornano mai indietro: qui si vede solo se ci sono.

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const slug = (s) => String(s || '').toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 24) || 'cam';

export function defaultCameras() { return { list: [] }; }

export function initCameras(io) {
  const root = $('#su-cameras');
  let st = null;          // ultima lettura di /api/v1/cameras
  let saved = new Set();  // id già salvati nel core (solo per questi si può dare la password)

  function stateText(id) {
    if (!saved.has(id)) return ['salva per provarla', 'warn'];
    const c = st?.cameras?.find((x) => x.id === id);
    if (st && st.ffmpeg === false) return ['manca ffmpeg sul Raspberry', 'warn'];
    if (!c) return ['—', ''];
    if (!c.login) return ['manca utente e password', 'warn'];
    if (c.state === 'live') return ['✓ video in arrivo', 'good'];
    if (c.state === 'error') return [c.error || 'non risponde', 'warn'];
    if (c.state === 'starting') return ['collegamento…', ''];
    return ['pronta (si accende quando qualcuno la guarda)', 'good'];
  }

  function render() {
    const l = io.get().list;
    $('#cam-list').innerHTML = l.length ? l.map((c, i) => `
      <div class="su-card cam-card" data-i="${i}">
        <div class="cam-row">
          <label class="su-field"><span>Nome</span><input data-k="name" type="text" maxlength="30" value="${esc(c.name)}" placeholder="Prua"></label>
          <label class="su-field"><span>Indirizzo (IP)</span><input data-k="host" type="text" spellcheck="false" autocapitalize="off" maxlength="64" value="${esc(c.host)}" placeholder="192.168.10.35"></label>
          <label class="su-field cam-q"><span>Qualità</span><select data-k="quality">
            <option value="low" ${c.quality !== 'high' ? 'selected' : ''}>Leggera (consigliata)</option>
            <option value="high" ${c.quality === 'high' ? 'selected' : ''}>Alta (piena risoluzione)</option></select></label>
        </div>
        <div class="cam-row">
          <label class="su-field cam-mount"><span>Angolo di installazione</span><input data-k="mount" data-num="1" type="number" inputmode="numeric" min="0" max="359" step="1" value="${Math.round(c.mount || 0)}"></label>
          <span class="su-note muted cam-mount-help">Dove guarda la telecamera (al centro, se ha il brandeggio), in gradi dalla prua: 0° prua, 90° dritta, 180° poppa, 270° sinistra.</span>
          <span class="cam-checks">
            <label class="su-check cam-ptz-check"><input data-k="ptz" type="checkbox" ${c.ptz ? 'checked' : ''}> <span>Ha il brandeggio (si può girare)</span></label>
            <label class="su-check cam-ptz-check"><input data-k="detect" type="checkbox" ${c.detect ? 'checked' : ''}> <span>Riconoscimento oggetti (Hailo)</span></label>
            <label class="su-check cam-ptz-check cam-det-always" ${c.detect ? '' : 'hidden'}><input data-k="detectAlways" type="checkbox" ${c.detectAlways ? 'checked' : ''}> <span>Riconoscimento anche a finestra chiusa</span></label>
          </span>
        </div>
        <div class="cam-row cam-pan" ${c.ptz ? '' : 'hidden'}>
          <label class="su-field"><span>Brandeggio: da (gradi)</span><input data-k="panMin" data-num="raw" type="number" inputmode="numeric" min="-720" max="720" step="1" value="${Math.round(c.panMin ?? -180)}"></label>
          <label class="su-field"><span>a (gradi)</span><input data-k="panMax" data-num="raw" type="number" inputmode="numeric" min="-720" max="720" step="1" value="${Math.round(c.panMax ?? 180)}"></label>
          <label class="su-check cam-ptz-check"><input data-k="autoAlarm" type="checkbox" ${c.autoAlarm ? 'checked' : ''}> <span>Si gira da sola verso gli allarmi</span></label>
          <label class="su-check cam-ptz-check"><input data-k="panReverse" type="checkbox" ${c.panReverse ? 'checked' : ''}> <span>Gira al contrario</span></label>
          <span class="su-note muted cam-mount-help">Quanto gira, rispetto all'angolo di installazione (negativo a sinistra). Per esempio da −270 a +90. Se il cono della pagina Telecamere va a sinistra quando la giri a dritta, spunta "Gira al contrario".</span>
        </div>
        <div class="cam-row cam-pan" ${c.ptz ? '' : 'hidden'}>
          <button class="set-btn" data-act="setcenter" ${saved.has(c.id) ? '' : 'disabled'}>Questa è la prua</button>
          <span class="su-note muted cam-mount-help">${c.bowX != null ? '<b>Tarata.</b> ' : ''}Dalla pagina Telecamere gira la telecamera dritta verso l'angolo di installazione con l'orizzonte a metà immagine, poi premi qui: "Centro" e gli allarmi useranno questa posizione.</span>
        </div>
        <div class="cam-row">
          <label class="su-field"><span>Utente della telecamera</span><input data-login="user" type="text" autocomplete="off" spellcheck="false" autocapitalize="off" maxlength="64" placeholder="${saved.has(c.id) ? 'non cambiato' : 'prima salva la telecamera'}" ${saved.has(c.id) ? '' : 'disabled'}></label>
          <label class="su-field"><span>Password della telecamera</span><input data-login="pass" type="password" autocomplete="new-password" maxlength="64" ${saved.has(c.id) ? '' : 'disabled'}></label>
          <button class="set-btn" data-act="login" ${saved.has(c.id) ? '' : 'disabled'}>Salva accesso</button>
        </div>
        <div class="cam-row cam-foot">
          <span class="su-state" data-state="${esc(c.id)}">…</span>
          <span class="cam-actions">
            <button class="set-btn" data-act="test" ${saved.has(c.id) ? '' : 'disabled'}>Prova</button>
            <button class="set-btn danger" data-act="del">Togli</button>
          </span>
        </div>
        <img class="cam-test" alt="" hidden>
      </div>`).join('') : '<p class="muted su-note">Nessuna telecamera. Aggiungine una qui sotto.</p>';
    paint();
  }
  function paint() {
    for (const c of io.get().list) {
      const el = root.querySelector(`[data-state="${CSS.escape(c.id)}"]`); if (!el) continue;
      const [t, k] = stateText(c.id); el.textContent = t; el.className = `su-state ${k}`;
    }
  }
  async function refresh() {
    try { const r = await io.api('GET', '/api/v1/cameras'); st = r.ok ? r.json : null; } catch { st = null; }
    paint();
    recs();
  }
  // Registrazioni per l'addestramento: elenco, scarica (zip dei fotogrammi), elimina.
  async function recs() {
    const el = $('#cam-recs'); if (!el) return;
    let j = null;
    try { const r = await io.api('GET', '/api/v1/recordings'); j = r.ok ? r.json : null; } catch { /* niente */ }
    const l = j?.recordings || [];
    el.innerHTML = (l.length ? l.map((r) => `
      <div class="cam-rec-row">
        <span><b>${esc(r.name)}</b> · ${r.frames} fotogrammi · ${String(r.mb).replace('.', ',')} MB${r.recording ? ' · <span class="warn">in corso</span>' : ''}</span>
        <span class="cam-actions">
          <a class="set-btn" href="/api/v1/recordings/${encodeURIComponent(r.name)}.zip" download>Scarica</a>
          <button class="set-btn danger" data-rec-del="${esc(r.name)}" ${r.recording ? 'disabled' : ''}>Elimina</button>
        </span>
      </div>`).join('') : '<p class="muted su-note">Nessuna registrazione.</p>')
      + (j?.free_mb != null ? `<p class="muted-s">Liberi sul Raspberry: ${(j.free_mb / 1024).toFixed(1).replace('.', ',')} GB</p>` : '');
  }

  root.addEventListener('input', (e) => {
    const card = e.target.closest('[data-i]'), k = e.target.dataset.k;
    if (!card || !k) return;
    const el = e.target;
    io.get().list[+card.dataset.i][k] = el.type === 'checkbox' ? el.checked
      : el.dataset.num === 'raw' ? Math.max(-720, Math.min(720, Math.round(Number(el.value) || 0)))
      : el.dataset.num ? ((Math.round(Number(el.value) || 0) % 360) + 360) % 360 : el.value;
    if (k === 'detect') card.querySelectorAll('.cam-det-always').forEach((r) => { r.hidden = !el.checked; });
    if (k === 'ptz') card.querySelectorAll('.cam-pan').forEach((r) => { r.hidden = !el.checked; });
    io.dirty();
  });
  root.addEventListener('click', async (e) => {
    const b = e.target.closest('button'); if (!b) return;
    if (b.dataset.recDel) {
      if (!(await io.confirm(`Eliminare la registrazione ${b.dataset.recDel}? I fotogrammi si perdono.`, "Elimina"))) return;
      const r = await io.api('DELETE', `/api/v1/recordings/${encodeURIComponent(b.dataset.recDel)}`).catch(() => null);
      io.msg(r?.ok ? 'Registrazione eliminata' : (r?.json?.error || 'Non eliminata'), r?.ok ? 'good' : 'bad');
      recs(); return;
    }
    if (b.id === 'cam-add') {
      const l = io.get().list, name = l.length ? `Telecamera ${l.length + 1}` : 'Prua';
      l.push({ id: '', name, host: '', port: 554, quality: 'low', mount: l.length ? 180 : 0, ptz: false, detect: false, detectAlways: false, panMin: -180, panMax: 180, autoAlarm: false });
      io.dirty(); render(); return;
    }
    const card = b.closest('[data-i]'); if (!card) return;
    const i = +card.dataset.i, c = io.get().list[i];
    if (b.dataset.act === 'del') { io.get().list.splice(i, 1); io.dirty(); render(); return; }
    if (b.dataset.act === 'login') {
      const user = card.querySelector('[data-login="user"]').value.trim(), pass = card.querySelector('[data-login="pass"]').value;
      const r = await io.api('PUT', '/api/v1/setup/camera-login', { id: c.id, user, pass }).catch(() => null);
      card.querySelector('[data-login="pass"]').value = '';
      io.msg(r?.ok ? (user ? 'Accesso salvato sul Raspberry' : 'Accesso tolto') : (r?.json?.error || 'Non salvato'), r?.ok ? 'good' : 'bad');
      refresh(); return;
    }
    if (b.dataset.act === 'setcenter') {
      b.disabled = true;
      const r = await io.api('POST', `/api/v1/cameras/${encodeURIComponent(c.id)}/ptz`, { act: 'setcenter' }).catch(() => null);
      b.disabled = false;
      if (r?.ok) { c.bowX = r.json.bowX; c.horizonY = r.json.horizonY; render(); }
      io.msg(r?.ok ? `${c.name}: prua e orizzonte ricordati` : (r?.json?.error || 'Non riuscito: la telecamera risponde?'), r?.ok ? 'good' : 'bad');
      return;
    }
    if (b.dataset.act === 'test') {
      const img = card.querySelector('.cam-test');
      img.hidden = false; img.alt = 'collegamento…';
      img.onerror = () => { img.hidden = true; refresh(); };
      img.onload = () => refresh();
      img.src = `/api/v1/cameras/${encodeURIComponent(c.id)}/snapshot.jpg?t=${Date.now()}`;
    }
  });

  // Controllo prima di salvare: nome e indirizzo, id stabili e unici.
  function check() {
    const l = io.get().list, used = new Set();
    for (const c of l) {
      c.name = String(c.name || '').trim(); c.host = String(c.host || '').trim();
      if (!c.name) return 'Ogni telecamera ha bisogno di un nome';
      if (c.ptz && !((c.panMax ?? 180) - (c.panMin ?? -180) >= 10)) return `Brandeggio di "${c.name}": "a" deve essere più grande di "da"`;
      if (!/^[A-Za-z0-9.-]{1,64}$/.test(c.host)) return `Indirizzo non valido per "${c.name}" (per esempio 192.168.10.35)`;
      if (!c.id) { let id = slug(c.name), n = 2; while (used.has(id) || l.some((x) => x !== c && x.id === id)) id = `${slug(c.name).slice(0, 20)}-${n++}`; c.id = id; }
      used.add(c.id);
    }
    return '';
  }
  function setSaved(list) { saved = new Set((list || []).map((c) => c.id)); }
  return { render: () => { render(); refresh(); }, refresh, check, setSaved };
}
