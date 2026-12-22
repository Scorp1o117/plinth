// The llama.cpp hub features (release plan item 10) on the UI side: per-model settings (auto-load, vision, saved launch
// profiles), the global auto-load settings, what is running, the speed test and the resource check.
// All of it goes through api.hub(), the gateway's management API behind an allow-list in Rust. A refusal comes back as an
// Error whose text is a plain sentence chosen by the refusal's code, with `.code` kept for the caller.
import { api, ApiError } from './api.js';
import { S, notify, subscribe } from './store.js';
import { esc, ico, toast, fmtGb, fmtTps, fmtMs, patchBar, ENGINE_NAME } from './util.js';
import { t, th, ta, lz, raw, hasKey, msgText } from './i18n.js';
import { visionBadgeHtml, visionState, visionAutoKey, visionSummaryKey, projectorName } from './visionstate.js';

export const H = {
  models: new Map(),   // library id -> row of GET /models (api_name, vision, mmproj, auto_load, profiles, default_profile, loaded ...)
  meta: new Map(),     // library id -> saved settings (profiles in full), from GET /models/settings
  ready: false, loading: false, error: null,
  auto: null,          // { timeout_secs, idle_unload_minutes, allow_remote, switch_on_request }
  running: null,       // GET /running -> engine, build, options, preset, origin ... or null
  bench: { running: false, progress: null, last: null, error: null, starting: false },
  results: null,       // finished speed tests, newest first
  fits: new Map(),     // key -> { at, report }
  fitBusy: new Set(),
  projectors: null,    // library ids of every mmproj*.gguf, for the vision setting
  open: new Set(),     // ids of the model-settings blocks the user opened
};

export const PRESET_NAME = { balanced: lz('hub.balanced'), long_context: lz('hub.long_context'), low_vram: lz('hub.low_vram') };
export const ENGINE_LABEL = { llama_cpp: 'llama.cpp', ninfer: 'NInfer', strata: 'Strata', polystrata: 'PolyStrata', basalt: lz('common.basalt_engine'), kvmem: 'KVMem' };

/**
 * A refusal of the management API as an Error. The body is { error: { type, code, params, message } }: `code` and `params`
 * word the refusal from the catalog (msg.<code>); a code without a message falls back to the backend's English `message`.
 */
function plainError(body, status) {
  const e = body?.error || {};
  const code = e.code || e.type;
  const known = code && (hasKey(`msg.${code}`) || hasKey(`msg.${code}.what`));
  const err = known
    ? new ApiError(JSON.stringify({ code, params: e.params || {} }))
    : new Error(e.message ? t('hub.couldnt_finish', { message: e.message }) : t('hub.couldnt_finish_2', { status }));
  return Object.assign(err, { code, status, backend: e.message });
}

/** Calls a management route. Resolves the answer body, or throws the refusal as an Error with a plain sentence. */
export async function ask(method, path, body, query) {
  const r = await api.hub(method, path, body, query);
  if (r.status >= 200 && r.status < 300) return r.body;
  throw plainError(r.body, r.status);
}

/* ---------- which library file is which ---------- */
/** The library id (`owner/repo/revision/file.gguf`) of a model the app knows by repo and file name, or null.
 *  A revisionless selection is the backend's own ask: `find_model_path_at` reads an unpinned folder and prefers the
 *  one named `main` when several hold the same file (issue #378), so this id must name that row too. */
export function idOf(repo, file, revision) {
  if (revision) return S.library.find((l) => l.repo === repo && l.revision === revision && l.files.some((f) => f.name === file))?.files.find((f) => f.name === file)?.id || null;
  if (!repo || !file) return null;
  const base = (n) => String(n).split('/').pop().toLowerCase();
  const holds = (l) => (l.files || []).some((x) => x.name === file || (x.kind !== 'mmproj' && base(x.name) === base(file)));
  const rows = S.library.filter((x) => x.repo === repo);
  const main = rows.find((l) => !l.revision && l.id === `${repo}@main` && holds(l));
  const l = main || rows.find(holds);
  if (!l) return null;
  const f = l.files.find((x) => x.name === file) || l.files.find((x) => x.kind !== 'mmproj' && base(x.name) === base(file));
  return f?.id || null;
}
export const rowOf = (id) => (id ? H.models.get(id) : null);

/** The file of a library row a start really reads for the picked entry, and so the id its saved profiles belong to.
 *  A model file is itself. A family companion (the draft layer, projector or PLE table a start prepares beside the
 *  model) is paired with the row's main file exactly as library.rs `prepared_file` pairs it: in the companion's own
 *  variant/package folder (then its ancestors), never in a sibling variant and never in the source folder an import in
 *  place kept beside the listing. A PLE table and a native `.strata`/`.basalt` companion prefer a main pack; every
 *  other GGUF companion prefers the main GGUF (the first shard of a split), then a main pack. A native companion with
 *  no eligible listed main returns null: it stays visible in the library but is not a launch identity. */
