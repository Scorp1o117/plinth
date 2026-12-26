// App state, filled from Rust commands and kept fresh by Rust events.
import { api, listen } from './api.js';
import { recordRun, ended, sameVersion } from './downloadreg.js';
import { sameLibrary } from './libroot.js';
import { t } from './i18n.js';
import { toast } from './util.js';

export const S = {
  hw: null, settings: null, instance: { state: 'stopped' }, launchSpec: null, gateway: null,
  library: [], libraryIndexing: true, libraryError: null, engines: [], enginesRev: 0, logs: [], cards: new Map(),
  engineScan: { folders: [], env: [] }, // the engine folders the person added, and the builds found in them
  downloads: new Map(), history: null, ambiguousTasks: [],
  current: null,          // { repo, file, engine, revision? }
  run: null,              // active prepare: { task_id, plan, steps, error, mode, finished }
  modelsFocus: null,      // a repo another screen asked the model page to open (the downloads rows' open model)
  partials: [],           // `.part.json` leftovers of runs that no longer exist (task_active, issue #130); files only
  planRead: null,         // a plan is reading a large model file: { file, part, parts, bytes_done, bytes_total, pct, message }
  // `attachments` is what the composer has staged (see screens/chat.js), `caps` the running model's vision facts.
  chat: { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null },
  update: { state: 'idle' },   // the app's own update (settings screen, top bar chip)
  linux: null,                 // the Linux package update: { kind: 'appimage'|'deb'|'unmanaged', state, ... }
  gh: null,                    // GitHub device sign-in: { state, user_code, verification_uri, ... }
  engineTask: null,            // an engine install started from the engine list: { engine, task_id, state, pct, message, error }
  foundUse: null,              // a found build's start-up test: { root, engine, state, stage, started, steps, result, error }
  legacy: null,                // the earlier-Plinth notice
  mon: { available: null, sample: null, model: null, series: { ts: [], vram: [], ram: [], util: [], temp: [], power: [] }, recent: [], paused: false },
  engUpd: null,                // engine update check: { checked_ms, engines: [...] }, null until asked
  // 运行管理 (the instances screen, 0.1.9): what `instances_list` answered, one alias' log panel, and the operation in
  // flight. Read when the page opens and after every operation — never on boot, so a host that is not up yet (or a
  // build without the commands) still starts the app.
  instances: { rows: [], library: '', routing: false, routingSource: 'desktop', refused: null, migration: null, loaded: false, reading: false, busy: null, error: null, opError: null, logs: null },
  engUpdRun: { busy: false, progress: null, last: null },   // an engine update or rollback (engupd://state)
  remote: null,                // remote access status (no keys)
  remoteKeys: null,            // { access_key, management_key }, fetched only while remote access is on
};

const SERIES_MS = 15 * 60 * 1000;
const MiB = 1024 * 1024;

/** Replaces the live series with the service's last 15 minutes. */
function takeSnapshot(r) {
  const m = S.mon;
  m.available = !!r.available;
  if (!r.available) return;
  const s = r.series;
  m.series = { ts: s.ts, vram: s.vram_mib, ram: s.ram_mib, util: s.gpu_util, temp: s.temp_c, power: s.power_w };
  m.sample = r.sample; m.model = r.model; m.recent = r.recent_requests || []; m.status = r.status;
}

export async function syncMonitor() {
  try { takeSnapshot(await api.metricsSnapshot()); } catch { S.mon.available = null; }
  notify('sample');
}

/** One sample appended to the series. Only called while the window is visible; Rust sends nothing while it is hidden. */
function pushSample(p) {
  const m = S.mon, s = m.series, g = p.gpus?.[0];
  m.available = true; m.sample = p; m.model = p.model;
  s.ts.push(p.ts_ms); s.vram.push(g?.vram_used_mib ?? null); s.ram.push(p.ram ? Math.round(p.ram.used_bytes / MiB) : null);
  s.util.push(g?.gpu_util_percent ?? null); s.temp.push(g?.temperature_c ?? null); s.power.push(g?.power_w ?? null);
  const keep = p.ts_ms - SERIES_MS;
  let n = 0; while (n < s.ts.length && s.ts[n] < keep) n++;
  if (n) for (const k of Object.keys(s)) s[k].splice(0, n);
}

export async function refreshRemote(withKeys = true) {
  try { S.remote = await api.remoteStatus(); } catch { S.remote = null; }
  S.remoteKeys = null;
  if (S.remote?.enabled && withKeys) { try { S.remoteKeys = await api.remoteKeys(); } catch { /* keys stay hidden */ } }
}


const subs = new Set();
export const subscribe = (fn) => { subs.add(fn); return () => subs.delete(fn); };
export const notify = (what) => subs.forEach((f) => f(what));

// The initial snapshot can race live lines or a manual refresh. Keep only the
// newest snapshot and replay live lines that it did not already contain.
let logRead = 0;
let logDuringRead = null;
export async function readLogHistory() {
  const seq = ++logRead;
  const live = logDuringRead = [];
  try {
    const rows = await api.logs(300);
    if (seq !== logRead) return false;
    const seen = new Map();
    const key = (l) => JSON.stringify([l.ts_ms, l.level, l.source, l.text]);
    for (const l of rows) seen.set(key(l), (seen.get(key(l)) || 0) + 1);
    const extra = live.filter((l) => {
      const k = key(l), n = seen.get(k) || 0;
      if (n) seen.set(k, n - 1);
      return !n;
    });
    S.logs = [...rows, ...extra].slice(-500);
    return true;
  } finally {
    if (seq === logRead) logDuringRead = null;
  }
}


