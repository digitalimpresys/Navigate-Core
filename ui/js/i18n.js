// Lingua dell'interfaccia: italiano (testo originale) o inglese. La scelta è per schermo,
// come il tema (localStorage nc.lang). In inglese:
// - i testi fissi passano da t() o T`...`;
// - i testi già nella pagina, e quelli che il codice scrive dopo, sono tradotti da un
//   osservatore del DOM che cerca il testo esatto nel dizionario (o un modello con numeri).
// Se una traduzione manca resta il testo italiano: mai uno spazio vuoto.
import { EN, PATTERNS } from './i18n-en.js';

const KEY = 'nc.lang';
export const LANGS = [['it', 'Italiano'], ['en', 'English']];
export let lang = 'it';
try { if (localStorage.getItem(KEY) === 'en') lang = 'en'; } catch { /* storage non disponibile */ }
const escH = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
/** Testo scritto da una persona (nomi, messaggi): in HTML, escapato e mai tradotto. */
export const keep = (s) => `<bdi data-i18n-skip>${escH(s)}</bdi>`;
export const LOCALE = lang === 'en' ? 'en-GB' : 'it-IT';
document.documentElement.lang = lang;

/** Cambia lingua: la pagina si ricarica (allarmi e comandi stanno nel core, non si perdono). */
export function setLang(l) {
  try { localStorage.setItem(KEY, l === 'en' ? 'en' : 'it'); } catch { /* niente */ }
  location.reload();
}

const LETTERS = /[A-Za-zÀ-ÿ]{2}/;

function lookup(s) {
  if (Object.hasOwn(EN, s)) return EN[s];
  for (const [re, rep] of PATTERNS) {
    if (re.test(s)) return s.replace(re, rep);
  }
  return undefined;
}

// Un pezzo: testo esatto, oppure senza punteggiatura ai lati ("· ", ": ", "(...)", ".").
function piece(p) {
  const x = lookup(p);
  if (x !== undefined) return x;
  const m = p.match(/^([\s·:;,(—✓●✕•!-]*)(.*?)([\s:.,;!?)]*)$/s);
  if (m && m[2] && (m[1] || m[3]) && LETTERS.test(m[2])) {
    const y = lookup(m[2]);
    if (y !== undefined) return m[1] + y + m[3];
  }
  return undefined;
}

/** Traduzione di una frase (o di più frasi unite da " · "); senza traduzione resta com'è. */
export function t(s) {
  if (lang !== 'en' || s == null) return s;
  const str = String(s);
  const core = str.trim();
  // "e" e "o" da sole tra due parti in grassetto o codice
  if (core === 'e' || core === 'o') return str.replace(core, core === 'e' ? 'and' : 'or');
  if (!core || !LETTERS.test(core)) return str;
  let out = piece(core);
  if (out === undefined && core.includes('·')) {
    const parts = core.split(/(\s*·\s*)/);
    const tr = parts.map((p, i) => (i % 2 ? p : (/[A-Za-zÀ-ÿ]/.test(p) ? piece(p.trim()) ?? p : p)));
    if (tr.some((x, i) => x !== parts[i])) out = tr.join('');
  }
  if (out === undefined) return str;
  return core === str ? out : str.replace(core, out);
}

/** Modello con valori: T`Persona ${n} a bordo` cerca "Persona {0} a bordo" nel dizionario. */
export function T(strings, ...vals) {
  const key = strings.reduce((a, s, i) => a + (i ? `{${i - 1}}` : '') + s, '');
  const tpl = lang === 'en' && Object.hasOwn(EN, key) ? EN[key] : key;
  return tpl.replace(/\{(\d+)\}/g, (m, i) => (+i < vals.length ? vals[+i] : m));
}

// ---------- Traduzione automatica del DOM ----------
const ATTRS = ['title', 'placeholder', 'aria-label', 'alt'];
const SKIP = new Set(['SCRIPT', 'STYLE', 'TEXTAREA']);

// Testo già tradotto da noi: non si ritraduce (niente cicli, niente doppia traduzione).
const done = new WeakMap();
function trText(n) {
  const p = n.parentNode;
  if (!p || SKIP.has(p.nodeName) || p.closest?.('[data-i18n-skip]')) return;
  const d = n.data;
  if (done.get(n) === d || (!LETTERS.test(d) && !/^\s*[eo]\s*$/.test(d))) return;
  const x = t(d);
  done.set(n, x);
  if (x !== d) n.data = x;
}

const doneAttr = new WeakMap();
function trEl(el) {
  if (el.nodeType !== 1 || SKIP.has(el.nodeName) || el.closest('[data-i18n-skip]')) return;
  if (el.hasAttribute('data-i18n-noattr')) return;
  let mem = doneAttr.get(el);
  for (const a of ATTRS) {
    const v = el.getAttribute(a);
    if (!v || !LETTERS.test(v) || mem?.[a] === v) continue;
    const x = t(v);
    if (!mem) doneAttr.set(el, mem = {});
    mem[a] = x;
    if (x !== v) el.setAttribute(a, x);
  }
  if (el.nodeName === 'INPUT' && (el.type === 'button' || el.type === 'submit') && el.value) {
    const x = t(el.value); if (x !== el.value) el.value = x;
  }
}

function walk(root) {
  if (root.nodeType === 3) { trText(root); return; }
  if (root.nodeType !== 1 && root.nodeType !== 9 && root.nodeType !== 11) return;
  if (root.nodeType === 1) trEl(root);
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
  for (let n = w.nextNode(); n; n = w.nextNode()) n.nodeType === 3 ? trText(n) : trEl(n);
}

if (lang === 'en') {
  document.title = t(document.title);
  walk(document.documentElement);
  new MutationObserver((list) => {
    for (const m of list) {
      if (m.type === 'characterData') trText(m.target);
      else if (m.type === 'attributes') trEl(m.target);
      else m.addedNodes.forEach(walk);
    }
  }).observe(document.documentElement, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ATTRS });
}