function preparedEntry(row, hit) {
  const files = row?.files || [];
  if ((hit?.kind || 'model') === 'model') return hit;
  const isPack = (n) => /\.(strata|basalt|ninfer)$/i.test(String(n || ''));
  const dirOf = (n) => { const s = String(n || ''); const at = s.lastIndexOf('/'); return at < 0 ? '' : s.slice(0, at); };
  const dirs = (start) => {
    const out = [start];
    let cur = start;
    while (cur.includes('/')) { cur = cur.slice(0, cur.lastIndexOf('/')); out.push(cur); }
    if (cur !== '') out.push('');
    return out;
  };
  const main = files.filter((x) => (x.kind || 'model') === 'model');
  const sizeOf = (x) => Number(x.size_bytes ?? (Number(x.size_gb) * 1024 ** 3)) || 0;
  const packIn = (dir, want) => {
    const packs = main.filter((x) => dirOf(x.name) === dir && isPack(x.name) && (!want || String(x.name).toLowerCase().endsWith(want)));
    // Keep the last equal maximum, like Rust's max_by_key over the path-sorted main packs.
    return packs.find((x) => String(x.name).split('/').pop() === 'Qwen4-35B-A3B-Compact-abliterated.strata')
      || packs.reduce((best, x) => (best && sizeOf(best) > sizeOf(x) ? best : x), null);
  };
  const ggufIn = (dir) => {
    const ggufs = main.filter((x) => dirOf(x.name) === dir && /\.gguf$/i.test(String(x.name || '')));
    return ggufs.find((x) => String(x.name).includes('00001-of-') || !String(x.name).includes('-of-')) || ggufs[0] || null;
  };
  const chain = dirs(dirOf(hit.name));
  if (isPack(hit.name)) {
    const want = /\.basalt$/i.test(String(hit.name)) ? '.basalt' : '.strata';
    for (const dir of chain) { const pack = packIn(dir, want); if (pack) return pack; }
    return null;
  }
  if (hit.kind === 'ple') {
    for (const dir of chain) { const pack = packIn(dir, '.strata'); if (pack) return pack; const gguf = ggufIn(dir); if (gguf) return gguf; }
    return hit;
  }
  for (const dir of chain) { const gguf = ggufIn(dir); if (gguf) return gguf; const pack = packIn(dir, null); if (pack) return pack; }
  return hit;
}

// The file a row's folder picks for a name: its own name first, then a file inside a subfolder of that folder when the
// selection names none (`MTP/Qwen4-….strata` picked as `Qwen4-….strata`) — the rule `find_model_path_at` applies.
function pickedEntry(row, f) {
  const files = row?.files || [];
  return files.find((x) => String(x.name).toLowerCase() === f)
    || (f.includes('/') ? null : files.find((x) => String(x.name).split('/').pop().toLowerCase() === f));
}

/** The library id a start of this selection really reads, or null.
 *
 * A selection that carries a library id is answered by that row only, and only when the id names this repository and
 * this file; without one the row a start reads decides — `main` first, then the others, the order `find_model_path_at`
 * uses — and inside that row the very file the start picks (its own name, or a file inside a subfolder when the
 * selection names none). The identity of a companion is its model's main file, because that is the file the start
 * prepares and reads the profile for. Another file of the same repository is never this model (issue #291), so another
 * file's saved profile is neither passed to a start nor offered for editing. A native companion with no listed main is
 * not a launch identity at all. */
export function exactIdOf(sel) {
  const repo = sel?.repo, file = sel?.file, revision = sel?.revision || null, library_id = sel?.library_id || null;
  if (!repo || !file) return null;
  if (library_id) {
    const parts = String(library_id).split('/');
    const idRepo = parts.slice(0, 2).join('/');
    const idFile = parts.slice(3).join('/');
    const idBase = idFile.split('/').pop();
    const f = String(file).toLowerCase();
    const namesFile = idFile.toLowerCase() === f || (!f.includes('/') && idBase.toLowerCase() === f);
    if (idRepo.toLowerCase() !== String(repo).toLowerCase() || !namesFile) return null;
    // A selection whose row is gone keeps its own id (the page then fails to read that row, never another folder).
    const row = (S.library || []).find((r) => (r.files || []).some((x) => x.id === library_id));
    if (!row) return library_id;
    const hit = row.files.find((x) => x.id === library_id);
    const prepared = preparedEntry(row, hit);
    return prepared ? prepared.id || null : null;
  }
  const rows = (S.library || []).filter((x) => x.repo === repo);
  const unpinned = rows.filter((r) => !r.revision);
  const main = unpinned.find((r) => r.id === `${repo}@main`);
  const f = String(file).toLowerCase();
  for (const r of rows.filter((r) => revision && r.revision === revision).concat(main ? [main, ...unpinned.filter((r) => r !== main)] : unpinned)) {
    const hit = pickedEntry(r, f);
    if (hit) {
      const prepared = preparedEntry(r, hit);
      return prepared ? prepared.id || null : null;
    }
  }
  return null;
}

/** Whether a selection without a library id or revision could name more than one unpinned row after the main-row
 *  preference. The page may show the newest row (the order the backend resolves), but Studio must not send that
 *  guessed row's default profile name explicitly: the backend applies the default of the file it actually opens. */