// The library is read on its own (issue #137): it can take seconds on a large one (a recursive walk of every model folder),
// and the first screen must not wait for it. `S.libraryIndexing` is the state the screens draw while it runs — never an empty
// library, which reads as "no models". The last request wins when two overlap.
let libRead = 0;
async function readLibrary() {
  const seq = ++libRead;
  S.libraryIndexing = true;
  let rows = null, error = null;
  try { rows = await api.library(); } catch (e) { error = e; }
  if (seq !== libRead) return false;
  if (rows) { S.library = rows; S.libraryError = null; } else { S.libraryError = error; console.warn('library:', error?.message || error); }
  S.libraryIndexing = false;
  return true;
}

/** Start reading the library without waiting for it; `notify('library')` when it lands. */
export async function loadLibrary() {
  if (await readLibrary()) notify('library');
}

const instancesScopeRoots = new WeakMap();
let instancesScope = 0;

const scopeRootOf = (i = S.instances) => instancesScopeRoots.get(i) || i.library || '';
const setScopeRoot = (i, root) => {
  if (root) instancesScopeRoots.set(i, root);
  else instancesScopeRoots.delete(i);
};

/** The current library scope token: a switch or migration completion advances it, so earlier reads/actions cannot land. */
export const instancesScopeToken = () => instancesScope;

/**
 * The active library changed: old rows, actions, logs and errors must not survive under the new library, and reads or
 * operations started before this call must not write back. The next instances screen visit reads the new library.
 */
export function invalidateInstancesScope() {
  instancesScope += 1;
  instancesRead += 1;
  const i = S.instances;
  i.rows = [];
  i.library = '';
  i.routing = false;
  i.routingSource = 'desktop';
  i.refused = null;
  i.migration = null;
  i.loaded = false;
  i.reading = false;
  i.busy = null;
  i.error = null;
  i.opError = null;
  i.logs = null;
  setScopeRoot(i, S.settings?.library_root || '');
  notify('instances');
}

export async function refresh(parts = ['instance', 'gateway', 'library', 'engines', 'engine_scan', 'settings']) {
  const jobs = {
    instance: async () => { const r = await api.status(); S.instance = r.instance; S.launchSpec = r.launch_spec; },
    gateway: async () => { S.gateway = await api.gateway(); },
    library: () => readLibrary(),
    engines: async () => { S.enginesRev = (S.enginesRev || 0) + 1; S.engines = await api.engines(); },
    engine_scan: async () => { S.engineScan = await api.engineScanList(); },
    settings: async () => {
        S.settings = await api.settings();
        const saved = S.settings.current_model ?? null;
        S.current = withPackEngine(saved);
        if (saved && S.current !== saved) {
          S.settings.current_model = S.current;
          try { await api.setSettings({ current_model: S.current }); } catch { /* corrected in memory; next selection saves it */ }
        }
      },
    instances: () => loadInstances(),
    hw: async () => { S.hw = await api.hardware(); },
  };
  // A part with no job is a caller typo, not a failure (issue #83): warn and skip it, so the parts that do exist still
  // refresh instead of the whole call throwing and the caller reporting a failure that never happened.
  const known = parts.filter((p) => jobs[p]);
  const unknown = parts.filter((p) => !jobs[p]);
  if (unknown.length) console.warn(`refresh: no job for ${unknown.join(', ')} (skipped)`);
  if (!known.length) return;
  const oldRoot = S.settings?.library_root;
  const scopeBefore = scopeRootOf();
  if (scopeBefore && oldRoot && !sameLibrary(scopeBefore, oldRoot)) invalidateInstancesScope();
  await Promise.all(known.map((p) => jobs[p]()));
  const newRoot = S.settings?.library_root;
  const scopeAfter = scopeRootOf();
  if (scopeAfter && newRoot && !sameLibrary(scopeAfter, newRoot)) invalidateInstancesScope();
  if (oldRoot && newRoot && !sameLibrary(oldRoot, newRoot)) await syncDownloads().catch(() => {});
  notify('refresh');
}

let instancesRead = 0;

/**
 * The instance definitions of the library (`instances_list`): every record with its live state, the last exit and the
 * store's own notes, plus whether `/v1` routes them and which switch decided that, and what the eager migration did. A
 * failure is kept on the state (`error`), never thrown at the page that asked: the page words it and offers the next
 * step. Only the latest read may write back or finish loading: an older answer or error settling late is ignored.
 */
export async function loadInstances() {
  const i = S.instances;
  const scope = instancesScope;
  const seq = ++instancesRead;
  if (!instancesScopeRoots.has(i)) setScopeRoot(i, i.library || S.settings?.library_root || '');
  i.reading = true;
  try {
    const r = await api.instancesList();
    if (scope !== instancesScope || seq !== instancesRead) return i;
    i.rows = r?.instances || [];
    i.routing = !!r?.routing?.enabled;
    // Who decided it (`desktop` or `cli`, the CLI's own spelling of the switch): the page never calls an opt-in run
    // the app's own choice. An answer without the field is the host's default, which is the desktop's.
    i.routingSource = r?.routing?.source === 'cli' ? 'cli' : 'desktop';
    i.refused = r?.refused || null;
    i.migration = r?.migration || null;
    i.library = r?.library || '';
    i.error = null;
    setScopeRoot(i, i.library || S.settings?.library_root || '');
  } catch (e) {
    if (scope !== instancesScope || seq !== instancesRead) return i;
    i.error = e?.coded || { code: null };
  }
  i.loaded = true;
  i.reading = false;
  notify('instances');
  return i;
}

/** One alias' log panel (`instance_logs`): the tail of its last run and the run folder, so the whole file is one click away. */
export async function loadInstanceLogs(alias, lines = 0) {
  const logs = S.instances.logs;
  if (!logs || logs.alias !== alias) return null;
  const scope = instancesScope;
  const current = () => scope === instancesScope && S.instances.logs === logs;
  try {
    const r = await api.instanceLogs(alias, lines);
    if (!current()) return S.instances.logs;
    S.instances.logs = { alias, loading: false, tail: r?.tail || '', run_dir: r?.run_dir || null, lines: r?.lines || 0, error: null };
  } catch (e) {
    if (!current()) return S.instances.logs;
    S.instances.logs = { alias, loading: false, tail: '', run_dir: null, error: e?.coded || { code: null } };
  }
  notify('instlog');
  return S.instances.logs;
}

