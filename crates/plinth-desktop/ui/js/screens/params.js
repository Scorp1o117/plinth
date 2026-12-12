// Launch parameters (issue #219): one editor for one model's launch file, reachable from the model card, the
// running instance, Studio and Prepare. The catalog says which controls the engine really has (GET
// /params/catalog); the file says what this model starts with (GET/POST /models/params); the command preview is
// built from the same values, so what is shown is what the start uses.
import { $, esc, ico, toast, bad, go, gb, hint, applyVars, copyButton, errorBlock, confirmDialog, ENGINE_NAME } from '../util.js';
import { CTX_MIN, CTX_STEP, ctxMax, ctxClamp, ctxExact, ctxCommitExact, ctxFacts } from '../ctxlen.js';
import { yarnPreview } from '../yarn.js';
import { parseExtraArgs, formatExtraArgs } from '../extraargs.js';
import { S, cardOf, card, loadLibrary } from '../store.js';
import { H, ask, fitNow, fitText, rawDetails, extraRows, ensureModels, ensureMeta, settingsOf, saveProfile, profileNameProblem, PRESET_NAME } from '../hub.js';
import { api } from '../api.js';
import { t, th, ta, raw } from '../i18n.js';

const el = () => $('[data-view=params]');
const ID_RE = /^#\/models\/params\/(.+)$/;

// Every value the person did not choose is '' : an empty value is Plinth's default. The launch file leaves such a
// field out, so a file that sets nothing starts exactly what Plinth would choose for this PC and engine.
const T = {
  id: '', repo: '', file: '', entry: null, engine: 'llama_cpp', preset: 'balanced', alias: '', embedding: false,
  vals: null, saved: '', probe: null, catalog: [], loadedFor: '', file_: null, fingerprint: null, conflict: null, revision: null,
  keep: {}, touched: new Set(), busy: false, err: '', q: '', path: '', fileOpen: false,
};

// A `.strata` pack is the Strata *native* route, which reads fewer options than the GGUF route: its catalog and its
// accepted tuning fields are the native ones (`GET /params/catalog?native=true`).
const nativeStrata = () => T.engine === 'strata' && /\.strata$/i.test(T.file || '');
const tuningSupport = () => TUNING_OF[!nativeStrata() || T.engine !== 'strata' ? T.engine : 'strata_native'] || {};

const NUM_DEFAULTS = { ctx: null, ngl: 99, cpu_moe: false, kv: '', fa: '', batch: '', threads: '', parallel: '', vram_reserve_mib: '', ram_keep_gib: '', pool_workers: '', prefill: '', conversation_cache_mib: '', projector_on_cpu: '', drafting: '', devices: '', alias: '', embedding: false, yarn: '', extra_args: [] };

// Which engines the catalog was made for, when the endpoint is not there (a management API of another build): the
// adapter list of 0.1.9, so a screen never offers a control the engine does not have.
const TUNING_OF = {
  llama_cpp: { kv: true, fa: true, batch: true, threads: true, parallel: true, projector_on_cpu: true, drafting: true, devices: true, yarn: true },
  strata: { kv: true, vram_reserve_mib: true, ram_keep_gib: true, pool_workers: true, prefill: true, conversation_cache_mib: true, devices: true },
  polystrata: { kv: true, threads: true, vram_reserve_mib: true, conversation_cache_mib: true, drafting: true, devices: true },
  basalt: { devices: true },
};

const KV_OPTIONS = { polystrata: ['f16', 'q8_0', 'q4_0', 'nvfp4'] };
const kvOptions = (engine) => KV_OPTIONS[engine] || ['f16', 'q8_0', 'q4_0'];
const cardsOf = () => (S.hw?.gpus || []).map((g, i) => ({ ...g, n: Number.isInteger(g.engine_index) ? g.engine_index : i })).filter((g) => Number.isInteger(g.engine_index)).sort((a, b) => a.n - b.n);
const chosenOf = (v) => (Array.isArray(v) ? v : []);
const deviceMode = (v) => (Array.isArray(v) ? 'chosen' : v === 'cpu' ? 'cpu' : '');

// The preset is a launch choice of its own (it is in the file), so a page is unsaved when either the preset or a value
// changed: comparing only `T.vals` left a new preset with no Save to press (it was never written).
const snapshot = () => JSON.stringify([T.preset, T.vals]);
const dirty = () => snapshot() !== T.saved;
// The model the engine is holding right now (running, starting or stopping), or null. `liveState` is the guard that
// keeps the bar and the start action from offering a second start for a model that already has one.
function instOf() {
  const i = S.instance;
  if (!i || i.repo !== T.repo || i.file !== T.file) return null;
  // A pinned filename can occur at more than one commit. A legacy instance may lack a revision.
  const row = rowFor(T.id);
  if (!row) return null;
  if (i.revision) return i.revision === row.revision ? i : null;
  const ambiguous = S.library.some(l => l !== row.lib && l.repo === i.repo && (l.files || []).some(f => f.name === i.file));
  return ambiguous ? null : i;
}
const liveState = () => { const i = instOf(); return !!i && ['running', 'starting', 'stopping'].includes(i.state); };
/** The model the engine is holding that is NOT this one, or null. Starting this model would stop it, so this page
 *  offers no start at all while one of these is there (the stop is the person's own move on 运行管理). */
const otherLive = () => {
  const i = S.instance;
  return i && !instOf() && ['running', 'starting', 'stopping'].includes(i.state) ? i : null;
};
const otherName = (i) => i?.name || i?.file || i?.repo || '';
const curLine = () => (T.vals ? `${T.engine}|${T.vals.ctx}|${T.vals.kv}|${T.vals.fa}|${T.vals.batch}|${T.vals.threads}|${T.vals.parallel}|${T.vals.drafting}|${T.vals.projector_on_cpu}|${T.vals.ngl}|${T.vals.cpu_moe}|${JSON.stringify(T.vals.devices)}|${JSON.stringify(T.vals.extra_args)}` : '');
const elName = () => T.entry?.name || T.file || T.id;

/** The row of the library a model id belongs to (repo, revision, entry) or null. */
function rowFor(id) {
  for (const l of S.library || []) {
    for (const f of l.files || []) if (f.id === id) return { repo: l.repo, revision: l.revision, entry: f, lib: l };
  }
  return null;
}

/** The library id of the model the app is looking at, for the `#/prepare/config` entry (no id in the address). Only a
 *  row that really holds the selected file can name it: the first entry of a row is NOT this model's file (a mixed
 *  family folder lists the quantization nobody selected), and the revision narrows the row. No row, no id: the page
 *  then answers with the pick-a-model state instead of inventing a model. */
export function currentId() {
  const cur = S.current;
  if (!cur?.repo || !cur.file) return '';
  const rows = (S.library || []).filter((x) => x.repo === cur.repo);
  // A row with a revision that is *known and different* is another revision of this model: never that one. A row with
  // no revision at all is a folder name (`main`, an import), so the file name is still the whole identity there.
  for (const r of rows.filter((r) => cur.revision && r.revision === cur.revision).concat(rows.filter((r) => !r.revision))) {
    const f = (r.files || []).find((y) => y.name === cur.file);
    if (f) return f.id;
  }
  return '';
}

function deepId() {
  const m = String(location.hash).match(ID_RE);
  if (!m) return '';
  try { return decodeURIComponent(m[1]); } catch { return m[1]; }
}

/** The route this editor writes: `#/models/params/<model id>`; `#/prepare/config` stays the Prepare entry. */
export const pathOf = (id) => `models/params/${encodeURIComponent(id)}`;

const specOf = (key) => T.catalog.find((p) => p.key === key);
const catOk = (key) => {
  const p = specOf(key);
  if (p) return p.supported;
  // no catalog (another build's API): the adapter list is still the truth
  const f = key.replace(/^tuning\./, '');
  if (key.startsWith('tuning.')) return !!tuningSupport()[f];
  return true;
};
const catWhy = (key) => {
  const p = specOf(key);
  return p && !p.supported ? t(p.why_not === 'format_only' ? 'params.why_format_only' : 'params.why_no_option') : '';
};
const specWhy = (key, fallback) => {
  const p = specOf(key);
  return p ? t(p.description) : fallback;
};
const unitOf = (key) => {
  const p = specOf(key);
  return p && p.unit && p.unit !== 'none' ? t(`params.unit.${p.unit}`) : '';
};