function ambiguousLegacySelection(repo, file) {
  const f = String(file).toLowerCase();
  const rows = (S.library || []).filter((x) => x.repo === repo && !x.revision);
  const hits = rows.filter((r) => pickedEntry(r, f));
  if (hits.length <= 1) return false;
  return !hits.some((r) => r.id === `${repo}@main`);
}

/* ---------- reading ---------- */
export async function loadModels() {
  if (H.loading) return;
  H.loading = true;
  try {
    const r = await ask('GET', '/models');
    H.models = new Map((r.data || []).map((m) => [m.id, m]));
    H.ready = true; H.error = null;
  } catch (e) { H.error = e.message; H.ready = true; }
  H.loading = false;
  notify('hub');
}
/** Reads the list once; later calls are free. */
export function ensureModels() { if (!H.ready && !H.loading) loadModels(); }

export async function settingsOf(id) {
  const r = await ask('GET', '/models/settings', null, `model=${encodeURIComponent(id)}`);
  keep(id, r);
  return r.settings;
}
const asking = new Map(), failed = new Set();
/** Reads the saved settings (profiles in full) of a model once; asks again after the library changed. */
export function ensureMeta(id) {
  // Returns the read it started (or the one already in flight), so `await ensureMeta(id)` waits for the model's saved
  // settings instead of resolving immediately with a cold cache (issue #219 review: a profile name check that read
  // nothing let a new profile take an old one's name).
  if (!id || H.meta.has(id) || failed.has(id)) return Promise.resolve();
  if (asking.has(id)) return asking.get(id);
  const p = settingsOf(id).catch(() => failed.add(id)).finally(() => { asking.delete(id); notify('hub'); });
  asking.set(id, p);
  return p;
}
function keep(id, r) {
  if (r.settings) H.meta.set(id, r.settings);
  if (r.model) H.models.set(id, r.model);
}

/** The model's default launch profile, when it exists and was saved for the engine that is about to start; else null (start with the plain options). */
export async function defaultProfileFor(repo, file, engine, revision, library_id = null) {
  // The exact row the selection keeps, when it has one: a profile lives in the model's own folder, so `v2` must read
  // the profile of `v2`, not of `main` just because both hold a file with this name. A selection no row answers for
  // passes no profile: a default saved for another file is never applied to this one.
  const id = exactIdOf({ repo, file, revision, library_id });
  if (!id) return null;
  if (!library_id && !revision && ambiguousLegacySelection(repo, file)) return null;
  try {
    const set = H.meta.get(id) || await settingsOf(id);
    const p = set?.profiles?.find((x) => x.name === set.default_profile);
    if (!p || (p.engine && p.engine !== engine)) return null;
    // Passing a name means an explicit choice to the desktop. Never mask a launch file, even an invalid one.
    const launch = await ask('GET', '/models/params', null, `model=${encodeURIComponent(id)}`);
    return launch.exists === false ? p.name : null;
  } catch { return null; }
}

export async function loadAuto() {
  try { H.auto = await ask('GET', '/autoload'); } catch (e) { H.auto = null; H.autoError = e.message; }
  notify('hub');
}
export async function setAuto(patch) {
  H.auto = await ask('POST', '/autoload', patch);
  notify('hub');
  return H.auto;
}

export async function loadRunning() {
  try { H.running = (await ask('GET', '/running')).running || null; } catch { H.running = null; }
  notify('hub');
}

/* ---------- changing per-model settings ---------- */
export async function setAutoLoad(id, allow) {
  const r = await ask('POST', '/models/settings', { model: id, auto_load: allow ? 'allow' : 'deny' });
  keep(id, r);
  notify('hub');
  return r;
}
/** mode: auto | none | file (with `file`, a library id of an mmproj*.gguf). */
export async function setMmproj(id, mode, file) {
  const r = await ask('POST', '/models/settings', { model: id, mmproj: mode === 'file' ? { mode, file } : { mode } });
  keep(id, r);
  notify('hub');
  return r;
}
export async function projectors() { return (await ask('GET', '/models/projectors')).data || []; }

export async function saveProfile(id, profile) {
  const r = await ask('POST', '/models/profiles', { model: id, profile });
  keep(id, r);
  notify('hub');
  return r;
}
export async function deleteProfile(id, name) {
  const r = await ask('POST', '/models/profiles/delete', { model: id, name });
  keep(id, r);
  notify('hub');
  return r;
}
export async function setDefaultProfile(id, name) {
  const r = await ask('POST', '/models/settings', { model: id, default_profile: name });
  keep(id, r);
  notify('hub');
  return r;
}

/** The profile name rules of the backend, checked before asking: a sentence, or '' when the name is fine. */
export function profileNameProblem(name, existing = [], except = '') {
  if (!name) return t('hub.give_the_profile_a_name');
  if (name !== name.trim()) return t('hub.the_name_cant_start_or');
  if ([...name].length > 96) return t('hub.the_name_can_be_at');
  if ([...name].some((c) => c < ' ' || c === '\x7f')) return t('hub.the_name_cant_contain_control');
  if (existing.some((n) => n !== except && n.toLowerCase() === name.toLowerCase())) return t('hub.a_profile_with_this_name');
  if (!except && existing.length >= 32) return t('hub.a_model_can_have_at');
  return '';
}