export async function card(repo) {
  if (S.cards.has(repo)) return S.cards.get(repo);
  const [c] = await api.search(repo);
  S.cards.set(repo, c);
  return c;
}

/** A card from the bundled catalog has variant ids instead of real file names. Before a model is chosen, ask the Hub for the live card; offline, the catalog card stays. */
export async function live(repo) {
  let c = await card(repo);
  if (c?.offline) {
    try { const [n] = await api.search(repo); if (n && !n.offline) { S.cards.set(repo, n); c = n; } } catch { /* offline: keep the catalog card */ }
  }
  return c;
}

export const cardOf = (repo) => S.cards.get(repo);
/** A file of a card: by its own name first. A selection saved by an older build can hold the variant id of
 *  an offline card (no `.gguf`), and a real name can be the first shard of a split the card names by its
 *  variant id; both still find their file here (issue #76). */
function pickFile(c, name) {
  if (!c || !name) return c?.files?.[c?.recommended ?? 0];
  const exact = c.files.find((f) => f.name === name)
    || c.files.find((f) => f.variant_id === name)
    || c.files.find((f) => realFileName(c, f) === name);
  if (exact) return exact;
  // A longer saved name whose prefix is a file's variant id (an old selection, or a shard other than
  // the first): the longest such prefix wins, so `…-UD-Q4_K_XL-00002-…` cannot land on `…-UD-Q4_K_S`.
  let best = null;
  for (const f of c.files) {
    const id = f.variant_id || f.name;
    if (id && name.startsWith(`${id}-`) && (!best || id.length > (best.variant_id || best.name).length)) best = f;
  }
  return best || c.files[c.recommended ?? 0];
}
export const fileOf = (c, name) => pickFile(c, name);

/** The repository path of a card file. A live card names real files; a card from the bundled catalog names
 *  variants by id (`UD-Q4_K_XL/Qwen4-...-UD-Q4_K_XL`, no extension, no shard suffix), so the real name is
 *  rebuilt from the id and the split count: shard 1 of N is `…-00001-of-0000N.gguf` (the grouping in
 *  plinth-hub's repo.rs), a single file is `….gguf`. A name that already has its extension is kept. */
export function realFileName(card, f) {
  const name = f?.name || f?.variant_id || '';
  if (!name || /\.(gguf|basalt|strata|ninfer)$/i.test(name)) return name;
  const shard = (f.split || 1) > 1 ? `-00001-of-${String(f.split).padStart(5, '0')}` : '';
  return `${name}${shard}.gguf`;
}

/** A native pack names its own engine (`.ninfer`, `.basalt`, `.strata`). A selection remembered by an older build can
 *  still say llama.cpp for one of them; correct it before the workspace draws or starts that model. */
const NATIVE_PACK_ENGINE = { strata: 'strata', basalt: 'basalt', ninfer: 'ninfer' };
export const packEngineOfFile = (file) => NATIVE_PACK_ENGINE[/\.(strata|basalt|ninfer)$/i.exec(String(file || ''))?.[1]?.toLowerCase()] || '';
export const withPackEngine = (sel) => {
  if (!sel || typeof sel !== 'object') return sel;
  const pack = packEngineOfFile(sel.file);
  if (!pack || sel.engine === pack) return sel;
  // A build chosen for the previous engine does not belong to the native pack's engine.
  const next = { ...sel, engine: pack };
  delete next.build;
  return next;
};

/** The library row a selection names: only the row that holds the selection's own file id when the selection carries one
 *  (a file id names the folder too), otherwise the old repo/file/revision identity. A row that has gone since the
 *  selection was saved is not a row: no other folder of the repository, and never `main`, stands in for it. */
export const librarySelection = (cur) => {
  if (!cur) return null;
  if (cur.library_id) {
    return S.library.find((l) => l.repo === cur.repo && (l.files || []).some((f) => f.id === cur.library_id && (f.name === cur.file
      // A selection saved for a native pack's companion (`MTP/…strata`, `Vision.strata`) still belongs to that model.
      || (/\.strata$/i.test(cur.file || '') && /\.strata$/i.test(f.name)))));
  }
  return S.library.find((l) => l.repo === cur.repo
    && (cur.revision ? l.revision === cur.revision : !l.revision || l.engine)
    && (l.files.some((f) => f.name === cur.file)
      // A selection saved for a native pack's companion (`MTP/…strata`, `Vision.strata`) still belongs to that model: the
      // library row lists the pack, and the backend prepares the main pack beside it (issues #75 and #94).
      || (/\.strata$/i.test(cur.file || '') && l.files.some((f) => /\.strata$/i.test(f.name)))));
};

export function selectedCard(cur) {
  if (!cur) return null;
  const c = cardOf(cur.repo);
  if (!cur.revision) {
    // A selection saved against an offline card (or by an older build) can name a real file the card
    // lists by variant id, or the variant id itself: hand back the card with that file first, so the
    // prepare page shows the chosen file and its verdict instead of the recommended one (issue #76).
    if (c && cur.file) {
      const picked = c.files.find((f) => f.name === cur.file || f.variant_id === cur.file || realFileName(c, f) === cur.file);
      if (picked) {
        const at = c.files.indexOf(picked);
        if (at !== (c.recommended ?? 0)) {
          return { ...c, files: [picked, ...c.files.filter((f) => f !== picked)], recommended: 0 };
        }
        // The chosen file is already the recommended one, but the selection names it by its real file
        // name while the card lists the variant id: answers that read the file name must see the real
        // name (issue #76), so the returned file carries it.
        return { ...c, files: c.files.map((f) => (f === picked ? { ...f, name: realFileName(c, f) } : f)) };
      }
    }
    return c;
  }
  const matching = c?.files.find((f) => f.name === cur.file && f.revision === cur.revision);
  const row = librarySelection(cur);
  const verdict = { level: 'slow', level_label: 'unverified', engine: cur.engine };
  const native = /\.(basalt|strata|ninfer)$/i.test(cur.file);
  const f = matching || { name: cur.file, quant: native ? cur.engine : undefined, size_gb: row?.size_gb, native_engine: native ? cur.engine : undefined, verdict };
  const card = matching && !native ? c : { engines: [cur.engine] };
  return { ...card, repo: cur.repo, name: c?.name || row?.name || cur.repo.split('/').pop(), files: [f], recommended: 0 };
}

