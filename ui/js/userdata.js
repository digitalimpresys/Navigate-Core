// Waypoint e rotte salvati nel core (/api/userdata), condivisi da tutte le viste della plancia.
//
// Regole per non perdere dati:
// - finché il primo caricamento non è riuscito non si modifica niente (ready() è falso);
// - ogni salvataggio manda la revisione letta (`rev`): se nel frattempo il core o un altro schermo
//   hanno cambiato i dati, il core risponde 409, si rilegge e si riapplica la stessa modifica;
// - i salvataggi partono uno alla volta; se uno non riesce lo si dice a chi ascolta (onError).

let ud = null;          // ultimi dati letti dal core
let chain = Promise.resolve();
const listeners = new Set();
const errListeners = new Set();

const norm = (j) => ({
  ...j,
  wps: Array.isArray(j.wps) ? j.wps : [],
  routes: Array.isArray(j.routes) ? j.routes : [],
  dest: j.dest ?? null, route: j.route ?? null, leg: Number.isInteger(j.leg) ? j.leg : null,
  nextId: j.nextId || 1, nextRouteId: j.nextRouteId || 1, rev: j.rev || 0,
});

function emit() { for (const f of listeners) f(ud); }
function fail(msg) { for (const f of errListeners) f(msg); }

export const get = () => ud;
export const ready = () => ud !== null;
export function onChange(f) { listeners.add(f); return () => listeners.delete(f); }
export function onError(f) { errListeners.add(f); return () => errListeners.delete(f); }

// Una lettura alla volta, con un limite di tempo: con il disco del core lento le richieste non
// si accumulano e non occupano tutte le connessioni del browser.
let loading = null;
export function load() {
  if (!loading) loading = doLoad().finally(() => { loading = null; });
  return loading;
}
async function doLoad() {
  try {
    const r = await fetch('/api/userdata', { cache: 'no-store', signal: AbortSignal.timeout(8000) });
    if (!r.ok) throw new Error(r.status);
    const j = await r.json();
    if (j && typeof j === 'object') {
      const next = norm(j);
      const changed = !ud || JSON.stringify(next) !== JSON.stringify(ud);
      ud = next;
      if (changed) emit();
    }
    return true;
  } catch {
    return false;   // core non raggiungibile: restano i dati di prima (o nessuno, e si aspetta)
  }
}

async function post(data) {
  const r = await fetch('/api/userdata', { method: 'POST', headers: { 'Content-Type': 'text/plain' }, body: JSON.stringify(data), signal: AbortSignal.timeout(10000) });
  if (r.status === 409) return 'conflict';
  if (!r.ok) throw new Error(`errore ${r.status}`);
  const j = await r.json();
  return j.rev;
}

/**
 * Applica `fn(copia)` ai dati e salva. `fn` può essere riapplicata ai dati riletti in caso di
 * conflitto, quindi deve usare solo la copia che riceve. Se restituisce false non si salva.
 */
export function edit(fn) {
  const run = async () => {
    if (!ud) { fail('Waypoint e rotte non ancora caricati dal core: riprova tra poco.'); return false; }
    for (let attempt = 0; attempt < 3; attempt++) {
      const copy = structuredClone(ud);
      if (fn(copy) === false) return false;
      try {
        const rev = await post(copy);
        if (rev !== 'conflict') {
          copy.rev = Number.isInteger(rev) ? rev : copy.rev + 1;
          ud = norm(copy);
          emit();
          return true;
        }
      } catch {
        fail('Salvataggio non riuscito: il core non risponde. La modifica non è stata salvata.');
        await load();
        return false;
      }
      if (!(await load())) break;   // conflitto: si rilegge e si riprova sui dati nuovi
    }
    fail('Salvataggio non riuscito: i dati sono cambiati su un altro schermo. Riprova.');
    return false;
  };
  const p = chain.then(run, run);
  chain = p.catch(() => {});
  return p;
}

// Il core cambia i dati da solo (arrivo a un waypoint, MOB): si rilegge ogni 3 s.
let timer = null;
export function start() {
  if (timer) return;
  timer = setInterval(load, 3000);
  load();
}