/* ---------- the resource check ---------- */
/** What the engine says about loading this model with these options: fits or not, memory needed, what a projector or a draft model adds. */
export async function fit(id, opt = {}) {
  const key = JSON.stringify([id, opt]);
  const hit = H.fits.get(key);
  if (hit && Date.now() - hit.at < 15000) return hit.report;
  const r = await ask('POST', '/models/fit', { model: id, ...opt });
  H.fits.set(key, { at: Date.now(), report: r.report });
  return r.report;
}
export const dropFits = () => H.fits.clear();

const EXTRA_NAME = { mmproj: lz('hub.vision_projector_mmproj'), draft: lz('hub.draft_model'), mtp: lz('hub.mtp_prediction_block') };
export const extraName = (e) => EXTRA_NAME[e.kind] || e.label || t('hub.extra_model');

/* ---------- the speed test ---------- */
let benchTimer = null;
function takeBench(s) {
  const was = H.bench.running;
  H.bench.running = !!s.running; H.bench.progress = s.progress || null; H.bench.last = s.last || null;
  clearTimeout(benchTimer);
  if (H.bench.running) benchTimer = setTimeout(() => benchStatus().catch(() => {}), 700);
  else if (was) loadResults();
  notify('bench');
}
export async function benchStatus() { takeBench(await ask('GET', '/bench')); }
export async function startBench() {
  H.bench.error = null; H.bench.starting = true; notify('bench');
  try { await ask('POST', '/bench'); await benchStatus(); } catch (e) { H.bench.error = e.message; throw e; } finally { H.bench.starting = false; notify('bench'); }
}
export async function cancelBench() { await ask('POST', '/bench/cancel'); await benchStatus(); }
export async function loadResults() {
  try { H.results = (await ask('GET', '/bench/results', null, 'limit=100')).data || []; } catch { H.results = H.results || []; }
  notify('bench');
}

/* ---------- live numbers: speed while a request runs, progress while a model loads ---------- */
/** Tokens per second of the request running right now (the engine's own figure), else the last finished answer's. */
export const liveTps = (m) => (m?.state === 'generating' && m.live_decode_tps != null ? m.live_decode_tps : (m?.engine_speed || m?.last_speed)?.decode_tps ?? null);
export const isLiveTps = (m) => m?.state === 'generating' && m.live_decode_tps != null;
const STAGE = { starting: lz('hub.starting_engine'), loading_weights: lz('hub.loading_weights'), warming_up: lz('hub.warming_up'), finishing: lz('hub.finishing') };
/** Progress of a model load: a 0..1 fraction (or null), and the words next to the bar. An estimate says so. */
export function loadInfo(m) {
  const p = m?.loading_progress, est = m?.loading_progress_source === 'estimate';
  const stage = STAGE[m?.loading_stage] || '';
  const pct = p == null ? null : Math.max(0, Math.min(1, p));
  return { pct, estimate: est, text: `${pct == null ? t('hub.loading') : t('hub.about', { pct: Math.round(pct * 100) })}${pct != null && est ? t('common.estimate') : ''}${stage ? ` · ${stage}` : ''}` };
}

/** What GET /running says, read once per loaded model (reset by the 'instance' notice below). */
export function ensureRunning() {
  if (S.instance?.state !== 'running' || H.running || H.runningAsked === S.instance.started_ms) return;
  H.runningAsked = S.instance.started_ms;
  loadRunning();
}
export function ensureBench() {
  if (H.benchAsked) return;
  H.benchAsked = true;
  benchStatus().catch(() => {});
  loadResults();
}

/** The resource check for a model with the options in `opt`, from the cache. The first call starts the request and tells the page with a 'hub' notice. */
export function fitNow(id, opt = {}) {
  if (!id) return null;
  const key = JSON.stringify([id, opt]);
  const hit = H.fits.get(key);
  if (hit && Date.now() - hit.at < 15000) return hit.report;
  if (!H.fitBusy.has(key)) {
    H.fitBusy.add(key);
    fit(id, opt).catch(() => { H.fits.set(key, { at: Date.now(), report: null }); }).finally(() => { H.fitBusy.delete(key); notify('hub'); });
  }
  return hit?.report ?? null;
}
const gbOf = (b) => (b / 1e9).toFixed(2);
/** "All on the GPU", "28 of 40 layers on the GPU"... from the engine's English offload label. */
function offloadText(o) {
  if (!o) return '';
  if (o === 'fully on the GPU') return t('hub.all_on_the_gpu');
  if (o === 'CPU only') return t('hub.cpu_only');
  let m = /^(\d+)\/(\d+) layers on the GPU$/.exec(o);
  if (m) return t('hub.of_other_on_the_gpu', { m: m[1], m2: m[2] });
  m = /^experts of (\d+)\/(\d+) layers in RAM$/.exec(o);
  if (m) return t('hub.expert_weights_of_of_layers', { m: m[2], m2: m[1] });
  return '';
}
/** The engine's verdict on a launch, worded from its fields (the engine's English `message` stays behind a Details toggle). Returns { fits, confirmed, text, raw, estimated, unconfirmed }.
 *  `unconfirmed` is what Plinth could not establish (a card its free memory was unreadable on, a device set it cannot map,
 *  an engine that picks its own cards, such as PolyStrata's dynamic residency). The engine's own `fits` is kept as it is -
 *  unconfirmed never turns into a refusal - but the sentence no longer calls it a fit, and every line stays in Details. */