/** Changing the selection detaches Prepare. Only explicit cancellation stops a transfer. */
export async function abandonRun() {
  S.ambiguousTasks = [];
  S.run = null;
  notify('run');
}

export function liveDownloads() {
  const runs = new Map(S.downloads);
  if (S.run?.task_id) runs.set(S.run.task_id, S.run);
  return [...runs.values()].filter(r => !ended(r));
}

/** The backend's detail of a failed save, without the sentence around it (the message adds its own). */
export const saveFailureDetail = (e) => String(e?.params?.detail ?? e?.message ?? e ?? '').replace(/[。.]$/, '');

/** What a selection that could not be saved says: the backend's detail and the fact the page kept the saved model. */
export const currentSaveMessage = (e) => t('app.model_not_saved', { detail: saveFailureDetail(e) });

// The selection writes, one after the other: a second click cannot overtake the first one on the way to the disk,
// and a failed write's follow-up read sees the state the queue left behind (never a write still in flight).
let currentWrite = 0;
let currentWrites = Promise.resolve();
let currentPending = 0;

/** The builds list only when it is actually an array; non-array values from engine_list are ignored. */
export const buildsArray = (value) => (Array.isArray(value) ? value : []);

/** Parse the read-only engine_list builds value without trusting its JavaScript type. */
export const parseBuilds = (value) => {
  if (!Array.isArray(value)) return { builds: [], isArray: false, incomplete: false };
  const builds = [];
  let incomplete = false;
  for (const b of buildsArray(value)) {
    const version = typeof b?.version === 'string' ? b.version.trim() : '';
    const backend = typeof b?.backend === 'string' ? b.backend.trim() : '';
    if (!b || typeof b !== 'object' || !version || !backend) { incomplete = true; continue; }
    builds.push({
      version,
      backend,
      value: typeof b.value === 'string' ? b.value : '',
      active: b.active,
      previous: b.previous,
    });
  }
  return { builds, isArray: true, incomplete };
};

/** Only an exact, unique boolean true is a reliable role; missing, conflicting or other values never mark a row. */
export const buildRoles = (builds) => {
  if (builds.some((b) => b?.active === true && b?.previous === true)) return { active: -1, previous: -1 };
  const one = (key) => {
    const values = builds.map((b) => b[key]);
    if (!values.every((v) => v === undefined || typeof v === 'boolean')) return -1;
    const hits = values.map((v, i) => (v === true ? i : -1)).filter((i) => i >= 0);
    return hits.length === 1 ? hits[0] : -1;
  };
  const active = one('active');
  const previous = one('previous');
  if (active >= 0 && active === previous) return { active: -1, previous: -1 };
  return { active, previous };
};

/** A build selection's comparable identity: a BuildRef object, a stored `version-backend` string, or empty for active. */
export const buildKeyOf = (b) => {
  if (!b) return '';
  if (typeof b === 'string') return b.trim();
  return b.version != null && b.backend != null ? `${b.version}-${b.backend}` : '';
};

/** Whether two selections name the same model (the fields a Start request sends). */
export const sameSelection = (a, b) => !!a && !!b && a.repo === b.repo && a.file === b.file && a.engine === b.engine
  && sameVersion(a, b) && buildKeyOf(a.build) === buildKeyOf(b.build) && (a.library_id || null) === (b.library_id || null) && (a.source || null) === (b.source || null);

/** True while a selection write this page started has not answered: the page paints the choice, but it is not saved. */
export const currentSavePending = () => currentPending > 0;

/** What a Start says while the selection is still being saved: it starts neither the painted nor the old model. */
export const currentSavingMessage = () => t('app.model_still_saving');

/**
 * Selects a model (`current_model` in the desktop settings). The page paints the choice at once, as it always did;
 * the answer decides what stays. A failed save is not left on the page: the backend is asked what is actually
 * saved, that saved selection is drawn again, and one message says the choice was not saved (and can be retried).
 * The call answers `{ ok, selection, error }` instead of throwing, so a caller that would start or navigate can
 * see the failure and stop. `report: false` leaves the wording to the caller (the switch dialog shows it in place).
 */