/** Fills T from the file (or from the older settings presets when there is no file yet). */
function fromFile(file) {
  const v = { ...NUM_DEFAULTS };
  T.keep = {};
  T.touched = new Set();
  // The file's own split (layers on the GPU, experts in RAM) is remembered raw: the layer slider cannot show a value
  // above the model's layer count, so a file saying 100 is written back as 100 unless the person moved the control.
  // The context is kept the same way: the slider's steps cannot show a length another tool wrote (100000), so the
  // file's own number is written back unless the person moved the control (issue #279 review).
  if (file) { T.keep.gpu_layers = file.gpu_layers ?? null; T.keep.n_cpu_moe = file.n_cpu_moe ?? null; T.keep.ctx = file.context ?? null; }
  if (!file) {
    const legacy = S.settings?.presets?.[T.repo]?.[T.file] || {};
    Object.assign(v, legacy);
    v.ctx = v.ctx ?? defaultsCtx();
    v.ngl = v.ngl ?? 99;
    v.extra_args = [...(v.extra_args || [])];
    return v;
  }
  const tu = file.tuning || {};
  v.ctx = file.context ?? defaultsCtx();
  v.ngl = file.gpu_layers ?? 99;
  v.cpu_moe = file.n_cpu_moe != null;
  v.kv = tu.cache_type || '';
  v.fa = tu.flash_attn === true ? 'on' : tu.flash_attn === false ? 'off' : '';
  v.batch = tu.batch ?? '';
  v.threads = tu.threads ?? '';
  v.parallel = tu.parallel ?? '';
  v.vram_reserve_mib = tu.vram_reserve_mib ?? '';
  v.ram_keep_gib = tu.ram_keep_gib ?? '';
  v.pool_workers = tu.pool_workers ?? '';
  v.prefill = tu.prefill ?? '';
  v.conversation_cache_mib = tu.conversation_cache_mib ?? '';
  v.projector_on_cpu = tu.projector_on_cpu === true ? 'on' : tu.projector_on_cpu === false ? 'off' : '';
  v.drafting = tu.drafting || '';
  v.yarn = tu.yarn_target ?? '';
  v.devices = Array.isArray(tu.devices) ? [...tu.devices] : tu.devices === 'cpu' ? 'cpu' : '';
  v.alias = file.alias || '';
  v.embedding = !!file.embedding;
  v.extra_args = [...(file.extra_args || [])];
  // fields this editor does not draw are carried through a save untouched, never silently dropped
  Object.assign(T.keep, { draft_model: file.draft_model, ple_gguf: file.ple_gguf, mtp: file.mtp });
  T.preset = file.preset || 'balanced';
  return v;
}

function defaultsCtx() {
  const c = cardOf(T.repo), f = T.entry;
  const v = c && f ? f.verdict : null;
  return v?.ctx || 8192;
}

/** The launch file the values describe. Only what the person set is written; an empty control is left out. */
function toFile() {
  const v = T.vals, c = cardOf(T.repo), L = T.probe?.layers || 0;
  const file = {
    schemaVersion: 1,
    model: T.id,
    engine: T.engine,
    preset: T.preset || 'balanced',
    // The context the person moved is the one written; a length the file already stated is written back as it was, so
    // saving something else (an alias, a tuning field) never turns an explicit value into a slider step.
    context: T.touched.has('ctx') ? (Number(v.ctx) || null) : (T.keep.ctx != null ? Number(T.keep.ctx) : (Number(v.ctx) || null)),
    alias: String(v.alias || '').trim() || null,
    embedding: !!v.embedding,
    extra_args: [...(v.extra_args || [])],
  };
  // The person's own choices win; otherwise the file's own split is written back exactly as it was. This matters for
  // a file written by another tool: the layer slider cannot show `gpu_layers: 100` (above the model's layer count), so
  // re-writing the slider's clamp would silently change a number nobody touched (issue #219 review).
  if (T.touched.has('cpu_moe')) {
    if (v.cpu_moe) file.n_cpu_moe = L || T.keep.n_cpu_moe || null;
    if (file.n_cpu_moe == null) delete file.n_cpu_moe;
  } else if (T.keep.n_cpu_moe != null) {
    file.n_cpu_moe = T.keep.n_cpu_moe;
  }
  if (T.touched.has('ngl')) {
    const n = Number(v.ngl);
    if (n < 99) file.gpu_layers = Math.min(n, L || n);
  } else if (T.keep.gpu_layers != null) {
    file.gpu_layers = T.keep.gpu_layers;
  }
  for (const k of ['draft_model', 'ple_gguf']) if (T.keep[k]) file[k] = T.keep[k];
  if (T.keep.mtp) file.mtp = true;
  const tu = tuningOf(v);
  if (Object.keys(tu).length) file.tuning = tu;
  return file;
}

function tuningOf(v) {
  const sup = tuningSupport(), tu = {};
  if (sup.kv && v.kv) tu.cache_type = v.kv;
  if (sup.fa && v.fa) tu.flash_attn = v.fa === 'on';
  if (sup.projector_on_cpu && v.projector_on_cpu) tu.projector_on_cpu = v.projector_on_cpu === 'on';
  const nums = { batch: 'batch', threads: 'threads', parallel: 'parallel', vram_reserve_mib: 'vram_reserve_mib', ram_keep_gib: 'ram_keep_gib', pool_workers: 'pool_workers', prefill: 'prefill', conversation_cache_mib: 'conversation_cache_mib' };
  for (const [k, field] of Object.entries(nums)) {
    if (!sup[k] || v[k] === '' || v[k] == null) continue;
    const text = String(v[k]).trim();
    if (field === 'conversation_cache_mib') {
      if (text.toLowerCase() === 'auto') tu[field] = 'auto';
      else if (/^\d+$/.test(text)) tu[field] = Number(text);
    } else if (/^\d+$/.test(text)) tu[field] = Number(text);
  }
  if (sup.drafting && v.drafting) tu.drafting = v.drafting;
  if (sup.yarn && v.yarn !== '' && v.yarn != null && Number(v.yarn) > 0) tu.yarn_target = Number(v.yarn);
  if (sup.devices) {
    if (Array.isArray(v.devices) && v.devices.length) tu.devices = [...v.devices];
    else if (v.devices === 'cpu') tu.devices = 'cpu';
  }
  return tu;
}

/* ---------- reading and writing the file ---------- */

async function load() {
  const model = T.id;
  const request = T.reading = Symbol();
  T.loadedFor = model;
  T.problem = null;
  T.backup = '';
  T.err = '';
  T.conflict = null;
  const row = rowFor(T.id);
  // A library file's id is `owner/repo/<revision>/<file>`: the revision folder is part of the identity of what is being
  // edited, and every ask below (the probe, the preview, the save, the restart) is about that revision. A pinned commit
  // that is not here is never answered from another revision (issue #279).
  const idParts = String(T.id).split('/');
  if (row) { T.repo = row.repo; T.file = row.entry.name; T.entry = row.entry; T.revision = row.revision || (idParts.length >= 3 ? idParts[2] : null); }
  else {
    // Not in the library listing (still indexing, or the row is gone): what the id says, exactly, and nothing else. The
    // file of *another* selection is never substituted for this model's own.
    T.repo = idParts.length >= 2 ? `${idParts[0]}/${idParts[1]}` : '';
    T.file = idParts[idParts.length - 1] || '';
    T.revision = idParts.length >= 3 ? idParts[2] : null;
    T.entry = null;
  }
  const probe = T.repo ? await api.probe(T.repo, T.revision, null, T.file || null).catch(() => null) : null;
  if (request !== T.reading) return;
  T.probe = probe;
  let r = null;
  try { r = await ask('GET', '/models/params', null, `model=${encodeURIComponent(T.id)}`); }
  catch (e) { if (request === T.reading) fileProblem(e); }
  if (request !== T.reading) return;
  T.file_ = r?.file || null;
  T.fingerprint = r?.fingerprint || null;
  T.path = r?.path || T.problem?.path || '';
  const fileEngine = T.file_?.engine;
  const active = instOf();
  const inst = active?.state === 'running' ? active.engine : '';
  const rowEngine = S.cards.get(T.repo)?.engines?.[0] || S.current?.engine || 'llama_cpp';
  T.engine = fileEngine || (S.current?.repo === T.repo ? S.current.engine : '') || inst || rowEngine;
  T.preset = T.file_?.preset || 'balanced';
  T.q = '';
  T.vals = fromFile(T.file_);
  T.vals.alias = T.file_?.alias || '';
  T.vals.embedding = !!T.file_?.embedding;
  T.saved = snapshot();
  await loadCatalog();
  if (request === T.reading) T.reading = null;
}