export function fitText(r) {
  if (!r) return null;
  const num = (v) => (v != null ? `${gbOf(v)} GB` : '—');
  const unconfirmed = (Array.isArray(r.unconfirmed) ? r.unconfirmed : []).filter(Boolean);
  let text;
  if (r.fits && unconfirmed.length) {
    // The figures may hold, but Plinth could not confirm them: a warning that says why, not a promise and not a refusal.
    text = `${t('hub.fits_unconfirmed', { why: unconfirmed[0] })}${offloadText(r.offload) ? t('hub.text', { offload: offloadText(r.offload) }) : ''}`;
  } else if (r.fits && r.estimated === false) {
    // No figure was made (a cache word Plinth cannot size, a launch it cannot estimate): say unknown, never
    // "Fits: needs about 0.00 GB". The engine's own limits were checked and a start is not stopped.
    text = t('hub.no_estimate_unknown');
  } else if (r.fits) {
    text = `${t('hub.fits_needs_about_of_vram', { need_vram_bytes: num(r.need_vram_bytes), need_ram_bytes: num(r.need_ram_bytes) })}${offloadText(r.offload) ? t('hub.text', { offload: offloadText(r.offload) }) : ''}`;
  } else {
    const why = r.code && (hasKey(`msg.${r.code}`) || hasKey(`msg.${r.code}.what`)) ? msgText({ code: r.code, params: r.params || {} }) : t('hub.doesnt_fit_like_this');
    const have = [r.free_vram_bytes != null ? t('hub.of_vram_free', { free_vram_bytes: num(r.free_vram_bytes) }) : '', r.free_ram_bytes != null ? t('hub.of_memory_free', { free_ram_bytes: num(r.free_ram_bytes) }) : ''].filter(Boolean).join(t('common.text'));
    text = `${t('hub.doesnt_fit', { why })}${r.need_vram_bytes ? th('hub.needs_about_of_vram_and', { need_vram_bytes: raw(num(r.need_vram_bytes)), need_ram_bytes: raw(num(r.need_ram_bytes)), have: raw(have ? t('hub.currently', { have }) : '') }) : ''}`;
  }
  // The engine's own English lines, the unconfirmed ones and its notes: one line each, in the order it named them.
  const detail = [...new Set([r.message, ...unconfirmed, ...(r.notes || [])].filter(Boolean))].join('\n');
  return { fits: !!r.fits, confirmed: !!r.fits && !unconfirmed.length && r.estimated !== false, text, raw: detail, estimated: r.estimated !== false, unconfirmed };
}
/** A Details toggle with the engine's own English text; stays open across redraws. */
export const rawDetails = (key, raw) => (raw ? `<details class="est-raw" data-keep="${esc(key)}"${H.open.has(`keep:${key}`) ? ' open' : ''}><summary class="t-meta">${t('hub.details')}</summary><p class="t-meta mono">${esc(raw).replace(/\n/g, '<br>')}</p></details>` : '');

/** Legend rows ([class, label, "x.xx"]) for what the projector, draft model and MTP blocks add to video memory. */
export const extraRows = (r) => (r?.extras || []).filter((e) => (e.vram_bytes || 0) > 0).map((e) => ['c4', extraName(e), gbOf(e.vram_bytes)]);

/* ---------- the speed test: one panel for the workspace and the monitor ---------- */
const STEP = { starting: lz('hub.preparing'), 'warm-up': lz('hub.warming_up') };
export function stepText(step = '') {
  const m = /^prompt (\d+)/.exec(step);
  return m ? t('hub.test_with_a_token_prompt', { m: m[1] }) : STEP[step] || step || t('hub.preparing');
}
export const buildText = (b = {}) => [b.version, b.backend].filter(Boolean).join(' · ') || '—';
export const engineName = (id) => ENGINE_NAME?.[id] || ENGINE_LABEL[id] || id || '—';

/** prefill / decode / first-token time of one result: three numbers a person can compare. */
export function benchStats(r) {
  const s = r?.summary || {};
  const st = (k, v, u) => `<div class="stat"><span class="t-meta">${k}</span><b class="tabular">${v}<span class="unit"> ${u}</span></b></div>`;
  return `<dl class="stat-grid bench-stats">${st(t('common.reading_the_prompt_prefill'), s.prefill_tps != null ? fmtTps(s.prefill_tps) : '—', 'tok/s')}${st(t('common.generating_decode'), s.decode_tps != null ? fmtTps(s.decode_tps) : '—', 'tok/s')}${st(t('common.first_token'), s.ttft_ms != null ? fmtMs(s.ttft_ms) : '—', '')}</dl>`;
}
export const resultMeta = (r) => `${esc(engineName(r.engine))} · ${esc(buildText(r.build))} · ${esc(optionsText(r.options, r.preset))}`;

