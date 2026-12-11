// Vista "AIS": le navi con trasponder AIS vicine. Niente chat (l'AIS non ha messaggi tra
// diportisti): per parlarci si usa il VHF di bordo, con l'MMSI per una chiamata DSC.

import * as store from './store.js';
import { keep, LOCALE, t as tr, lang } from './i18n.js';
const L = (it, en) => (lang === 'en' ? en : it);
import { lookAt } from './map.js';

const $ = (s, el = document) => el.querySelector(s);
const D2R = Math.PI / 180;
const MOVING_MS = 0.5 * 0.514444;
const nf = (v, d) => Number(v).toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d });
const deg = (r) => `${String(Math.round(((r / D2R) + 360) % 360)).padStart(3, '0')}°`;

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const nm = 2 * 6371000 * Math.asin(Math.sqrt(h)) / 1852;
  const brg = Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl));
  return { nm, brg };
}
const nameOf = (t) => t.name || `MMSI ${t.mmsi}`;

export function createAisView(root, { onCount } = {}) {
  const list = $('#ais-list', root), detail = $('#ais-detail', root);
  detail.addEventListener('click', (e) => { const b = e.target.closest('[data-look]'); if (b) lookAt({ mmsi: +b.dataset.look }); });
  let sel = null;

  function ships() {
    const own = store.get('nav.position');
    return (store.get('ais.targets') || []).filter((t) => t.src === 'ais' && Number.isFinite(t.lat))
      .map((t) => ({ t, d: own && Number.isFinite(own.lat) ? distBrg(own, t) : null }))
      .sort((a, b) => (b.t.alarm ? 1 : 0) - (a.t.alarm ? 1 : 0) || (a.d?.nm ?? 1e9) - (b.d?.nm ?? 1e9));
  }

  function renderList(all) {
    list.innerHTML = all.length ? all.map(({ t, d }) => `<button class="bt-row${String(t.mmsi) === sel ? ' on' : ''}${t.alarm ? ' alarm' : ''}" data-mmsi="${t.mmsi}">
        <span class="bt-name">${keep(nameOf(t))}${t.lora ? ' <span class="muted-s">· anche LoRa</span>' : ''}</span>
        <span class="bt-sub">${d ? `${nf(d.nm, 2)} NM · ${deg(d.brg)}` : 'posizione barca non nota'}${t.sog > MOVING_MS ? ` · ${nf(t.sog * 1.943844, 1)} kn` : ' · ferma'}${t.alarm ? ' · <b class="bad">rischio collisione</b>' : ''}</span></button>`).join('')
      : '<div class="rt-empty">Nessuna nave AIS ricevuta</div>';
  }

  function renderDetail(all) {
    const cur = all.find((x) => String(x.t.mmsi) === sel) || all[0];
    if (!cur) { detail.innerHTML = '<div class="bt-head">Navi AIS</div><p class="muted">Le navi compaiono qui quando il ricevitore AIS le sente. Con l\'AIS non si scrivono messaggi: per parlare con una nave si usa il VHF di bordo.</p>'; return; }
    const { t, d } = cur;
    const rows = [['MMSI', t.mmsi]];
    if (t.callsign) rows.push(['Nominativo', t.callsign]);
    if (t.kind) rows.push(['Tipo', `${tr(t.kind)}${t.cls ? ` · ${L('classe', 'class')} ${t.cls}` : ''}`]);
    else if (t.cls) rows.push(['Classe', t.cls]);
    if (Number.isFinite(t.sog)) rows.push(['Velocità', `${nf(t.sog * 1.943844, 1)} kn`]);
    if (Number.isFinite(t.cog) && t.sog > MOVING_MS) rows.push(['Rotta', deg(t.cog)]);
    if (Number.isFinite(t.heading)) rows.push(['Prua', deg(t.heading)]);
    if (d) rows.push(['Distanza', `${nf(d.nm, 2)} NM · ${L('rilevamento', 'bearing')} ${deg(d.brg)}`]);
    if (t.cpaValid && t.tcpa > 0) {
      rows.push(['CPA', `${nf(t.cpa, 2)} NM (${Math.round(t.cpa * 1852)} m)`]);
      rows.push(['TCPA', t.tcpa < 60 ? `${Math.round(t.tcpa)} s` : `${Math.round(t.tcpa / 60)} min`]);
    } else rows.push(['CPA', L('si allontana o è ferma', 'moving away or stopped')]);
    if (Number.isFinite(t.ageS)) rows.push(['Ultimo dato', t.ageS < 60 ? `${t.ageS} ${L('s fa', 's ago')}` : `${Math.round(t.ageS / 60)} ${L('min fa', 'min ago')}`]);
    detail.innerHTML = `<div class="bt-head">${keep(nameOf(t))}${t.sim ? ' <span class="muted-s">(simulata)</span>' : ''}</div>
      ${t.alarm ? '<p class="tc-alarm"><b>RISCHIO COLLISIONE</b></p>' : ''}
      <table class="tc-table">${rows.map(([k, v]) => `<tr><td>${k}</td><td><b>${keep(String(v))}</b></td></tr>`).join('')}</table>
      <div class="ais-vhf"><b>Per chiamarla usa il VHF di bordo</b>: canale 16${t.callsign ? `, nominativo ${keep(t.callsign)}` : ''}, oppure chiamata DSC individuale all'MMSI <b>${t.mmsi}</b>.${t.lora ? ' Questa barca ha anche LoRa: puoi scriverle dalla chat LoRa.' : ''}</div>
      <div class="sp-btns"><button class="set-btn" data-look="${t.mmsi}">📷 Guarda con la telecamera</button></div>`;
  }

  function render() {
    const all = ships();
    onCount?.(all.filter((x) => x.t.alarm).length);
    if (!root.classList.contains('active')) return;
    renderList(all); renderDetail(all);
  }
  list.addEventListener('click', (e) => {
    const b = e.target.closest('[data-mmsi]'); if (!b) return;
    sel = b.dataset.mmsi; render();
  });
  let last = 0;
  store.onUpdate(() => { if (Date.now() - last < 1500) return; last = Date.now(); render(); });
  return { show: () => { last = 0; render(); }, select: (mmsi) => { sel = String(mmsi); last = 0; render(); } };
}