async function loadCatalog() {
  T.catalog = [];
  T.owned = [];
  const model = T.id;
  try {
    const r = await ask('GET', '/params/catalog', null, `engine=${encodeURIComponent(T.engine)}&native=${nativeStrata() ? 'true' : 'false'}`);
    if (model !== T.id) return;
    T.owned = r?.owned_flags || [];
    T.catalog = r?.params || [];
  } catch { /* the local catalog remains available */ }
}

function applyLoaded(r) {
  T.file_ = r?.file || null;
  T.fingerprint = r?.fingerprint || null;
  T.path = r?.path || T.path;
  T.conflict = null;
  if (r?.file) {
    T.preset = r.file.preset || T.preset;
    T.vals = fromFile(r.file);
    T.vals.alias = r.file.alias || '';
    T.vals.embedding = !!r.file.embedding;
  }
  T.saved = snapshot();
}

function fileProblem(e) {
  const p = e.params || {};
  let reason = p.detail || e.message;
  if (p.path && reason.startsWith(p.path)) reason = reason.slice(p.path.length).replace(/^[: ]+/, '');
  if (p.syntax) reason = t('params.invalid_json', { line: p.syntax[0], column: p.syntax[1] });
  else if (p.newerSchema) reason = t('params.newer_schema');
  else if (p.recoverable === false) reason = t('params.wrong_model');
  else if (p.fingerprint) reason = t('params.invalid_values', { detail: reason.replace(/^is not valid: /, '') });
  T.problem = { ...p, reason };
  T.path = T.problem.path || T.path;
  T.conflict = null;
}

async function recover(replace, button) {
  const problem = T.problem, model = T.id;
  if (T.busy || T.reading || !problem?.recoverable || !problem.fingerprint) return;
  if (replace && (!(dirty() || T.file_) || !extraOk(button) || rawConflicts().length)) return;
  const file = replace ? toFile() : null;
  const title = replace ? t('params.backup_replace') : t('params.backup_reset');
  const ok = await confirmDialog({ title, ok: title, danger: true,
    body: `<p>${replace ? t('params.confirm_replace') : t('params.confirm_reset')}</p><p class="mono">${esc(problem.path)}</p>` });
  if (!ok || model !== T.id || problem !== T.problem || T.busy) return;
  T.busy = true;
  T.err = '';
  try {
    const result = await ask('POST', replace ? '/models/params' : '/models/params/reset',
      { model, file, recover: true, expected: problem.fingerprint });
    if (model !== T.id) return;
    await load();
    if (model === T.id) T.backup = result.backup;
  } catch (e) {
    if (model !== T.id) return;
    if (e.params?.fingerprint || e.code === 'params_file_conflict') {
      T.problem = { path: problem.path, reason: t('params.recovery_changed') };
    } else T.err = e.message;
  } finally { T.busy = false; }
  await render();
  ($('#params-backup') || $('#params-problem'))?.focus();
}

async function save(expected = T.fingerprint) {
  if (T.busy || T.reading || T.problem) return false;
  const model = T.id;
  T.busy = true;
  T.err = '';
  try {
    const r = await ask('POST', '/models/params', { model: T.id, file: toFile(), expected });
    if (model !== T.id) return false;
    applyLoaded(r);
    toast(t('params.file_saved'), 'success');
    return true;
  } catch (e) {
    if (model !== T.id) return false;
    if (e.params?.fingerprint) fileProblem(e);
    else if (e.code === 'params_file_conflict') {
      T.conflict = { disk: e.params?.disk || null, error: e.message };
      toast(t('params.file_conflict_title'), 'warning');
    } else T.err = e.message;
    return false;
  } finally { T.busy = false; }
}

/* ---------- extra arguments vs the controls (issue #74, issue #219) ---------- */
// One flag pair naming the same option as a control is a conflict with no automatic winner: the person removes the
// raw flag, or chooses the raw one and the control is cleared. Nothing is saved while one is open. The rope flags are
// not here: an explicit extension and the person's own rope arguments have a stated order (theirs decide the scaling
// and Plinth writes none of its own, issue #279), so the two are never a conflict to resolve.
const RAW_FLAGS = {
  ctx: ['--max-context', '--max-ctx', '-c', '--ctx-size', '--context-length'],
  ngl: ['-ngl', '--n-gpu-layers', '--ngl'],
  kv: ['--cache-type-k', '--cache-type-v', '--kv'],
  fa: ['-fa', '--flash-attn'],
  batch: ['-b', '--batch-size'],
  threads: ['-t', '--threads'],
  parallel: ['-np', '--parallel'],
  devices: ['--device', '--devices'],
  drafting: ['--no-draft'],
  projector_on_cpu: ['--no-mmproj-offload'],
  alias: ['--alias'],
};
const rawConflicts = () => {
  const args = T.vals?.extra_args || [], out = [];
  for (const [k, flags] of Object.entries(RAW_FLAGS)) {
    const hit = args.findIndex((a) => flags.some((f) => a === f || String(a).startsWith(`${f}=`)));
    const owned = args.some((a) => flags.includes(String(a).split('=')[0]) && T.owned.includes(String(a).split('=')[0]));
    if (hit >= 0 && (owned || !isDefault(k))) out.push({ k, owned, flag: String(args[hit]).split('=')[0] });
  }
  return out;
};
const isDefault = (k) => k === 'ctx' ? !T.vals.ctx : k === 'ngl' ? Number(T.vals.ngl) >= 99 && !T.vals.cpu_moe : T.vals[k] === '' || T.vals[k] == null || T.vals[k] === false;
function dropRaw(k) {
  const args = [...T.vals.extra_args];
  for (let i = args.length - 1; i >= 0; i--) {
    if (RAW_FLAGS[k].some((f) => args[i] === f || String(args[i]).startsWith(`${f}=`))) {
      const takesValue = !args[i].includes('=') && !['--no-draft', '--no-mmproj-offload'].includes(args[i]);
      if (takesValue && args[i + 1] != null && !String(args[i + 1]).startsWith('-')) args.splice(i, 2);
      else args.splice(i, 1);
    }
  }
  T.vals.extra_args = args;
}
function useRaw(k) {
  if (k === 'ctx' || k === 'ngl' || k === 'alias') T.vals[k] = k === 'ngl' ? 99 : '';
  else if (k === 'devices') T.vals.devices = '';
  else if (k === 'cpu_moe') T.vals.cpu_moe = false;
  else T.vals[k] = '';
}

/* ---------- controls ---------- */
function isOn(v) { return v === true || v === 'on'; }
function param(key, label, why, control, term, forId, extra = '') {
  const p = specOf(key);
  const unsupported = !!p && !p.supported;
  // A control the engine has no option for says that and nothing else: the long description of an option that does not
  // exist is noise on a first screen full of real ones.
  const whyText = unsupported ? catWhy(key) : why || specWhy(key, '');
  const unit = unitOf(key);
  return `<div class="param" data-pkey="${esc(key)}" ${extra}><div class="lbl"><label for="${forId || `p-${key}`}">${label}${unit ? ` <span class="t-meta">${esc(unit)}</span>` : ''}</label>${term ? hint(term, t('common.what_is_this')) : ''}</div>${control}<p class="why"${unsupported ? ` id="why-${esc(key)}" role="note"` : ''}>${esc(whyText)}</p></div>`;
}
function disabledFor(key, d) {
  return catOk(key) ? d : `${d} disabled`;
}
function boolControl(key, val, d, onLabel, offLabel) {
  return `<select class="input" id="p-${key}" data-p="${key}" ${d}>
    <option value=""${val === '' ? ' selected' : ''}>${t('params.default')}</option>
    <option value="on"${val === 'on' ? ' selected' : ''}>${onLabel}</option>
    <option value="off"${val === 'off' ? ' selected' : ''}>${offLabel}</option></select>`;
}