/** The benchmark panel body. `id` makes the element ids unique when the panel is on two pages. */
export function benchPanel(id, compact = false) {
  const b = H.bench, run = S.instance?.state === 'running';
  const p = b.progress, pct = p && p.steps_total ? Math.min(1, p.steps_done / p.steps_total) : 0;
  const last = b.last;
  let body;
  if (b.running) {
    body = `<div class="bar" id="${id}-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('hub.benchmark_progress')}"><i></i></div>
      <p class="t-meta" id="${id}-step">${th('hub.step_of', { steps_done: raw((p?.steps_done ?? 0) + 1), steps_total: raw(p?.steps_total ?? '?'), step: stepText(p?.step) })}</p>
      <div class="chips"><button class="btn btn-outline sm" data-action="bench-cancel">${ico('close', true)}${t('hub.cancel_benchmark')}</button></div>`;
  } else {
    body = `<div class="chips"><button class="btn btn-primary sm" data-action="bench-start" ${run && !b.starting ? '' : 'aria-disabled="true"'}>${ico('gauge', true)}${b.starting ? t('hub.starting') : t('common.benchmark')}</button>${!run ? t('hub.start_a_model_first_to') : ''}</div>
      ${b.error ? `<div class="notice caution" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(b.error)}</p></div></div>` : ''}
      ${last ? (compact ? `<p class="t-meta">${last.status === 'completed' ? t('hub.latest_benchmark_prompt_generation_tok', { prefill_tps: fmtTps(last.summary.prefill_tps), decode_tps: fmtTps(last.summary.decode_tps), ttft_ms: fmtMs(last.summary.ttft_ms) }) : last.status === 'cancelled' ? t('hub.the_last_benchmark_was_cancelled') : `${t('hub.the_last_benchmark_failed')}${esc(last.error || t('hub.unknown_reason'))}`}</p>` : `<div class="bench-last">${last.status === 'completed' ? benchStats(last) : `<p class="t-meta">${last.status === 'cancelled' ? t('hub.the_last_benchmark_was_cancelled_2') : `${t('hub.the_last_benchmark_failed')}${esc(last.error || t('hub.unknown_reason'))}`}</p>`}<p class="t-meta">${esc(last.model || '')} · ${resultMeta(last)}</p></div>`) : (run && !compact ? t('hub.a_benchmark_makes_the_running') : '')}`;
  }
  return `<div class="bench" id="${id}">${body}</div>`;
}

/**
 * Moves one running benchmark's bar and step line in place (issue #70) and returns true when both are already on the
 * page, so the screen can skip repainting the panel on every bench tick. A start/finish changes the panel's shape
 * and the caller redraws it once.
 */
export function patchBench(root, id) {
  const b = H.bench;
  if (!b.running || !root) return false;
  const p = b.progress, pct = p && p.steps_total ? Math.min(1, p.steps_done / p.steps_total) : 0;
  const bar = root.querySelector(`#${id}-bar`);
  if (!patchBar(bar, pct)) return false;
  const step = root.querySelector(`#${id}-step`);
  if (step) { const text = th('hub.step_of', { steps_done: raw((p?.steps_done ?? 0) + 1), steps_total: raw(p?.steps_total ?? '?'), step: stepText(p?.step) }); if (step.innerHTML !== text) step.innerHTML = text; }
  return true;
}

export const actions = {
  async 'bench-start'(b) { try { await startBench(); } catch (e) { toast(e.message, 'error'); } },
  async 'bench-cancel'() { try { await cancelBench(); toast(t('hub.benchmark_cancelled'), 'close'); } catch (e) { toast(e.message, 'error'); } },
};

/* ---------- text helpers ---------- */
/** "Context 8192 · GPU layers: 32 · ..." from the launch options the engine reports. */
export function optionsText(o = {}, preset) {
  const p = [];
  if (preset) p.push(PRESET_NAME[preset] || preset);
  if (o.context) p.push(t('hub.context', { context: o.context }));
  if (o.gpu_layers != null) p.push(t('hub.gpu_layers', { gpu_layers: o.gpu_layers }));
  if (o.n_cpu_moe != null) p.push(t('hub.experts_of_layers_in_memory', { n_cpu_moe: o.n_cpu_moe }));
  if (o.mmproj === 'off') p.push(t('hub.vision_off'));
  else if (o.mmproj?.file) p.push(t('hub.vision_chosen_file'));
  if (o.draft_model) p.push(t('hub.draft_model'));
  if (o.mtp) p.push('MTP');
  if (o.embedding) p.push(t('hub.embedding_mode'));
  // the engine tuning a profile or a running launch carries (an empty field is Plinth's default and says nothing)
  const g = o.tuning || {};
  if (g.cache_type) p.push(t('hub.cache_type', { cache_type: g.cache_type }));
  if (g.flash_attn != null) p.push(g.flash_attn ? 'Flash Attention' : t('hub.flash_attention_off'));
  if (g.batch) p.push(t('hub.batch_size_tokens', { batch: g.batch }));
  if (g.threads) p.push(t('hub.threads_count', { threads: g.threads }));
  if (g.parallel > 1) p.push(t('hub.parallel_slots', { parallel: g.parallel }));
  // speculative decoding is PolyStrata's own choice (issue #135); auto is Plinth's default, and an explicit off or mtp says so in
  // the line. A profile of PolyStrata that leaves it default says auto, because that is the start it makes.
  if (g.drafting === 'mtp') p.push(t('hub.drafting', { mode: t('hub.drafting_mtp') }));
  else if (g.drafting === 'off') p.push(t('hub.drafting', { mode: t('hub.drafting_off') }));
  else if (o.engine === 'polystrata') p.push(t('hub.drafting', { mode: t('hub.drafting_auto') }));
  if ((o.extra_args || []).length) p.push(t('hub.extra_args_count', { n: o.extra_args.length }));
  return p.join(' · ') || t('common.recommended');
}
export const profileText = (p) => optionsText({ context: p.context, gpu_layers: p.gpu_layers, n_cpu_moe: p.n_cpu_moe, draft_model: p.draft_model, mtp: p.mtp, embedding: p.embedding, tuning: p.tuning, extra_args: p.extra_args, engine: p.engine }, p.preset);