export async function setCurrent(sel, { loadCard = true, report = true } = {}) {
  // A selection from an older build (or a card without a registry) has no source; keep the stored
  // object free of a null field, so it reads the same as it was saved.
  if (sel && sel.source == null) {
    sel = { ...sel };
    delete sel.source;
  }
  sel = withPackEngine(sel);
  // Changing the selected engine drops an inherited build from the old engine; an explicit new build
  // for the new engine is kept, and same-engine build changes (including a missing saved build) stay.
  if (S.current && sel && S.current.engine !== sel.engine && buildKeyOf(S.current.build) && buildKeyOf(S.current.build) === buildKeyOf(sel.build)) {
    sel = { ...sel };
    delete sel.build;
  }
  const same = S.current && sel && S.current.repo === sel.repo && S.current.file === sel.file && S.current.engine === sel.engine && sameVersion(S.current, sel) && buildKeyOf(S.current.build) === buildKeyOf(sel.build) && (S.current.library_id || null) === (sel.library_id || null) && (S.current.source || null) === (sel.source || null);
  if (!same) await abandonRun();
  const ticket = ++currentWrite;
  S.current = sel;
  currentPending += 1;
  const write = currentWrites.then(() => api.setSettings({ current_model: sel }));
  currentWrites = write.catch(() => {});
  let answer = null, error = null;
  try { answer = await write; } catch (e) { error = e; }
  currentPending = Math.max(0, currentPending - 1);
  if (error) {
    // The confirmed saved selection is the page's truth here: it is restored at once, so a refused save can never
    // leave the choice painted (nor a Start naming it) while a read is slow or hung.
    const actual = S.settings?.current_model ?? null;
    if (ticket === currentWrite) {
      S.current = actual;
      notify('current');
      if (report) toast(currentSaveMessage(error), 'error');
    }
    // The read is a correction, not the restore: it may answer late, so it replaces only the one saved value and only
    // for the click that is still the latest one. It is never assigned over newer settings (a later write may have
    // saved another selection, or a remembered file, after this one failed).
    void (async () => {
      try {
        const now = await api.settings();
        if (ticket !== currentWrite || !now || typeof now !== 'object' || !('current_model' in now)) return;
        const saved = now.current_model ?? null;
        if (S.settings) {
          if (saved == null) delete S.settings.current_model;
          else S.settings.current_model = saved;
        }
        if (!sameSelection(S.current, saved)) { S.current = saved; notify('current'); }
      } catch { /* keep what the page knew was saved */ }
    })();
    return { ok: false, error, selection: actual };
  }
  // A clear is spelled as no key, not as an empty object: the page keeps the same shape the backend saved.
  const selection = answer && typeof answer === 'object' && 'current_model' in answer
    ? (answer.current_model ?? null)
    : (sel && (typeof sel !== 'object' || Object.keys(sel).length) ? sel : null);
  if (S.settings) {
    if (selection == null) delete S.settings.current_model;
    else S.settings.current_model = selection;
  }
  if (ticket !== currentWrite) return { ok: true, selection };
  S.current = selection;
  if (loadCard && selection?.repo && !selection.revision) await card(selection.repo).catch(() => {});
  notify('current');
  return { ok: true, selection };
}

const STEP_ORDER = ['check', 'download', 'convert', 'launch'];
export function newRun(task_id, plan, mode) {
  ++generation; // Discard any snapshot requested before the new task existed.
  S.run = { task_id, plan, mode, steps: Object.fromEntries(STEP_ORDER.map((k) => [k, { state: 'todo' }])), error: null, finished: false, started: Date.now() };
  S.downloads.set(task_id, S.run);
  notify('run');
}

/**
 * One `task://progress` event folded into the step it names. A download step also keeps the last *measured* speed and
 * the time its bytes last moved (issue #228): the backend reports a rate on every tick while bytes flow and 0 in the
 * phases in between (verifying, pausing), and the screen needs the last sample plus its age to keep a number up
 * between ticks without inventing one. `prev` is the step before this event; the event's own `ts_ms` is the clock.
 */
export function foldProgress(prev, p) {
  const step = { ...(prev || {}) };
  const now = Number(p.ts_ms) || Date.now();
  const rate = Number(p.rate_bps) || 0;
  Object.assign(step, p);
  step.last_ts = now;
  if (p.step === 'download') {
    if (rate > 0) { step.rate_bps = rate; step.rate_ts = now; }
    else { step.rate_bps = Number(prev?.rate_bps) || 0; step.rate_ts = Number(prev?.rate_ts) || 0; }
    const done = Number(p.bytes_done);
    step.bytes_ts = Number.isFinite(done) && done > (Number(prev?.bytes_done) || 0) ? now : Number(prev?.bytes_ts) || 0;
  }
  return step;
}

/** An active run as the backend describes it (`task_active`, issue #130), in the shape of `newRun`'s. The snapshot's
 *  step events carry their own `ts_ms`, which become the sample clocks of a download step (#228), so a restored run
 *  shows a speed (or is already past its window) exactly as the backend last reported it. */
function runFromTask(t) {
  const steps = Object.fromEntries(STEP_ORDER.map((k) => [k, { state: 'todo' }]));
  for (const [k, v] of Object.entries(t.steps || {})) {
    const ts = Number(v?.ts_ms) || 0;
    steps[k] = {
      ...steps[k], ...v,
      ...(k === 'download' ? { rate_ts: Number(v?.rate_bps) > 0 ? ts : 0, bytes_ts: ts, last_ts: ts } : {}),
    };
  }
  const plan = { ...t.plan, library_root: t.library_root || t.plan?.library_root };
  // The library this task writes to, as the backend resolved it (`task_active` answers it with the task): the page
  // keeps it with the run, so a later snapshot decides with the same identity instead of a stored spelling.
  const resolved = t.library_root_resolved || t.plan?.library_root_resolved;
  if (resolved) plan.library_root_resolved = resolved;
  return {
    task_id: t.task_id,
    plan,
    mode: t.mode || 'download_only',
    steps,
    error: null,
    finished: false,
    cancelled: false,
    started: t.started_ms || Date.now(),
  };
}

/** Binds a task the backend still has. The page's own run wins when it is the same task: its state is the newer one. */
function bindTask(t) {
  if (!t?.task_id) return false;
  const before = S.run;
  if (before?.task_id === t.task_id) return false;
  S.run = runFromTask(t);
  const p = S.run.plan || {};
  // A page that has no model chosen yet takes the run's (a reload keeps S.current in the settings; this is the fallback).
  if (!S.current && p.repo) {
    S.current = { repo: p.repo, file: p.file, engine: p.engine || t.engine };
    if (p.revision) S.current.revision = p.revision;
    else if (p.smart_source_commit) S.current.smart_source_commit = p.smart_source_commit;
  }
  notify('run');
  return true;
}