function ctxControl(v, maxCtx, d) {
  // Where the ceiling comes from (issue #279): the length this model states, or nothing at all. An unknown length is
  // said to be unknown; it is never shown as a number that looks like the model's own.
  const f = ctxFacts(T.probe);
  const note = f.known ? t('params.ctx_declared', { tokens: f.declared, source: t(`params.ctx_source.${f.source}`) }) : t('params.ctx_unknown');
  return `<div class="ctx-set"><div class="input-row"><input class="input ctx-num" id="ctx-num" type="number" inputmode="numeric" min="${CTX_MIN}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" ${d}><span class="ctx-unit t-meta">${t('params.unit.tokens')}</span></div><input id="p-ctx" type="range" min="${CTX_MIN}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" aria-label="${ta('params.context')}" ${d}><p class="why" id="ctx-note">${esc(note)}</p></div>`;
}
function setCtx(n) {
  const field = $('#ctx-num'), range = $('#p-ctx');
  if (field) field.value = String(n);
  if (range) range.value = String(n);
}

function devicesControl(v, d) {
  const all = cardsOf(), mode = deviceMode(v), picked = chosenOf(v), llama = T.engine === 'llama_cpp';
  const label = (g) => th('tuning.device_card', { n: g.n, name: g.name, vram: raw(Number(g.vram_gb || 0).toFixed(1)) });
  const boxes = all.length
    ? `<div class="param-grid" id="p-devices-list">${all.map((g) => `<label class="switch"><input type="checkbox" data-p="devices" value="${g.n}" ${picked.includes(g.n) ? 'checked' : ''} ${mode === 'chosen' && !d ? '' : 'disabled'}><span class="track"></span><span>${label(g)}</span></label>`).join('')}</div>`
    : `<p class="t-meta">${t('tuning.no_graphics_card_found')}</p>`;
  return `<select class="input" id="p-devices-mode" ${disabledFor('tuning.devices', d)}>
    <option value=""${mode === '' ? ' selected' : ''}>${t('params.device_auto')}</option>
    ${llama ? `<option value="cpu"${mode === 'cpu' ? ' selected' : ''}>${t('params.device_cpu')}</option>` : ''}
    <option value="chosen"${mode === 'chosen' ? ' selected' : ''}>${t('params.device_chosen')}</option>
  </select>${mode === 'chosen' ? boxes : ''}`;
}

/** One catalog spec as a control. The catalog orders and scopes it; the screen only knows the value shapes. */
function controlFor(p, v, c, d) {
  const key = p.key, ui = UI_KEY[key];
  if (!ui) return '';
  const label = t(p.label);
  const why = t(p.description);
  const ok = p.supported;
  const dis = ok ? d : `${d} disabled`;
  if (key === 'context') return param(key, label, why, ctxControl(v, ctxCeiling(), dis), 'context', 'ctx-num');
  if (key === 'preset') return param(key, label, why, `<select class="input" id="p-preset" ${d}>${Object.entries(PRESET_NAME).map(([k, l]) => `<option value="${k}"${T.preset === k ? ' selected' : ''}>${l}</option>`).join('')}</select>`);
  if (key === 'gpu_layers') {
    const L = T.probe?.layers || 48;
    return param(key, th('params.layers_of', { L: raw(L) }), why, `<input id="p-ngl" type="range" min="0" max="${L}" step="1" value="${Math.min(v.ngl, L)}" data-p="ngl" ${dis}>`, 'offload');
  }
  if (key === 'n_cpu_moe') {
    if (!c?.moe) return '';
    return param(key, label, why, `<label class="switch"><input id="p-cpu_moe" type="checkbox" data-p="cpu_moe" ${v.cpu_moe ? 'checked' : ''} ${dis}><span class="track"></span><span>${v.cpu_moe ? t('tuning.on') : t('tuning.off')}</span></label>`, 'moe');
  }
  if (key === 'alias') return param(key, label, why, `<input class="input" id="p-alias" value="${esc(v.alias || '')}" maxlength="128" placeholder="${ta('params.alias_placeholder')}" data-p="alias" autocomplete="off" ${dis}>`);
  if (key === 'embedding') return param(key, label, why, `<select class="input" id="p-embedding" data-p="embedding" ${dis}><option value=""${!v.embedding ? ' selected' : ''}>${t('tuning.off')}</option><option value="on"${v.embedding ? ' selected' : ''}>${t('tuning.on')}</option></select>`);
  if (key === 'tuning.cache_type') return param(key, label, why, `<select class="input" id="p-kv" data-p="kv" ${dis}><option value=""${v.kv === '' ? ' selected' : ''}>${t('params.default')}</option>${kvOptions(T.engine).map((k) => `<option value="${k}"${v.kv === k ? ' selected' : ''}>${k}</option>`).join('')}</select>`, 'kv');
  if (key === 'tuning.flash_attn') return param(key, label, why, boolControl('fa', v.fa, dis, t('tuning.on'), t('tuning.off')));
  if (key === 'tuning.batch') return param(key, label, why, `<select class="input" id="p-batch" data-p="batch" ${dis}><option value=""${v.batch === '' ? ' selected' : ''}>${t('params.default')}</option>${['128', '256', '512', '1024', '2048'].map((n) => `<option value="${n}"${String(v.batch) === n ? ' selected' : ''}>${n}</option>`).join('')}</select>`);
  if (key === 'tuning.threads') return param(key, label, why, `<input class="input" id="p-threads" type="number" min="0" max="64" value="${esc(v.threads)}" placeholder="${ta('params.all_cores')}" data-p="threads" ${dis}>`);
  if (key === 'tuning.parallel') return param(key, label, why, `<input class="input" id="p-parallel" type="number" min="1" max="64" value="${esc(v.parallel)}" placeholder="${ta('params.default')}" data-p="parallel" ${dis}>`);
  if (key === 'tuning.drafting') {
    const llama = T.engine === 'llama_cpp';
    return param(key, label, why, `<select class="input" id="p-drafting" data-p="drafting" ${dis}><option value=""${v.drafting === '' ? ' selected' : ''}>${t('params.drafting_auto')}</option>${llama ? '' : `<option value="mtp"${v.drafting === 'mtp' ? ' selected' : ''}>${t('tuning.drafting_mtp')}</option>`}<option value="off"${v.drafting === 'off' ? ' selected' : ''}>${t('tuning.drafting_off')}</option></select>`);
  }
  if (key === 'tuning.projector_on_cpu') return param(key, label, why, boolControl('projector_on_cpu', v.projector_on_cpu, dis, t('tuning.on'), t('tuning.off')));
  if (key === 'tuning.devices') return param(key, label, why, devicesControl(v, dis), 'devices', 'p-devices-mode');
  if (key === 'tuning.conversation_cache_mib') return param(key, label, why, `<input class="input" id="p-conversation_cache_mib" type="text" inputmode="numeric" value="${esc(v.conversation_cache_mib)}" placeholder="${ta('params.auto_or_mib')}" data-p="conversation_cache_mib" ${dis}>`);
  if (key === 'tuning.yarn_target') {
    // An explicit, on-demand extension (issue #279): the person's own target, with what it would be said beside it.
    const p = yarnPreview(T.probe, v.yarn, v.extra_args);
    const note = p.state === 'ok' ? t('params.yarn_preview', { from: p.declared, target: p.target, factor: p.factor.toFixed(2) })
      : p.state === 'raw' ? t('params.yarn_raw')
      : p.state === 'refused' ? t(`params.yarn_refused.${p.reason}`)
      : t('params.yarn_off');
    return param(key, label, why, `<input class="input" id="p-yarn" type="number" min="256" max="4194304" step="1024" value="${esc(String(v.yarn ?? ''))}" placeholder="${ta('params.yarn_placeholder')}" data-p="yarn" ${dis}><p class="why" id="yarn-note">${esc(note)}</p>`);
  }
  if (key === 'tuning.vram_reserve_mib' || key === 'tuning.ram_keep_gib' || key === 'tuning.pool_workers' || key === 'tuning.prefill') {
    const ui = key.replace('tuning.', '');
    return param(key, label, why, `<input class="input" id="p-${ui}" type="number" min="0" step="1" value="${esc(String(v[ui] ?? ''))}" placeholder="${ta('params.default')}" data-p="${ui}" ${dis}>`);
  }
  if (key === 'extra_args') {
    return `<div class="param" data-pkey="extra_args"><div class="lbl"><label for="p-extra_args">${label}</label></div><input class="input" id="p-extra_args" data-p="extra_args" value="${esc(formatExtraArgs(v.extra_args))}" placeholder="${ta('tuning.extra_args_placeholder')}" autocomplete="off" spellcheck="false" ${d}><p class="why">${esc(why)}</p><p class="why" id="extra-err" role="alert" hidden></p></div>`;
  }
  return '';
}