/** The vision tag of a model that has a projector. Colour: mist (information about what the model can do). Sage is for a ready state and lavender for beta (design/brand/BRAND.md), so neither fits a capability. */
export const visionBadge = (row) => (row?.vision ? `<span class="badge mist plain" title="${esc(row.mmproj || '')}">${ico('eye', true)}${t('hub.vision')}</span>` : '');

/**
 * The multimodal state of a card, a library row or a plan (issue #73 and the 0.1.5 model list report): whether the model understands
 * images, whether a projector is here, and whether its repository ships one. The two missing-projector cases
 * are worded apart — "the repository ships one, the download brings it" and "there is none" — so a card never
 * claims a file is missing that the repository publishes. A native pack answers from its extension and never
 * warns. The decision itself is js/visionstate.js, which the tests and the backend's `label()` mirror.
 */
export function multimodalBadge(state, task) {
  return visionBadgeHtml(state, { t, ico, esc, task });
}
/** The auto-load tag of a model the gateway loaded for a request. Colour: mist, as asked. */
export const autoBadge = () => `<span class="badge mist plain">${ico('bolt', true)}${t('common.auto_load')}</span>`;

/** A switch the same way the settings page draws one. */
export const switchHtml = (attrs, on, label, disabled = false) => `<label class="switch"><input type="checkbox" ${attrs} ${on ? 'checked' : ''} ${disabled ? 'disabled' : ''}><span class="track"></span><span>${esc(label)}</span></label>`;

/* ---------- per-model settings: auto-load and vision ---------- */
export const AUTO_NOTE = lz('hub.when_a_request_needs_this');

export async function loadProjectors() {
  try { H.projectors = await projectors(); } catch { H.projectors = []; }
  notify('hub');
}
const base = (id) => String(id).split('/').pop();
const projSize = (id) => { for (const l of S.library) { const f = l.files.find((x) => x.id === id); if (f) return f.size_gb; } return null; };

/** One sentence about the vision projector of a model row: which file, from where, how big. A native pack
 *  never warns about a projector (issue #73): the engine reads its pictures itself. A row that cannot name its
 *  projector never prints the word "null" (issue #104 item 2).
 *
 *  A native pack's sentence is the pack's own fact (issue #282) — its tower, no tower, a pack nobody could read,
 *  or the user's own choice — never its extension. */
export function visionText(row) {
  const name = projectorName(row.mmproj);
  const sz = name && row.vision ? projSize(row.mmproj) : null;
  const size = sz != null ? t('hub.text_2', { sz: fmtGb(sz) }) : '';
  if (row.multimodal?.kind === 'native_pack') {
    if (row.mmproj_source === 'override' && name) return t('hub.vision_state_native_pack_manual', { mmproj: name });
    switch (visionState(row.multimodal)) {
      case 'native_pack_off': return t('hub.vision_state_native_pack_off');
      case 'native_pack_no_tower': return t('hub.vision_state_native_pack_no_tower');
      case 'native_pack_unknown': return t('hub.vision_state_native_pack_unknown');
      default: return t('hub.vision_state_native_pack');
    }
  }
  switch (row.mmproj_source) {
    case 'folder': return name ? t('hub.uses_from_the_same_folder', { mmproj: name, size }) : t('hub.no_vision_projector_file_found');
    // a chosen file that is gone: the setting names it and says where it can come back from, instead of "null"
    case 'override': return name ? (row.vision ? t('hub.uses_your_chosen', { mmproj: name, size }) : t('hub.chosen_projector_not_here', { mmproj: name })) : t('hub.no_vision_projector_file_found');
    case 'off': return t('hub.turned_off_this_model_is');
    default: return t('hub.no_vision_projector_file_found');
  }
}