/** The library a task writes to, as the backend resolved it; `null` when nothing reliable says which library it is. */
function taskLibrary(t) {
  const resolved = t?.library_root_resolved || t?.plan?.library_root_resolved;
  if (resolved) return resolved;
  const raw = t?.library_root || t?.plan?.library_root;
  if (!raw) return null;
  // A backend that does not resolve a task's root: the storage card's own list can still say which library it is.
  const known = (S.settings?.library_roots_info || []).find((r) => sameLibrary(r.path, raw) || sameLibrary(r.resolved, raw));
  return known?.resolved || null;
}

/**
 * Every spelling of the library on screen that the backend resolved: the one `task_active` answered with the tasks
 * (the newest word), the active entry of the storage card, and the effective root of the settings. They are the same
 * folder in a settled page; while a library switch is in flight they can still disagree, and a task is bound only when
 * it is this library in all of them — a task of the library the page no longer shows is never adopted.
 */
function onScreenLibraries(answer) {
  const out = [];
  if (answer?.library_root_resolved) out.push(answer.library_root_resolved);
  const active = (S.settings?.library_roots_info || []).find((r) => r.active);
  if (active?.resolved) out.push(active.resolved);
  if (S.settings?.library_root) out.push(S.settings.library_root);
  return out;
}

function inCurrentLibrary(t, answer) {
  // Only a library the backend resolved counts: a root that cannot be placed is not this library (review of #274, R3).
  const mine = taskLibrary(t);
  const here = onScreenLibraries(answer);
  return !!mine && here.length > 0 && here.every((root) => sameLibrary(mine, root));
}

function snapshot(answer) {
  S.partials = answer?.partials || [];
  S.historyError = !!answer?.history_error;
  S.history = answer?.history ?? null;
  S.historyRoot = answer?.library_root;
  // The same library as the settings card names it (resolved by the backend): the pages compare this, never the
  // stored spelling, when they decide whether a row belongs to the library on screen.
  S.historyRootResolved = answer?.library_root_resolved || null;
  S.downloads = new Map((answer?.tasks || []).map(t => [t.task_id, runFromTask(t)]));
  // A reload or a lost terminal event can leave Prepare holding a dead task.
  if (S.run && !ended(S.run)) {
    const live = S.downloads.get(S.run.task_id);
    if (!live || !inCurrentLibrary(live, answer)) S.run = null;
  }
}

let generation = 0;
/**
 * Asks the backend whether a prepare / download task is still going and binds to it (issue #130). A WebView reload
 * throws `S.run` away while the backend keeps downloading: without this the page would drop every `task://progress`
 * event of a task it no longer knows. The answer also carries the `.part.json` leftovers of runs that are gone, which
 * the prepare page shows read-only — they are files, not tasks, and nothing here claims otherwise.
 */
export async function syncDownloads() {
  const ticket = ++generation;
  const answer = await api.taskActive();
  if (ticket !== generation) return;
  snapshot(answer);
  notify('run');
}

export async function resumeRun() {
  const ticket = ++generation;
  let answer;
  try { answer = await api.taskActive(); } catch { return S.run; }
  if (ticket !== generation) return S.run;
  snapshot(answer);
  const matches = (t) => {
    const p = t.plan || {};
    if (!inCurrentLibrary(t, answer)) return false;
    const cur = S.current;
    if (!cur) return true;
    if (p.repo !== cur.repo || p.file !== cur.file) return false;
    if (sameVersion(p, cur)) return true;
    // A normal selection follows main. Only the attempt owns the network pin.
    // Never relax a saved pin, an explicit revision or duplicate detection.
    return !cur.revision && !cur.smart_source_commit && !p.revision && !!p.smart_source_commit
      && (!t.revision || t.revision === 'main') && (!cur.source || cur.source === 'huggingface')
      && (!p.source_authority || p.source_authority === 'huggingface');
  };
  const tasks = (answer?.tasks || []).filter(matches);
  S.ambiguousTasks = tasks.length > 1 ? tasks.map(t => t.task_id) : [];
  const mine = tasks.find(t => t.task_id === S.run?.task_id);
  if (mine) {
    S.run = S.downloads.get(mine.task_id);
    notify('run');
  } else {
    if (S.run && !ended(S.run)) S.run = null;
    if (tasks.length === 1) bindTask(tasks[0]);
    else notify('run');
  }
  if (!answer?.tasks?.length) notify('partials');
  return S.run;
}

// One `task_active` request at a time: the first event of a task the page does not know is enough to bind to it.
let adopting = null;
/** Binds a prepare task whose progress arrived before the page knew it (issue #130). */
function adoptTask(task_id) {
  if (adopting) return;
  const ticket = ++generation;
  adopting = api.taskActive()
    .then((answer) => {
      if (ticket !== generation) return;
      snapshot(answer);
      const t = S.downloads.get(task_id);
      if (t && !S.run && !S.current && inCurrentLibrary(t, answer)) S.run = t;
      notify('run');
    })
    .catch(() => {}) // nothing to adopt: the task is gone, and its events are not the page's
    .finally(() => { adopting = null; });
}

/** One chat event applied to the pending reply (see the listener in wire()): the error, the streamed thinking and
 * answer text, the speed figures and the end mark. `done` (or an error) releases `busy`. */