const UI_KEY = {
  context: 'ctx', preset: 'preset', gpu_layers: 'ngl', n_cpu_moe: 'cpu_moe', alias: 'alias', embedding: 'embedding',
  'tuning.cache_type': 'kv', 'tuning.flash_attn': 'fa', 'tuning.batch': 'batch', 'tuning.threads': 'threads',
  'tuning.parallel': 'parallel', 'tuning.vram_reserve_mib': 'vram_reserve_mib', 'tuning.ram_keep_gib': 'ram_keep_gib',
  'tuning.pool_workers': 'pool_workers', 'tuning.prefill': 'prefill', 'tuning.conversation_cache_mib': 'conversation_cache_mib',
  'tuning.projector_on_cpu': 'projector_on_cpu', 'tuning.drafting': 'drafting', 'tuning.devices': 'devices', 'tuning.yarn_target': 'yarn',
  extra_args: 'extra_args',
};

const GROUP_KEY = { basics: 'params.group_basics', memory: 'params.group_memory', speed: 'params.group_speed', advanced: 'params.group_advanced' };
const ctxCeiling = () => ctxMax(T.probe, T.vals?.ctx);
/** `--rope-freq-scale` for an extension from `stated` to `target`: the raw ggml knob, 1 / factor (`llama_cpp::rope_freq_scale`). */
const ropeFreqScale = (stated, target) => (stated / target).toFixed(6).replace(/0+$/, '').replace(/\.$/, '');