let uid = 0;
function visionControl(id, row) {
  const projs = H.projectors || [];
  const name = projectorName(row.mmproj);
  // without a name there is no "file:" entry to select: the setting falls back to automatic (never to "file:null")
  const cur = row.mmproj_source === 'off' ? 'none' : row.mmproj_source === 'override' && name ? `file:${row.mmproj}` : 'auto';
  const n = `mm-${++uid}`;
  const files = projs.map((p) => `<option value="file:${esc(p)}"${cur === `file:${p}` ? ' selected' : ''}>${esc(base(p))}${projSize(p) != null ? th('hub.text_3', { p: raw(fmtGb(projSize(p))) }) : ''}</option>`).join('');
  const missing = name && row.mmproj_source === 'override' && !projs.includes(row.mmproj) ? `<option value="file:${esc(row.mmproj)}" selected>${th('hub.file_not_found', { mmproj: name })}</option>` : '';
  return `<div class="field ms-vision"><label for="${n}">${t('hub.vision_image_input')}</label>
    <select class="input" id="${n}" data-hub="mmproj" data-id="${esc(id)}">
      <option value="auto"${cur === 'auto' ? ' selected' : ''}>${t(visionAutoKey(row.multimodal, row.name || row.id))}</option>
      <optgroup label="${ta('hub.choose_file')}">${files || `<option disabled>${t('hub.no_other_vision_projector_files')}</option>`}${missing}</optgroup>
      <option value="none"${cur === 'none' ? ' selected' : ''}>${t('hub.off_use_as_a_text')}</option>
    </select><span class="hint">${esc(visionText(row))}</span></div>`;
}

/** The model settings block of one model file: the auto-load switch (with the one-line rule) and the vision setting. */
export function modelSettingsBlock(id) {
  const row = H.models.get(id);
  if (!row) return '';
  if (H.projectors == null) { H.projectors = []; loadProjectors(); }
  const auto = row.auto_load === 'allow';
  // A native pack reads pictures through the engine itself: never warn about a missing projector (#73). Its own
  // files say whether it has a tower at all (issue #282), and the setting stays reachable so the person can turn
  // pictures off or ask for them by hand.
  const nativePack = row.multimodal?.kind === 'native_pack';
  const showVision = nativePack || row.mmproj_source !== 'none' || (H.projectors || []).length > 0;
  // js/visionstate.js decides: a library row's files are here, so the case that warns is one whose repository has
  // no projector at all (a repository that ships one is only ever "not downloaded yet", and the setting offers it).
  const missingProjector = visionState(row.multimodal) === 'vision_without_projector';
  const wordKey = visionSummaryKey(row.multimodal, row);
  const word = wordKey ? t(wordKey) : '';
  return `<details class="model-set" data-id="${esc(id)}"${H.open.has(id) ? ' open' : ''}>
    <summary class="t-meta">${t('hub.model_settings')} ${auto ? t('common.allow_auto_load') : t('hub.dont_auto_load')}${word}</summary>
    <div class="ms-body">
      <div class="ms-auto">${switchHtml(`data-hub="autoload" data-id="${esc(id)}"`, auto, t('common.allow_auto_load'))}<p class="t-meta">${AUTO_NOTE}</p></div>
      ${missingProjector ? `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-meta">${t('hub.vision_state_projector_missing')}</p></div></div>` : ''}
      ${showVision ? visionControl(id, row) : ''}
      ${row.settings_error ? `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-meta">${th('hub.the_saved_settings_for_this', { settings_error: row.settings_error })}</p></div></div>` : ''}
    </div></details>`;
}

export async function onChange(e) {
  const box = e.target, k = box.dataset?.hub;
  if (!k) return;
  const id = box.dataset.id;
  try {
    if (k === 'autoload') { await setAutoLoad(id, box.checked); toast(box.checked ? t('hub.this_model_can_now_be') : t('hub.this_model_will_no_longer'), 'bolt'); }
    else if (k === 'mmproj') {
      const v = box.value;
      await (v === 'auto' || v === 'none' ? setMmproj(id, v) : setMmproj(id, 'file', v.slice(5)));
      dropFits();
      toast(v === 'none' ? t('hub.vision_turned_off') : v === 'auto' ? t('hub.vision_use_the_file_in') : t('hub.switched_to_the_vision_projector'), 'eye');
    }
  } catch (err) {
    if (k === 'autoload') box.checked = !box.checked;
    toast(err.message, 'error');
    await loadModels();
  }
}
// The open/closed state of a settings block survives a redraw.
document.addEventListener('toggle', (e) => {
  const d = e.target;
  if (d?.matches?.('details.model-set')) { if (d.open) H.open.add(d.dataset.id); else H.open.delete(d.dataset.id); }
  if (d?.matches?.('details[data-keep]')) { const k = `keep:${d.dataset.keep}`; if (d.open) H.open.add(k); else H.open.delete(k); }
}, true);

// A change of the running model (UI start, stop, auto-load, idle unload) changes what /running says.
subscribe((what) => {
  if (what === 'instance') { H.running = null; if (S.instance?.state === 'running') loadRunning(); }
  // The library may have changed (a download finished, a folder was imported): read the model list again on next use.
  if (what === 'refresh') { H.ready = false; H.meta.clear(); failed.clear(); dropFits(); }
});