export function applyChat(p) {
  const c = S.chat;
  const last = c.messages[c.messages.length - 1];
  if (!last || last.role !== 'assistant' || p.id !== c.id || (last.requestId && (last.requestId !== p.id || last.done))) return;
  if (p.error) { last.done = true; last.failed = true; c.error = p.error; c.busy = false; notify('chat'); return; }
  // Counts on live events are chunks. Only final usage/timings are engine figures.
  const stats = last.stats ||= {};
  if ((p.thinking || p.delta) && stats.ttft_ms == null && Number.isFinite(p.elapsed_ms)) stats.ttft_ms = p.elapsed_ms;
  for (const key of ['ttft_ms', 'total_tokens', 'completion_tokens', 'prompt_tokens', 'prefill_tps', 'decode_tps', 'tokens', 'tok_s', 'elapsed_ms', 'vram_mb']) {
    if (Number.isFinite(p[key]) && p[key] >= 0) stats[key] = p[key];
  }
  if (p.thinking) last.thinking = (last.thinking || '') + p.thinking;
  if (p.delta) last.content += p.delta;
  if (p.tok_s) c.stats = { tok_s: p.tok_s, vram_mb: p.vram_mb, tokens: p.tokens, elapsed_ms: p.elapsed_ms };
  if (p.done) { c.busy = false; last.done = true; if (p.cancelled) last.cancelled = true; }
  notify('chat');
}

export async function wire() {
  // The settled gateway state (a real port or a coded failure) after the async start finishes: the page may have
  // asked while it was still starting, and no screen may keep that first answer.
  await listen('gateway://state', (g) => { S.gateway = g; notify('gateway'); });
  await listen('instance://state', (p) => { S.instance = p; api.gateway().then((g) => { S.gateway = g; notify('instance'); }); notify('instance'); });
  await listen('log://line', (p) => {
    if (logDuringRead) {
      logDuringRead.push(p);
      if (logDuringRead.length > 500) logDuringRead.shift();
    }
    S.logs.push(p);
    if (S.logs.length > 500) S.logs.shift();
    notify('log');
  });
  await listen('task://progress', (p) => {
    if (p.kind === 'engine') {
      const et = S.engineTask;
      if (et && (!et.task_id || et.task_id === p.task_id)) {
        S.engineTask = { ...et, task_id: p.task_id, state: p.state, pct: p.pct ?? et.pct, message: p.message || et.message, error: p.error || null };
        if (p.state === 'done' || p.state === 'cancelled') setTimeout(() => { if (S.engineTask?.task_id === p.task_id) { S.engineTask = null; notify('engine'); } }, 2500);
      }
      if (p.state !== 'running') refresh(['engines']);
      notify('engine');
      return;
    }
    if (p.kind === 'import') { S.importing = p.state === 'running' ? { pct: p.pct, message: p.message || null } : null; notify('import'); return; }
    // a plan that is reading a model file before it can be approved: shown on the prepare screen while the plan is made
    if (p.kind === 'plan') { S.planRead = p.state === 'running' ? p : null; notify('plan'); return; }
    const terminal = p.finished || p.state === 'error' || p.state === 'cancelled';
    const r = S.run?.task_id === p.task_id ? S.run : S.downloads.get(p.task_id);
    if (!r) {
      if (p.kind === 'prepare') {
        if (terminal) syncDownloads().catch(() => {});
        else adoptTask(p.task_id);
      }
      return;
    }
    // The step the event names, with the download's speed/byte samples kept across the ticks that carry neither
    // (issue #228). An event for a step this pipeline does not know is not the page's.
    if (!r.steps[p.step]) return;
    r.steps[p.step] = foldProgress(r.steps[p.step], p);
    if (p.state === 'error') r.error = { ...p.error, step: p.step };
    // Launch can fail after the files arrived. Studio must see them even without a finished event.
    if (p.state === 'error' && p.step === 'launch') refresh(['library', 'engines']);
    if (p.state === 'done' || p.state === 'skipped' || p.state === 'ready') r.error = r.error?.step === p.step ? null : r.error;
    if (p.step === 'download' && p.state === 'running') r.error = null;
    if (p.finished) { r.finished = true; S.savedGb = (S.savedGb || 0) + (r.plan.reuse_gb || 0); refresh(['library', 'engines', 'instance']); }
    if (p.state === 'cancelled') r.cancelled = true;
    if (terminal) {
      S.downloads.delete(r.task_id);
      if (S.history === null) recordRun(r);
      syncDownloads().catch(() => {});
    } else S.downloads.set(r.task_id, r);
    notify('run');
  });
  await listen('update://state', (p) => { S.update = { ...S.update, ...p }; if (p.state !== 'downloading') delete S.update.pct; api.updateStatus().then((s) => { S.update = s; notify('update'); }).catch(() => {}); notify('update'); });
  await listen('update://progress', (p) => { S.update = { ...S.update, state: 'downloading', pct: p.pct, bytes_done: p.bytes_done, bytes_total: p.bytes_total }; notify('update'); });
  await listen('linux_update://state', (p) => { S.linux = { ...(S.linux || {}), ...p }; if (p.state !== 'downloading') delete S.linux.pct; api.linuxUpdateStatus().then((s) => { S.linux = s; notify('linux'); }).catch(() => {}); notify('linux'); });
  await listen('linux_update://progress', (p) => { if (!S.linux) return; S.linux = { ...S.linux, state: 'downloading', pct: p.pct, bytes_done: p.bytes_done, bytes_total: p.bytes_total }; notify('linux'); });
  await listen('found://state', (p) => {
    const f = S.foundUse;
    if (!f || f.state !== 'running' || f.root !== p.root) return;
    if (p.stage) f.stage = p.stage;
    if (p.step) f.steps = [...(f.steps || []), p.step];
    notify('found');
  });
  await listen('engupd://state', (p) => {
    const r = S.engUpdRun;
    if (p.state === 'running') { r.busy = true; r.progress = p; notify('engupd'); return; }
    r.busy = false; r.progress = null; r.last = p;
    // the engine list, the instance and the check answer all changed; the check is answered from the saved result, no request
    refresh(['engines', 'instance']).catch(() => {});
    api.engineUpdatesCheck(false).then((c) => { S.engUpd = c; notify('engupd'); }).catch(() => {});
    notify('engupd');
  });
  await listen('github://state', (p) => { S.gh = p; if (p.state === 'signed_in' || p.state === 'starred') api.settings().then((s) => { S.settings = s; notify('github'); }).catch(() => {}); notify('github'); });
  await listen('metrics://sample', (p) => { if (document.hidden) return; pushSample(p); notify('sample'); });
  await listen('metrics://state', (p) => { S.mon.model = p; notify('mstate'); });
  await listen('metrics://request', (p) => { S.mon.recent.push(p); if (S.mon.recent.length > 20) S.mon.recent.shift(); notify('mrequest'); });
  // A hidden window gets no samples; when it comes back, take the last 15 minutes again.
  document.addEventListener('visibilitychange', () => { S.mon.paused = document.hidden; if (!document.hidden) syncMonitor(); });
  await listen('chat://delta', (p) => {
    // The command returns the request id over the same bridge the events arrive on (issue #83): an early error or
    // first chunk can beat it. Buffer those (by id) until send() learns the id, then replay them in order; an event
    // for no pending request — a finished or cleared conversation (issue #83) — is dropped.
    const c = S.chat;
    if (c.summary) { c.summary.receive(p); return; }
    if (p.id === c.id) return applyChat(p);
    if (c.busy && p.id && !c.id) { (c.early ||= []).push(p); return; }
  });
}