/* ---------- the command preview ---------- */
// The exact argv shape a start builds from these values, for the engine being configured. Only set values add a flag
// (an empty value is Plinth's default), the person's extra arguments come last and verbatim, and a raw `--kv` is shown
// as theirs instead of a second copy of Plinth's (the backend writes no second copy either).
export function argv() {
  const v = T.vals, llama = T.engine === 'llama_cpp', f = T.entry;
  const name = f?.name || T.file || T.id.split('/').pop() || '';
  // An explicit extension (issue #279) is the length this start runs at, and the rope flags are the ones the engine
  // writes for it (`llama_cpp::build_args`): `--rope-scaling yarn --yarn-orig-ctx <stated> --rope-freq-scale <stated /
  // target>`. The person's own rope arguments decide the scaling instead and Plinth writes none of its own, so the
  // preview shows theirs (they are in the extra arguments below) and no second copy. A target that cannot be written
  // is refused by the plan, so no extension is shown for it. No other engine takes these flags.
  const y = llama ? yarnPreview(T.probe, v.yarn, v.extra_args) : { state: 'off' };
  const ctx = y.state === 'ok' || y.state === 'raw' ? y.target : v.ctx;
  const a = llama ? ['llama-server.exe', '-m', `"${name}"`, '-c', ctx] : [`${T.engine}.exe`, '--model', `"${name}"`, '--max-context', ctx];
  if (llama) {
    if (v.devices === 'cpu') a.push('-ngl', '0');
    else if (cardOf(T.repo)?.moe && v.cpu_moe) a.push('--cpu-moe');
    else a.push('-ngl', v.ngl);
  }
  if (Array.isArray(v.devices) && v.devices.length) a.push('--device', v.devices.join(','));
  const ownKv = (v.extra_args || []).some((x) => x === '--kv' || String(x).startsWith('--kv=') || x === '--cache-type-k' || String(x).startsWith('--cache-type-k='));
  if (catOk('tuning.cache_type') && v.kv && !ownKv) a.push(...(llama ? ['--cache-type-k', v.kv, '--cache-type-v', v.kv] : ['--kv', v.kv]));
  if (llama && catOk('tuning.flash_attn') && v.fa) a.push('-fa', v.fa);
  if (llama && catOk('tuning.batch') && v.batch) a.push('-b', v.batch, '-ub', Math.min(256, Number(v.batch)));
  if (llama && catOk('tuning.projector_on_cpu') && v.projector_on_cpu === 'on') a.push('--no-mmproj-offload');
  if (catOk('tuning.threads') && v.threads) a.push(llama ? '-t' : '--threads', v.threads);
  a.push('--host', '127.0.0.1', '--port', llama ? 18081 : 18082);
  if (y.state === 'ok') a.push('--rope-scaling', 'yarn', '--yarn-orig-ctx', String(y.declared), '--rope-freq-scale', ropeFreqScale(y.declared, y.target));
  if (T.engine === 'polystrata' && v.drafting === 'off') a.push('--no-draft');
  for (const x of v.extra_args || []) a.push(/^[^\s"]+$/.test(String(x)) ? String(x) : `"${String(x).replace(/"/g, '\\"')}"`);
  return a.join(' ');
}

/* ---------- rendering ---------- */

function recoveryHtml() {
  const p = T.problem;
  if (!p) return T.backup ? `<div class="notice" role="status" tabindex="-1" id="params-backup"><p class="grow">${t('params.backup_saved')} <span class="mono">${esc(T.backup)}</span></p></div>` : '';
  return `<div class="notice caution" id="params-problem" role="alert" tabindex="-1">${ico('warning')}<div class="grow">
    <p class="t-item">${t('params.unreadable')}</p><p class="t-meta">${esc(p.reason)}</p>
    <p class="t-meta mono">${esc(p.path || '')}</p>
    ${p.fingerprint ? `<p class="t-meta mono">SHA-256 · ${esc(p.fingerprint.sha256)}</p>` : ''}
    <div class="chips">
      ${p.path ? `<button class="btn btn-outline sm" data-action="params-reveal">${t('params.show_in_folder')}</button>` : ''}
      <button class="btn btn-outline sm" data-action="params-reload">${t('params.reload')}</button>
      ${p.recoverable ? `<button class="btn btn-outline sm" data-action="params-backup-reset">${t('params.backup_reset')}</button>
        ${(dirty() || T.file_) && !rawConflicts().length ? `<button class="btn btn-outline sm" data-action="params-backup-replace">${t('params.backup_replace')}</button>` : ''}` : ''}
    </div></div></div>`;
}

function conflictHtml() {
  const c = T.conflict;
  if (!c) return '';
  return `<div class="notice caution" id="params-conflict" role="alert" tabindex="-1">${ico('warning')}<div class="grow">
    <p class="t-item">${t('params.file_conflict_title')}</p>
    <p class="t-meta">${t('params.file_conflict_body')}</p>
    ${c.disk?.file ? `<p class="t-meta mono">${esc(c.disk.path || T.path)}</p>` : `<p class="t-meta">${t('params.file_conflict_gone')}</p>`}
    <div class="chips"><button class="btn btn-outline sm" data-action="params-use-disk">${ico('reset', true)}${t('params.use_disk_version')}</button>
    <button class="btn btn-primary sm" data-action="params-force-save">${ico('save', true)}${t('params.keep_mine')}</button>
    <button class="btn btn-ghost sm" data-action="params-conflict-cancel">${t('common.cancel')}</button></div>
  </div></div>`;
}

function rawConflictHtml() {
  const list = rawConflicts();
  if (!list.length) return '';
  return `<div class="notice caution" id="params-raw-conflict" role="alert" tabindex="-1">${ico('warning')}<div class="grow">
    <p class="t-item">${t('params.raw_conflict_title')}</p>
    <p class="t-meta">${t('params.raw_conflict_body')}</p>
    <ul class="items">${list.map((r) => `<li><span class="grow"><span class="t-item mono">${esc(r.flag)}</span><span class="t-meta">${esc(t(`params.field.${r.k}`))}</span></span><span class="chips"><button class="btn btn-ghost sm" data-action="params-raw-drop" data-k="${r.k}">${t('params.remove_raw')}</button>${r.owned ? '' : `<button class="btn btn-ghost sm" data-action="params-raw-use" data-k="${r.k}">${t('params.use_raw')}</button>`}</span></li>`).join('')}</ul>
  </div></div>`;
}

function controlsHtml() {
  const c = cardOf(T.repo), d = T.busy ? 'disabled' : '';
  const specs = T.catalog.filter((p) => UI_KEY[p.key]);
  // The catalog is the order and the groups; an old build's API without a catalog falls back to the same fields.
  const byGroup = (g) => specs.filter((p) => p.group === g);
  const basic = byGroup('basics').map((p) => controlFor(p, T.vals, c, d)).join('') || `<div data-pkey="context">${param('context', t('params.context'), t('params.context_why'), ctxControl(T.vals, ctxCeiling(), d), 'context', 'ctx-num')}</div>`;
  const memory = byGroup('memory').map((p) => controlFor(p, T.vals, c, d)).join('');
  const speed = byGroup('speed').map((p) => controlFor(p, T.vals, c, d)).join('');
  const advanced = byGroup('advanced').map((p) => controlFor(p, T.vals, c, d)).join('');
  const extra = specs.some((p) => p.key === 'extra_args') ? '' : controlFor({ key: 'extra_args', label: 'tuning.extra_args', description: 'params.extra_args_why' }, T.vals, c, d);
  const maybe = (html, k) => (html ? `<section class="param-group" data-group="${k}"><h3 class="t-item">${t(GROUP_KEY[k])}</h3><div class="param-grid">${html}</div></section>` : '');
  return maybe(basic, 'basics') + maybe(memory, 'memory') + maybe(speed, 'speed')
    + `<details class="more" id="params-advanced"><summary class="t-meta">${t('params.group_advanced')}</summary><div class="param-grid">${advanced}${extra}</div></details>`;
}

// The library is read once, in the background (issue #137): a read from inside `render` answers with a `refresh`
// notification, which draws this page again — an endless loop while the library is empty (issue #219).
let libAsked = 0;

export async function render() {
  ensureModels();
  if (!libAsked && !(S.library || []).length && !S.libraryIndexing) { libAsked = 1; loadLibrary().catch(() => { /* the page words the failure */ }); }
  const link = deepId();
  // Opening a model's parameters is a *read*: the page is scoped to the id in its own address, so it never changes the
  // app's current model. A change here would abandon a download run and rewrite `current_model` behind the running
  // instance's back (issue #219 review): the model that runs must not be disturbed by looking at another one.
  const linkRow = link ? rowFor(link) : null;
  if (linkRow) card(linkRow.repo).catch(() => { /* the engine name falls back to the file's own */ });
  const id = link || currentId();
  if (!id) {
    const indexing = S.libraryIndexing && !(S.library || []).length;
    el().innerHTML = `<div class="page-head"><div><p class="t-eyebrow">${t('params.eyebrow')}</p><h1 class="t-display" id="h-params" tabindex="-1">${t('params.title')}</h1></div><div class="chips">${link ? '' : `<button class="btn btn-ghost sm" data-action="goto" data-to="prepare">${t('prepare.back_to_confirmation')}</button>`}</div></div><section class="card">${indexing ? `<div class="loading-row" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('assets.indexing_the_library')}</span></div>` : `<p class="t-item">${t('tuning.parameters_follow_the_model_pick')}</p>`}<div class="chips"><button class="btn btn-primary" data-action="goto" data-to="models/downloaded">${ico('discover', true)}${t('common.choose_a_model')}</button>${link ? `<button class="btn btn-ghost" data-action="goto" data-to="models/downloaded">${t('params.back_models')}</button>` : ''}</div></section>`;
    return;
  }
  if (T.id !== id || T.loadedFor !== id) { T.id = id; await load(); }
  if (T.reading || T.id !== id) return;
  const c = cardOf(T.repo), v = T.vals;
  // The context the file stated is drawn as it is: the slider cannot show a length that is not one of its steps, and
  // snapping it here would rewrite a number nobody touched on the next save (issue #279 review).
  const maxCtx = ctxCeiling();
  const inst = instOf();
  const live = !!inst && ['running', 'starting', 'stopping'].includes(inst.state);
  const running = !!inst && inst.state === 'running';
  const busy = otherLive();
  const port = Number(inst?.port) || 0;
  const busyPort = Number(busy?.port) || 0;
  const rep = fitNow(T.id, { engine: T.engine, context: v.ctx, tuning: tuningOf(v) });
  const fv = fitText(rep), exr = extraRows(rep);
  const rc = rawConflicts(), conflicted = !!(T.problem || T.conflict), blocked = conflicted || rc.length > 0;
  const exists = !!T.file_ && !T.problem;
  // The library has no row for this id: the page says so rather than showing another model's details as this model's.
  const noMeta = !T.entry;
  // A conflict outranks every other state: no green badge and no word that reads as usable while a save is refused.
  const stateBadge = conflicted
    ? `<span class="badge rose" id="params-dirty">${t('params.badge_conflict')}</span>`
    : rc.length
      ? `<span class="badge sand" id="params-dirty">${t('params.badge_raw_conflict')}</span>`
      : `<span class="badge ${dirty() ? 'sand' : 'sage'}" id="params-dirty">${dirty() ? t('tuning.unsaved_changes') : t('common.saved')}</span>`;
  const fileBadge = conflicted
    ? `<span class="badge rose">${t('params.badge_conflict')}</span>`
    : exists ? `<span class="badge sage">${t('params.file_exists')}</span>` : `<span class="badge mist">${t('params.no_file_yet')}</span>`;
  // The fold's own state is kept in the page state: a control change re-renders this panel, and closing the file the
  // person was reading on every keystroke would be a new bug. The old element is still in the DOM while it is built.
  const domFold = $('#params-file-fold');
  T.fileOpen = domFold ? !!domFold.open : !!T.fileOpen;
  const fileOpen = T.fileOpen;
  // The way out of a blocked save stays one click away at the top and in the bar, wherever the page was left.
  const resolveBtn = blocked ? `<button class="btn btn-outline sm" id="params-resolve" data-action="params-jump-conflict">${ico('warning', true)}${t('params.jump_to_conflict')}</button>` : '';
  const barText = T.problem ? t('params.unreadable') : conflicted
    ? t('params.conflict_bar')
    : rc.length
      ? t('params.raw_bar')
      : live
        ? (dirty() ? t('params.running_bar_dirty') : port ? t('params.running_bar_clean', { port }) : t('params.running_note'))
        : busy
          ? t('params.other_running_bar', { model: otherName(busy), port: busyPort })
          : dirty() ? t('params.changes_not_saved') : t('params.file_current');
  const revertBtn = `<button class="btn btn-ghost" data-action="params-revert" ${dirty() && !T.busy ? '' : 'aria-disabled="true"'}>${ico('reset', true)}${t('params.revert')}</button>`;
  // A running model is never started again from this page: the file can be saved for the next start, and the restart is
  // the person's own move on 运行管理, named there. Only a model that is not running gets the black "Save and start".
  const saveBtn = `<button class="btn btn-outline" id="params-save" data-action="params-save" ${blocked || !dirty() || T.busy ? 'aria-disabled="true"' : ''}>${ico('save', true)}${live ? t('params.save_for_next_start') : t('params.save')}</button>`;
  // No start on this page while the engine holds a model at all: this one's own start would be a second start, another
  // model's would stop it first. `Save and start` is only for an engine that is not holding anything.
  const startBtn = live || busy ? '' : `<button class="btn btn-primary" id="params-save-start" data-action="params-save-start" ${blocked || T.busy ? 'aria-disabled="true"' : ''}>${ico('start', true)}${t('params.save_and_start')}</button>`;
  const instBtn = live || busy ? `<button class="btn btn-ghost" data-action="goto" data-to="instances">${ico('terminal', true)}${t('params.restart_on_instances')}</button>` : '';
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${esc(elName())} · ${esc(T.entry?.quant || '')} · ${esc(ENGINE_NAME[T.engine] || T.engine)}</p>
      <h1 class="t-display" id="h-params" tabindex="-1">${t('params.title')}</h1></div>
    <div class="chips">${link ? `<button class="btn btn-ghost sm" data-action="goto" data-to="models/downloaded">${t('params.back_models')}</button>` : `<button class="btn btn-ghost sm" data-action="goto" data-to="prepare">${t('prepare.back_to_confirmation')}</button>`}${fileOpen ? '' : `<button class="btn btn-ghost sm" id="params-advanced-jump" data-action="params-open-file">${ico('folder', true)}${t('params.advanced_file_short')}</button>`}${resolveBtn}${stateBadge}</div>
  </div>
  <p class="t-meta">${t('params.intro')}</p>
  ${running ? `<div class="notice" id="params-running">${ico('refresh')}<span class="grow">${port ? t('params.running_note_port', { port }) : t('params.running_note')}</span></div>` : ''}
  ${busy ? `<div class="notice" id="params-other-running">${ico('info')}<span class="grow">${t('params.other_running_note', { model: otherName(busy), port: busyPort })}</span></div>` : ''}
  ${recoveryHtml()}
  ${conflictHtml()}
  ${rawConflictHtml()}
  ${noMeta ? `<div class="notice" id="params-nometa">${ico('info')}<div class="grow">
    <p class="t-item">${t('params.metadata_missing')}</p>
    <p class="t-meta mono">${esc(T.id)}</p>
    <p class="t-meta">${t('params.metadata_missing_note')}</p>
    <div class="chips"><button class="btn btn-outline sm" data-action="params-reload-library">${ico('refresh', true)}${t('params.reload_library')}</button></div>
  </div></div>` : ''}
  ${T.err ? errorBlock({ what: t('params.problem'), why: T.err, next: [{ label: t('params.reload'), action: 'params-reload' }] }) : ''}
  <div class="grid g-7-5">
    <div class="stack">
      <section class="card" aria-labelledby="h-par" id="params-controls-card">
        <header><h2 class="t-card" id="h-par">${t('params.controls')}</h2><span class="badge mist">${esc(t(`params.catalog.${T.catalog.length ? 'real' : 'fallback'}`, { engine: ENGINE_NAME[T.engine] || T.engine }))}</span></header>
        <div class="input-row grow-row" id="params-search-row"><span class="si">${ico('search')}</span><label class="sr" for="params-q">${t('params.search')}</label><input class="input" id="params-q" type="search" value="${esc(T.q)}" placeholder="${ta('params.search_placeholder')}" autocomplete="off"></div>
        ${controlsHtml()}
      </section>
    </div>
    <div class="stack">
      <section class="card" aria-labelledby="h-restart" id="params-apply-card">
        <header><h2 class="t-card" id="h-restart">${t('params.apply')}</h2><span class="badge ${live || busy ? 'sand' : 'mist'}">${live ? t('params.restart_needed') : busy ? t('params.engine_busy') : t('params.next_start')}</span></header>
        <p class="t-meta" id="params-apply-note">${live ? (port ? t('params.running_apply', { port }) : t('params.running_note')) : busy ? t('params.other_running_apply', { model: otherName(busy), port: busyPort }) : t('params.restart_note')}</p>
      </section>
      <section class="card" aria-labelledby="h-prof">
        <header><h2 class="t-card" id="h-prof">${t('params.save_profile')}</h2></header>
        <p class="t-meta">${t('params.save_profile_note')}</p>
        <div class="field"><label for="params-prof-name">${t('tuning.name_of_the_new_profile')}</label><input class="input" id="params-prof-name" maxlength="96" placeholder="${ta('tuning.for_example_long_chats')}" autocomplete="off"></div>
        <button class="btn btn-outline" data-action="params-save-profile" ${blocked ? 'aria-disabled="true"' : ''}>${ico('save', true)}${t('params.save_as_profile')}</button>
      </section>
      <div class="params-fill" aria-hidden="true"></div>
    </div>
  </div>
  <details class="params-file" id="params-file-fold"${fileOpen ? ' open' : ''}>
    <summary id="params-file-summary">
      <span class="sum-row"><span class="grow">${ico('folder', true)}${t('params.advanced_file')}</span>${fileBadge}</span>
      <span class="t-meta sum-note">${t('params.advanced_file_note')}</span>
    </summary>
    <div class="grid g-7-5">
      <section class="card" aria-labelledby="h-file">
        <header><h2 class="t-card" id="h-file">${t('params.file_card')}</h2>${fileBadge}</header>
        <p class="t-meta mono" id="params-path">${esc(T.path || '')}</p>
        <div class="chips"><button class="btn btn-pebble sm" data-action="params-reveal">${ico('folder', true)}${t('params.show_in_folder')}</button>
        <button class="btn btn-outline sm" data-action="params-reload">${ico('refresh', true)}${t('params.reload')}</button>
        <button class="btn btn-ghost sm" data-action="params-reset" ${exists ? '' : 'aria-disabled="true"'}>${ico('reset', true)}${t('params.reset')}</button></div>
        <p class="t-meta">${t('params.file_note')}</p>
      </section>
      <section class="card" aria-labelledby="h-cmd">
        <header><h2 class="t-card" id="h-cmd">${t('tuning.launch_command')}</h2><button class="btn btn-pebble sm" data-action="params-copy">${ico('copy', true)}<span>${t('common.copy')}</span></button></header>
        <pre class="code" tabindex="0" aria-label="${ta('tuning.launch_command')}">${esc(argv())}</pre>
        <p class="t-meta pin-end">${t('params.command_note')}</p>
        ${fv ? `<p class="t-meta" id="est-engine">${ico(fv.fits ? 'success' : 'warning', true)}${th('tuning.engines_own_verdict', { text: fv.text })}${fv.estimated ? t('common.estimate') : ''}</p>${rawDetails('est-raw', fv.raw)}` : ''}
        ${exr.length ? `<ul class="legend">${exr.map((r) => `<li><i class="c4"></i>${esc(r[1])}<b>${gb(Number(r[2]), 2)} GB</b></li>`).join('')}</ul>` : ''}
      </section>
    </div>
  </details>
  <div class="save-bar" id="params-save-bar"><span class="t-meta" id="params-bar-state">${barText}</span><span class="chips">
    ${revertBtn}${resolveBtn}${saveBtn}${startBtn}${instBtn}</span></div>`;
  applyVars(el());
  applyFilter();
}

/* ---------- partial refresh ---------- */
function refresh() {
  clearTimeout(refresh.t);
  refresh.t = setTimeout(() => {
    const y = $('#main').scrollTop, id = document.activeElement?.id;
    const q = $('#params-q')?.value ?? T.q;
    T.q = q;
    render().then(() => {
      const search = $('#params-q');
      if (search && document.activeElement?.id !== 'params-q') search.value = q;
      $('#main').scrollTop = y;
      if (id && id !== 'params-q') $('#' + id)?.focus();
    });
  }, 120);
}

function applyFilter() {
  const q = (T.q || '').trim().toLowerCase();
  if (!q) return;
  for (const node of el().querySelectorAll('.param[data-pkey]')) {
    const p = specOf(node.dataset.pkey);
    const text = `${node.dataset.pkey} ${p ? t(p.label) : ''} ${node.innerText}`.toLowerCase();
    node.hidden = !text.includes(q);
  }
  for (const g of el().querySelectorAll('.param-group')) {
    g.hidden = ![...g.querySelectorAll('.param')].some((n) => !n.hidden);
  }
  const adv = el().querySelector('#params-advanced');
  if (adv) adv.open = true;
}

/* ---------- extra args and numbers ---------- */
function extraMsg(r) { return t(r.error, { n: r.n, arg: r.arg, ch: r.ch }); }
function showExtraErr(msg) {
  const e = $('#extra-err');
  if (!e) return;
  e.hidden = !msg;
  if (msg) e.textContent = msg;
}
function onExtra(box, commit = false) {
  const r = parseExtraArgs(box.value);
  if (r.error) {
    showExtraErr(extraMsg(r));
    if (commit) box.value = formatExtraArgs(T.vals.extra_args);
    return;
  }
  showExtraErr('');
  T.vals.extra_args = r.args;
  if (commit) box.value = box.value.trim() ? box.value : formatExtraArgs(r.args);
  refresh();
}
function extraOk(btn) {
  const box = $('#p-extra_args');
  if (!box) return true;
  const r = parseExtraArgs(box.value);
  if (!r.error) { showExtraErr(''); T.vals.extra_args = r.args; return true; }
  showExtraErr(extraMsg(r));
  box.value = formatExtraArgs(T.vals.extra_args);
  if (btn) bad(btn);
  box.focus();
  return false;
}

/* ---------- actions ---------- */
export const actions = {
  async 'params-save'(b) {
    if (!extraOk(b) || rawConflicts().length || T.conflict || T.problem) return;
    const ok = await save();
    if (ok) { T.err = ''; render(); } else if (T.conflict) render(); else { bad(b); render(); }
  },
  async 'params-save-start'(b) {
    if (!extraOk(b) || rawConflicts().length || T.conflict || T.problem) return;
    // Never a start while the engine holds a model: this one's own would be a second start, another model's would stop
    // it first (there is no silent switch from a parameter page).
    if (liveState()) { const i = instOf(); T.err = t('params.start_over_running', { port: Number(i?.port) || 0 }); bad(b); return render(); }
    const busy = otherLive();
    if (busy) { T.err = t('params.start_over_other', { model: otherName(busy), port: Number(busy.port) || 0 }); bad(b); return render(); }
    if (!(await save())) { bad(b); return render(); }
    try { await api.start(T.repo, T.file, T.engine, null, null, rowFor(T.id)?.revision); go('workspace'); } catch (e) { T.err = e.message; bad(b, e.message); render(); }
  },
  async 'params-save-profile'(b) {
    if (rawConflicts().length || T.conflict || T.problem) return;
    const name = ($('#params-prof-name')?.value || '').trim();
    // The name is checked against the profiles the model has *on disk*, read fresh: a cached (or never read) list let a
    // new profile take an existing one's name and overwrite it. A list that cannot be read is not an empty list — then
    // nothing is saved, and the sentence says why.
    let existing;
    try {
      existing = ((await settingsOf(T.id))?.profiles || []).map((p) => p.name);
      ensureMeta(T.id);
    } catch (e) {
      T.err = t('params.profile_list_unreadable', { detail: e.message });
      bad(b);
      return render();
    }
    const why = profileNameProblem(name, existing);
    if (why) { T.err = why; bad(b); return render(); }
    try {
      const f = toFile();
      await saveProfile(T.id, { name, engine: f.engine, preset: f.preset, context: f.context, gpu_layers: f.gpu_layers, n_cpu_moe: f.n_cpu_moe, alias: f.alias, embedding: f.embedding, draft_model: f.draft_model, ple_gguf: f.ple_gguf, mtp: f.mtp, tuning: f.tuning || {}, extra_args: f.extra_args || [] });
      toast(t('params.profile_saved', { name }), 'success');
      T.err = '';
    } catch (e) { T.err = e.message; bad(b, e.message); }
    render();
  },
  async 'params-revert'() {
    const ok = await confirmDialog({ title: t('params.revert_title'), body: `<p>${t('params.revert_body')}</p>`, ok: t('params.revert') });
    if (!ok) return;
    T.vals = fromFile(T.file_);
    T.preset = T.file_?.preset || 'balanced';
    T.vals.alias = T.file_?.alias || '';
    T.vals.embedding = !!T.file_?.embedding;
    T.err = ''; T.conflict = null;
    render();
  },
  async 'params-reload'() {
    if (dirty() && !(await confirmDialog({ title: t('params.reload_title'), body: `<p>${t('params.reload_body')}</p>`, ok: t('params.reload') }))) return;
    await load();
    render();
  },
  async 'params-reveal'() {
    if (!T.path) return;
    try { await api.reveal(T.path); } catch (e) { T.err = e.message; render(); }
  },
  'params-backup-reset'(b) { return recover(false, b); },
  'params-backup-replace'(b) { return recover(true, b); },
  async 'params-reset'() {
    if (T.problem || T.reading || T.busy) return;
    const model = T.id, expected = T.fingerprint;
    const ok = await confirmDialog({ title: t('params.reset_title'), body: `<p>${t('params.reset_body')}</p>`, ok: t('params.reset'), danger: true });
    if (!ok || model !== T.id || T.reading || T.busy) return;
    try {
      await ask('POST', '/models/params/reset', { model, expected });
      if (model !== T.id) return;
      T.file_ = null; T.fingerprint = null; T.conflict = null;
      T.vals = fromFile(null); T.saved = snapshot();
      toast(t('params.reset_done'), 'reset');
    } catch (e) {
      if (model !== T.id) return;
      if (e.params?.fingerprint) fileProblem(e);
      else if (e.code === 'params_file_conflict') T.conflict = { disk: e.params?.disk || null, error: e.message };
      else T.err = e.message;
    }
    render();
  },
  async 'params-use-disk'() {
    await load();
    render();
    toast(t('params.disk_version'), 'reset');
  },
  async 'params-force-save'(b) {
    if (!extraOk(b) || rawConflicts().length) return;
    if (!T.conflict) return;
    const expected = T.conflict.disk?.fingerprint || null;
    T.conflict = null;
    const ok = await save(expected);
    render();
    if (!ok) bad(b);
  },
  'params-conflict-cancel'() { T.conflict = null; render(); },
  // The head's shortcut to the file and the command: open the fold, then put it on screen (never a hidden toggle).
  // The library has no row for this model: read it again and redraw (the row may have arrived since the page opened).
  'params-reload-library'() { loadLibrary().then(() => render()).catch(() => render()); },
  'params-open-file'() {
    // Open the element *before* re-rendering: `render` reads the fold's own state from the DOM, so a closed element
    // there would win over the one this action asks for.
    const f = $('#params-file-fold');
    if (f) f.open = true;
    T.fileOpen = true;
    render().then(() => { $('#params-file-summary')?.scrollIntoView({ block: 'start' }); });
  },
  // The way back to a blocked save, from wherever the page was left: the notice is focused as well as scrolled to.
  'params-jump-conflict'() {
    const n = $('#params-problem') || $('#params-conflict') || $('#params-raw-conflict');
    if (!n) return;
    n.scrollIntoView({ block: 'center' });
    if (typeof n.focus === 'function') n.focus();
  },
  'params-raw-drop'(b) { dropRaw(b.dataset.k); T.err = ''; render(); },
  'params-raw-use'(b) { useRaw(b.dataset.k); T.err = ''; render(); },
  'params-copy'(b) { copyButton(b, argv()); },
};

/* ---------- input and change ---------- */
export function onInput(e) {
  const box = e.target;
  if (box.id === 'params-q') { T.q = box.value; applyFilter(); return; }
  if (!T.vals || !el().contains(box)) return;
  if (box.dataset?.p) T.touched.add(box.dataset.p);
  if (box.id === 'p-preset') { T.preset = box.value; return render(); }
  if (box.id === 'p-devices-mode') {
    const all = cardsOf();
    T.vals.devices = box.value === 'cpu' ? 'cpu' : box.value === 'chosen' ? (chosenOf(T.vals.devices).length ? chosenOf(T.vals.devices) : all.slice(0, 1).map((g) => g.n)) : '';
    return render();
  }
  if (box.dataset?.p === 'devices' && box.type === 'checkbox') {
    const n = Number(box.value), have = chosenOf(T.vals.devices).filter((x) => x !== n);
    if (box.checked) have.push(n);
    have.sort((a, b) => a - b);
    T.vals.devices = have.length ? have : '';
    return render();
  }
  const k = box.dataset?.p;
  if (!k) return;
  if (box.id === 'p-extra_args') { onExtra(box); return; }
  if (box.id === 'ctx-num') {
    // The field takes the exact number that is typed; the slider's steps are the slider's own. While the number is
    // being typed, only a value the field can hold as it stands is applied (a rebuild would clamp "2" on the way to
    // "262144"), and the commit on change settles the rest.
    const n = ctxExact(box.value, ctxCeiling());
    if (n == null || String(n) !== box.value.trim()) return;
    T.vals.ctx = n; setCtx(n);
    return;
  }
  if (k === 'ctx') {
    const n = ctxClamp(box.value, ctxCeiling());
    if (n == null) return;
    T.vals.ctx = n; setCtx(n);
  } else if (k === 'cpu_moe' || k === 'embedding') T.vals[k] = box.type === 'checkbox' ? box.checked : box.value === 'on';
  else if (box.value === '') T.vals[k] = '';
  else if (box.type === 'range' || box.type === 'number' || k === 'batch') T.vals[k] = +box.value;
  else T.vals[k] = box.value;
  if (box.type === 'checkbox') box.parentElement.lastElementChild.textContent = box.checked ? t('tuning.on') : t('tuning.off');
  refresh();
}

export function onChange(e) {
  const box = e.target;
  if (!box || !T.vals || !el().contains(box)) return;
  if (box.id === 'p-extra_args') { onExtra(box, true); return; }
  if (box.id !== 'ctx-num') return;
  const next = ctxCommitExact(box.value, ctxCeiling(), T.vals.ctx);
  T.vals.ctx = next;
  setCtx(next);
  refresh();
}

export function update(what) {
  if (what === 'hub') {
    const a = document.activeElement;
    if (a && /^p-|^ctx-num$|^params-/.test(a.id) && el().contains(a)) return;
    render();
  } else if (what === 'instance' || what === 'current' || what === 'refresh' || what === 'library') render();
}