export async function init() {
  // Listen before the first read: the backend may still be starting its gateway, and the settled state (the real port,
  // or the coded failure) arrives as an event after that read. A listener registered later would keep the first,
  // possibly pre-start answer on screen forever.
  await wire();
  // The library is started, not awaited (issue #137): a large one takes seconds to walk, and the shell, the status pill and
  // the first screen must be up before that. `loadLibrary` notifies 'library' when it lands, and the screens draw their
  // indexing state until then.
  await refresh(['hw', 'instance', 'gateway', 'settings']);
  loadLibrary();
  api.updateStatus().then((s) => { S.update = s; notify('update'); }).catch(() => {});
  // Linux packages only; the demo backend has no such command, so the card stays the Windows-style one there.
  api.linuxUpdateStatus().then((s) => { S.linux = s; notify('linux'); }).catch(() => {});
  api.engineUpdateStatus().then((s) => { S.engUpdRun = { busy: !!s.busy, progress: s.progress, last: s.last }; notify('engupd'); }).catch(() => {});
  api.legacyNotice().then((n) => { S.legacy = n; notify('legacy'); }).catch(() => {});
  if (S.current?.repo) card(S.current.repo).then(() => notify('refresh')).catch(() => {}); // the live probe can take seconds; do not hold the first screen
  // A reload drops the page's run state while the backend task keeps downloading: bind to it again (issue #130).
  // After wire(), so the events that follow the snapshot are applied to the run this call brings back.
  await resumeRun();
  // Engine discovery and log history are useful, but neither is required to
  // connect the shell. Publish updates separately so one slow request cannot
  // hold back the other. Start after wiring so live log lines are not lost.
  for (const part of ['engines', 'engine_scan']) {
    refresh([part]).then(() => {
      if (part === 'engines') notify('engine-discovery');
    }).catch((e) => console.warn('startup:', part, e?.message || e));
  }
  readLogHistory().then((changed) => { if (changed) notify('log-history'); })
    .catch((e) => console.warn('startup:', 'logs', e?.message || e));
  syncMonitor();
  refreshRemote().then(() => notify('remote'));
}

export const running = () => S.instance?.state === 'running';
/** Whether an engine really holds resources: `starting`, `running` or `stopping`. An `error` record has no process, no PID and no
 *  video memory (a start that failed leaves it behind), so it must not lock the engine list, the start or the Parameters page. */
export const instanceBusy = () => ['starting', 'running', 'stopping'].includes(S.instance?.state);

/** The library row whose file the engine has loaded now (any of its files, a companion included). The instance's own
 *  library id names that row exactly; when the row is gone it is not inferred from the repository and file name (two
 *  folders can hold both), so a removed row never makes another row look like the running one. */
export function serverLibraryRow() {
  const i = S.instance;
  if (!instanceBusy() || !i.repo) return null;
  if (i.library_id) return S.library.find((l) => (l.files || []).some((f) => f.id === i.library_id)) || null;
  const rows = S.library.filter((l) => l.repo === i.repo && (l.files || []).some((f) => f.name === i.file));
  // Selection changes independently of the running process. Never infer a commit from it.
  const matches = rows.filter(l => (l.revision || '') === (i.revision || ''));
  return matches.find((l) => l.engine === i.engine) || matches[0] || null;
}

/** Both the library and Prepare must avoid restarting the file already in use (#163). A file id names the folder, so
 *  `main` and `v2` holding the same file are not the same file; an identity-less selection is the old default, whose
 *  unpinned start reads the folder named `main` (so only a `main` instance can be that selection's own). The running
 *  build is part of the identity when the selection or its resolved plan names one: a different or unknown running
 *  build is never reported as the running selection. */
export function isRunningSelection(sel, planBuild = null) {
  const i = S.instance;
  if (!sel || !running() || i.repo !== sel.repo || i.file !== sel.file || i.engine !== sel.engine) return false;
  const selected = buildKeyOf(sel.build), planned = buildKeyOf(planBuild);
  if (selected && planned && selected !== planned) return false;
  const wanted = selected || planned;
  if (wanted) {
    const actual = buildKeyOf(i.build);
    if (!actual || actual !== wanted) return false;
  }
  if ((i.revision || '') !== (sel.revision || '')) return false;
  // A commit is already an exact identity (the revision above compares it).
  if (i.revision || sel.revision) return true;
  if (i.library_id && sel.library_id) return i.library_id === sel.library_id;
  const id = i.library_id || sel.library_id;
  if (id) return String(id).split('/')[2] === 'main';
  return true;
}

