// Launch parameters (issue #219): one editor for one model's launch file, reachable from the model card, the
// running instance, Studio and Prepare. The catalog says which controls the engine really has (GET
// /params/catalog); the file says what this model starts with (GET/POST /models/params); the command preview is
// built from the same values, so what is shown is what the start uses.
import { $, esc, ico, toast, bad, go, gb, hint, applyVars, copyButton, errorBlock, confirmDialog, ENGINE_NAME } from '../util.js';
import { CTX_MIN, CTX_STEP, ctxMax, ctxClamp, ctxExact, ctxCommitExact, ctxFacts } from '../ctxlen.js';
import { yarnPreview } from '../yarn.js';
import { parseExtraArgs, formatExtraArgs } from '../extraargs.js';
import { isTypedNumber, parseDraft, sameValue, markDraft, isDraft, clearDraft, hasDraft, watchPointer, watchFocusOut, afterPress } from '../numinput.js';
import { imeKeystroke } from '../compose.js';
import { S, cardOf, card, loadLibrary } from '../store.js';
import { H, ask, exactIdOf, fitNow, fitText, rawDetails, extraRows, ensureModels, ensureMeta, settingsOf, saveProfile, profileNameProblem, PRESET_NAME } from '../hub.js';
import { kvOptions as kvOptionsOf, basaltPreview, engineKvWord, notesHtml, kvAccepted, kvAcceptedOptions } from '../kv.js';
import { api } from '../api.js';
import { t, th, ta, raw } from '../i18n.js';
import { buildQueryValue, ninferDeviceBinding, ninferRingEnv, shellEnvPrefix } from '../ninfercmd.js';

const el = () => $('[data-view=params]');
const ID_RE = /^#\/models\/params\/(.+)$/;
/** A store update that arrived while the extra-arguments box had focus; replayed when the box is left. */
let pendingUpdate = false;

// Every value the person did not choose is '' : an empty value is Plinth's default. The launch file leaves such a
// field out, so a file that sets nothing starts exactly what Plinth would choose for this PC and engine.
const T = {
  id: '', repo: '', file: '', entry: null, engine: 'llama_cpp', preset: 'balanced', alias: '', embedding: false,
  vals: null, saved: '', probe: null, catalog: [], ninferCaps: null, selectedBuild: '', selectedBuildEngine: '', loadedFor: '', file_: null, fingerprint: null, conflict: null, revision: null,
  keep: {}, touched: new Set(), busy: false, err: '', extraErr: '', q: '', path: '', fileOpen: false, advOpen: false,
};

// A `.strata` pack is the Strata *native* route, which reads fewer options than the GGUF route: its catalog and its
// accepted tuning fields are the native ones (`GET /params/catalog?native=true`).
const nativeStrata = () => T.engine === 'strata' && /\.strata$/i.test(T.file || '');
// The copied NInfer command is disabled on Windows (where copies use PowerShell), while the preview stays readable.
const copyCommandDisabled = () => T.engine === 'ninfer' && onWindows();
const PACK_ENGINE = { strata: 'strata', basalt: 'basalt', ninfer: 'ninfer' };
const packEngineOf = (file) => PACK_ENGINE[/\.(strata|basalt|ninfer)$/i.exec(String(file || ''))?.[1]?.toLowerCase()] || '';
const onWindows = () => /windows/i.test(String(S.hw?.os || (typeof navigator !== 'undefined' ? navigator.platform : '') || ''));
const tuningSupport = () => TUNING_OF[!nativeStrata() || T.engine !== 'strata' ? T.engine : 'strata_native'] || {};

// The saved launch file and the engine chosen for this exact model row can disagree (the selection moved on while the
// file stayed). The page asks which one the person wants instead of silently drawing the old engine's parameters.
let engineConflict = null;
// The selection cache identity this page last loaded from S.current (currentId's exact-row rule), so a changed
// selection reloads once. It is `<actual engine>|<build tokens>`, never itself an engine ID.
let loadedSelection = '';
// Values deliberately not copied into a new engine's draft after the person chose to switch; shown, never dropped silently.
let engineSwitchNote = null;
// Bumped when a model load or save applies a file, so an awaited engine-switch continuation can tell the page moved on.
let stateGeneration = 0;
// A switch awaiting the selected engine's catalog: keep the conflict prompt up and refuse every write until the draft exists.
let engineSwitchPending = null;

const NINFER_INT = ['ninfer_kv_capacity', 'ninfer_host_kv_mib', 'ninfer_host_cache_mib', 'ninfer_kv_headroom_mib', 'ninfer_cuda_graph_allowance_mib', 'ninfer_disk_kv_gib', 'ninfer_kv_ring_window', 'ninfer_kv_ring_retrieve', 'ninfer_default_max_tokens', 'ninfer_thinking_budget', 'ninfer_top_k', 'ninfer_vision_max_merged', 'ninfer_media_cache_mib', 'ninfer_max_shared_prefixes', 'ninfer_long_anchor_spacing', 'ninfer_draft_tokens', 'ninfer_mtp_attention_window'];
const NINFER_FLOAT = ['ninfer_temperature', 'ninfer_top_p', 'ninfer_presence_penalty', 'ninfer_min_p'];
const NINFER_BOOL = ['ninfer_cuda_graphs', 'ninfer_disk_kv_restore', 'ninfer_kv_ring', 'ninfer_greedy', 'ninfer_structured_output', 'ninfer_vision', 'ninfer_derive_session_keys', 'ninfer_auto_long_anchors'];
const NINFER_TEXT = ['ninfer_kv_dtype', 'ninfer_disk_kv_path', 'ninfer_reasoning_effort', 'ninfer_vision_residency', 'ninfer_context_cache_policy'];
const NINFER_FIELDS = [...NINFER_INT, ...NINFER_FLOAT, ...NINFER_BOOL, ...NINFER_TEXT];
const NINFER_DEFAULTS = Object.fromEntries(NINFER_FIELDS.map((k) => [k, '']));
const NUM_DEFAULTS = { ctx: null, ngl: 99, cpu_moe: false, kv: '', fa: '', batch: '', threads: '', parallel: '', vram_reserve_mib: '', ram_keep_gib: '', pool_workers: '', prefill: '', conversation_cache_mib: '', mmap_experts: '', vision_gpu: '', vision_max_tokens: '', resident_experts: '', resident_budget_gib: '', checkpoint_pool_mib: '', fit_max_tokens: '', spec: '', projector_on_cpu: '', drafting: '', devices: '', alias: '', embedding: false, yarn: '', extra_args: [], ...NINFER_DEFAULTS };

// Which engines the catalog was made for, when the endpoint is not there (a management API of another build): the
// adapter list of 0.1.9, so a screen never offers a control the engine does not have.
const TUNING_OF = {
  llama_cpp: { kv: true, fa: true, batch: true, threads: true, parallel: true, projector_on_cpu: true, drafting: true, devices: true, yarn: true },
  strata: { kv: true, vram_reserve_mib: true, ram_keep_gib: true, pool_workers: true, prefill: true, conversation_cache_mib: true, devices: true, mmap_experts: true, vision_gpu: true, vision_max_tokens: true },
  polystrata: { kv: true, threads: true, vram_reserve_mib: true, conversation_cache_mib: true, drafting: true, devices: true },
  // Basalt reads the conversation cache precision from the model entry's `kv` key of the config Plinth generates (issue #279),
  // and its request-slot count from `max-running` in the same config (the `parallel` key on v0.6.2): one instance's
  // concurrency, so the same control the other engines take; Plinth writes it only when the person set it.
  basalt: { kv: true, devices: true, parallel: true, resident_experts: true, resident_budget_gib: true, checkpoint_pool_mib: true, fit_max_tokens: true, spec: true },
  ninfer: Object.fromEntries(['parallel', 'prefill', 'drafting', 'devices', ...NINFER_FIELDS].map((k) => [k, true])),
};

// The choices of the conversation cache precision come from the catalog (`GET /params/catalog`, the one judge the plans
// and the launch use as well) through the mapping both screens share (js/kv.js); `kvOptionsOf` falls back to the adapter
// list of 0.1.9 when an older management API answers no catalog.
const kvOptions = (engine) => kvOptionsOf(T.catalog, engine);
const cardsOf = () => (S.hw?.gpus || []).map((g, i) => ({ ...g, n: Number.isInteger(g.engine_index) ? g.engine_index : i })).filter((g) => Number.isInteger(g.engine_index)).sort((a, b) => a.n - b.n);
const chosenOf = (v) => (Array.isArray(v) ? v : []);
const deviceMode = (v) => (Array.isArray(v) ? 'chosen' : v === 'cpu' ? 'cpu' : '');

// The preset is a launch choice of its own (it is in the file), so a page is unsaved when either the preset or a value
// changed: comparing only `T.vals` left a new preset with no Save to press (it was never written).
const snapshot = () => JSON.stringify([T.engine, T.preset, T.vals]);
// A number being typed is a draft (js/numinput.js), and an uncommitted draft is an unsaved change too.
const dirty = () => snapshot() !== T.saved || hasDraft(el());
/** The model a draft belongs to: a draft of one model is never committed into another's file. */
const modelToken = () => T.id;
watchPointer();
// A box that is left commits, whatever the browser's `change` says: text typed back to what it was fires no `change`,
// and the draft would then stay and keep the page from redrawing.
watchFocusOut((box) => { if (el()?.contains(box) && commitNumbers().changed) refresh(); });
// The extra-arguments box is not a number draft; if a store update was held while it had focus, replay it when the box is
// left even if the text did not change (the browser then fires no change event).
document.addEventListener('focusout', (e) => {
  if (e.target?.id !== 'p-extra_args' || !el()?.contains(e.target)) return;
  setTimeout(() => { if (pendingUpdate) refresh(); }, 0);
});
// The model the engine is holding right now (running, starting or stopping), or null. `liveState` is the guard that
// keeps the bar and the start action from offering a second start for a model that already has one.
function instOf() {
  const i = S.instance;
  if (!i || i.repo !== T.repo || i.file !== T.file) return null;
  // The instance names the exact library row it loaded. Two folders of one repository can hold a file with the same
  // name, so the row's own id is the only identity that says "this page is the running model"; a row that is gone is not
  // inferred from repo/file (and never from a revision the instance does not have).
  if (i.library_id) return i.library_id === T.id ? i : null;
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

/** The engine the app's selection names for this exact library row (the page's own currentId rule), or ''. Another
 *  row of the same repository never supplies this page's engine; a missing or identityless selection leaves the
 *  file/row to decide. */
function selectedEngineFor(id) {
  const cur = S.current;
  if (!cur?.engine || !id) return '';
  return currentId() === id ? cur.engine : '';
}

/** The library id of the model the app is looking at, for the `#/prepare/config` entry (no id in the address). Only a
 *  row that really holds the selected file can name it: the first entry of a row is NOT this model's file (a mixed
 *  family folder lists the quantization nobody selected), and the revision narrows the row. No row, no id: the page
 *  then answers with the pick-a-model state instead of inventing a model. A selection's own file id is kept as the
 *  page's id even if the row has gone since it was saved: the page then fails to read that row instead of opening
 *  another folder under the same name (hub.js `exactIdOf`, the one rule the Studio's start and the tuning page share). */
export function currentId() {
  return exactIdOf(S.current) || '';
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
  if (!p) return '';
  if (p.why_not === 'build_capabilities_unknown') return t('params.why_capabilities_unknown');
  if (p.supported) return '';
  const why = p.why_not === 'format_only'
    ? 'params.why_format_only'
    : 'params.why_no_option';
  return t(why);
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
    // A length the older settings stated is the person's value and is written back by a save; only a page with none
    // opens on Plinth's own default, which a save leaves unset (see `toFile`).
    if (v.ctx != null) T.keep.ctx = v.ctx;
    v.ctx = v.ctx ?? defaultsCtx();
    v.ngl = v.ngl ?? 99;
    v.extra_args = [...(v.extra_args || [])];
    return v;
  }
  const tu = file.tuning || {};
  v.ctx = file.context ?? defaultsCtx(file.preset);
  v.ngl = file.gpu_layers ?? 99;
  v.cpu_moe = file.n_cpu_moe != null;
  v.kv = tu.cache_type || '';
  v.resident_experts = tu.resident_experts === true ? 'on' : tu.resident_experts === false ? 'off' : '';
  v.resident_budget_gib = tu.resident_budget_gib ?? '';
  v.checkpoint_pool_mib = tu.checkpoint_pool_mib ?? '';
  v.fit_max_tokens = tu.fit_max_tokens === true ? 'on' : tu.fit_max_tokens === false ? 'off' : '';
  v.spec = tu.spec ?? '';
  v.fa = tu.flash_attn === true ? 'on' : tu.flash_attn === false ? 'off' : '';
  v.batch = tu.batch ?? '';
  v.threads = tu.threads ?? '';
  v.parallel = tu.parallel ?? '';
  v.vram_reserve_mib = tu.vram_reserve_mib ?? '';
  v.ram_keep_gib = tu.ram_keep_gib ?? '';
  v.pool_workers = tu.pool_workers ?? '';
  v.prefill = tu.prefill ?? '';
  v.conversation_cache_mib = tu.conversation_cache_mib ?? '';
  // the Strata GGUF route's two reader choices: an empty control is Plinth's default (the mapped experts, the CPU reader with
  // its 300 image tokens), so only a real choice is drawn as itself
  v.mmap_experts = tu.mmap_experts === true ? 'on' : tu.mmap_experts === false ? 'off' : '';
  v.vision_gpu = tu.vision_gpu === true ? 'gpu' : tu.vision_gpu === false ? 'cpu' : '';
  v.vision_max_tokens = tu.vision_max_tokens ?? '';
  v.projector_on_cpu = tu.projector_on_cpu === true ? 'on' : tu.projector_on_cpu === false ? 'off' : '';
  v.drafting = tu.drafting || '';
  v.yarn = tu.yarn_target ?? '';
  v.devices = Array.isArray(tu.devices) ? [...tu.devices] : tu.devices === 'cpu' ? 'cpu' : '';
  v.alias = file.alias || '';
  v.embedding = !!file.embedding;
  v.extra_args = [...(file.extra_args || [])];
  for (const k of NINFER_FIELDS) {
    if (NINFER_BOOL.includes(k)) v[k] = tu[k] === true ? 'on' : tu[k] === false ? 'off' : '';
    else v[k] = tu[k] ?? '';
  }
  // fields this editor does not draw are carried through a save untouched, never silently dropped
  Object.assign(T.keep, { draft_model: file.draft_model, ple_gguf: file.ple_gguf, mtp: file.mtp });
  // the file's own tuning, for the fields this engine's catalog does not offer: they are written back exactly as they were
  T.keep.tuning = { ...tu };
  T.preset = file.preset || 'balanced';
  return v;
}

function defaultsCtx(preset = T.preset) {
  // Basalt's generated config always carries `engine.max-context`, and its own default is 2048 on the balanced preset
  // and 1024 on Low video memory (`control::context_for`). The card's `verdict.ctx` (4096 for a local/native pack card,
  // 8192 otherwise) is a *recommendation*, not the number a start writes: showing it as the value made the page and the
  // first start disagree, and a save turned the suggestion into a setting nobody made.
  if (T.engine === 'basalt') return preset === 'low_vram' ? 1024 : 2048;
  // NInfer's generated presets carry their own context length (ninfer::preset_values).
  if (T.engine === 'ninfer') return preset === 'long_context' ? 32768 : preset === 'low_vram' ? 8192 : 16384;
  return recommendedCtx();
}

/** The model card's recommendation for this PC (`verdict.ctx`), for the engines whose own default is not a fixed number. */
function recommendedCtx() {
  const c = cardOf(T.repo), f = T.entry;
  const v = c && f ? f.verdict : null;
  return v?.ctx || 8192;
}

/** The card's own recommendation for this selection, used only by Basalt's note: a `library_list` row has no verdict,
 *  so the number is read from the card's own file for this selection (`S.cards`), never invented from the row. */
function cardRecommendationCtx() {
  const c = cardOf(T.repo);
  const cardFile = c?.files?.find((f) => f.name === T.file) || c?.files?.[c?.recommended ?? 0] || null;
  const v = T.entry?.verdict || cardFile?.verdict;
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
    // saving something else (an alias, a tuning field) never turns an explicit value into a slider step. A page that shows
    // Plinth's own default (nothing was touched and the file states none) writes no context at all: the start uses the
    // adapter's default for the preset, which is what the page and the preview show, and no recommendation becomes a setting.
    context: T.touched.has('ctx') ? (Number(v.ctx) || null) : (T.keep.ctx != null ? Number(T.keep.ctx) : ((T.engine === 'basalt' || T.engine === 'ninfer') ? null : (Number(v.ctx) || null))),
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
  if ((sup.kv || catOk('tuning.cache_type')) && v.kv) tu.cache_type = v.kv;
  if (sup.resident_experts && v.resident_experts) tu.resident_experts = v.resident_experts === 'on';
  if (sup.fit_max_tokens && v.fit_max_tokens) tu.fit_max_tokens = v.fit_max_tokens === 'on';
  if (sup.fa && v.fa) tu.flash_attn = v.fa === 'on';
  if (sup.projector_on_cpu && v.projector_on_cpu) tu.projector_on_cpu = v.projector_on_cpu === 'on';
  const nums = { batch: 'batch', threads: 'threads', parallel: 'parallel', vram_reserve_mib: 'vram_reserve_mib', ram_keep_gib: 'ram_keep_gib', pool_workers: 'pool_workers', prefill: 'prefill', conversation_cache_mib: 'conversation_cache_mib', vision_max_tokens: 'vision_max_tokens', resident_budget_gib: 'resident_budget_gib', checkpoint_pool_mib: 'checkpoint_pool_mib', spec: 'spec' };
  for (const [k, field] of Object.entries(nums)) {
    if (!sup[k] || v[k] === '' || v[k] == null) continue;
    const text = String(v[k]).trim();
    if (field === 'conversation_cache_mib') {
      if (text.toLowerCase() === 'auto') tu[field] = 'auto';
      else if (/^\d+$/.test(text)) tu[field] = Number(text);
    } else if (/^\d+$/.test(text)) tu[field] = Number(text);
  }
  if (sup.drafting && v.drafting) tu.drafting = v.drafting;
  // the experts mapped from the model files: on, off, or nothing (Plinth's default, which is on). Off leaves `--mmap-experts`
  // out of the launch, and the engine then loads every expert into RAM.
  if (sup.mmap_experts && v.mmap_experts) tu.mmap_experts = v.mmap_experts === 'on';
  // the external picture reader: the card is `gpu: true`, the CPU (the default) is `gpu: false`; the image limit is a number per
  // picture (0 is the engine's own no-limit word, and an empty box is Plinth's 300)
  if (sup.vision_gpu && v.vision_gpu) tu.vision_gpu = v.vision_gpu === 'gpu';
  if (sup.yarn && v.yarn !== '' && v.yarn != null && Number(v.yarn) > 0) tu.yarn_target = Number(v.yarn);
  if (sup.devices) {
    if (Array.isArray(v.devices) && v.devices.length) tu.devices = [...v.devices];
    else if (v.devices === 'cpu') tu.devices = 'cpu';
  }
  for (const field of NINFER_INT) {
    if (!catOk(`tuning.${field}`)) continue;
    const text = String(v[field] ?? '').trim();
    if (!text) continue;
    if (field === 'ninfer_kv_capacity') {
      if (/^auto$/i.test(text)) tu[field] = 'auto';
      else if (/^\d+$/.test(text)) tu[field] = Number(text);
    } else if (/^\d+$/.test(text)) tu[field] = Number(text);
  }
  for (const field of NINFER_FLOAT) {
    if (!catOk(`tuning.${field}`)) continue;
    const text = String(v[field] ?? '').trim();
    if (!text) continue;
    const n = Number(text);
    if (Number.isFinite(n)) tu[field] = text;
  }
  for (const field of NINFER_BOOL) {
    if (catOk(`tuning.${field}`) && v[field]) tu[field] = v[field] === 'on';
  }
  for (const field of NINFER_TEXT) {
    if (!catOk(`tuning.${field}`)) continue;
    const text = String(v[field] ?? '').trim();
    if (text) tu[field] = text;
  }
  // A tuning field this engine's catalog does not offer (or an older API's catalog does not name) is written back exactly
  // as the file had it: a save never drops a value the person cannot see. A control the person moved is theirs: an empty
  // choice on it is the default they asked for, never the old value coming back.
  for (const [k, val] of Object.entries(T.keep.tuning || {})) {
    if (k in tu) continue;
    const p = specOf(`tuning.${k}`);
    if (p && p.supported) continue;
    const ui = UI_KEY[`tuning.${k}`];
    if (ui && T.touched.has(ui)) continue;
    tu[k] = val;
  }
  return tu;
}

/** Whether the catalog (or the fallback adapter table) says this tuning field belongs to the engine being configured. */
function engineSupportsTuning(field) {
  const spec = specOf(`tuning.${field}`);
  if (spec) return !!spec.supported;
  const ui = UI_KEY[`tuning.${field}`] || field;
  return !!tuningSupport()[ui];
}

function engineFieldLabel(field) {
  const spec = specOf(`tuning.${field}`);
  if (spec?.label) return t(spec.label);
  const ui = UI_KEY[`tuning.${field}`] || field;
  const key = `params.field.${ui}`;
  const label = t(key);
  return label === key ? field : label;
}

/** Build the new-engine draft from the old file without inheriting its structured 'auto' or raw extra args. Values
 *  valid for the new engine (context, preset, numeric/shared tuning, cards) are kept; values that do not belong to it are
 *  listed in engineSwitchNote instead of disappearing silently. Nothing is written to disk here. */
function buildSwitchDraft(oldFile, oldEngine, newEngine) {
  T.engine = newEngine;
  T.vals = fromFile(oldFile);
  T.preset = oldFile?.preset || 'balanced';
  T.vals.alias = oldFile?.alias || '';
  T.vals.embedding = !!oldFile?.embedding;
  if (!T.keep.tuning) T.keep.tuning = {};
  const dropped = [];
  const oldArgs = [...(oldFile?.extra_args || [])];
  if (oldArgs.length) {
    dropped.push(t('params.engine_dropped_extra', { args: formatExtraArgs(oldArgs) }));
    T.vals.extra_args = [];
  }
  const sawAuto = String(T.vals.conversation_cache_mib ?? '').trim().toLowerCase() === 'auto'
    || String(T.keep.tuning?.conversation_cache_mib ?? '').trim().toLowerCase() === 'auto';
  for (const [field, val] of Object.entries({ ...(T.keep.tuning || {}) })) {
    if (field === 'conversation_cache_mib' && String(val ?? '').trim().toLowerCase() === 'auto') {
      delete T.keep.tuning[field];
      T.vals.conversation_cache_mib = '';
      continue;
    }
    const keepDraftingOff = field === 'drafting' && val === 'off' && newEngine === 'strata' && !nativeStrata();
    const cacheAccepted = field !== 'cache_type' || kvAccepted(newEngine, String(val ?? ''));
    if (!keepDraftingOff && (!engineSupportsTuning(field) || !cacheAccepted)) {
      dropped.push(`${engineFieldLabel(field)} = ${typeof val === 'string' ? val : JSON.stringify(val)}`);
      delete T.keep.tuning[field];
      const ui = UI_KEY[`tuning.${field}`];
      if (ui && ui in T.vals) T.vals[ui] = Array.isArray(NUM_DEFAULTS[ui]) ? [] : NUM_DEFAULTS[ui];
    }
  }
  if (sawAuto) {
    dropped.push(t('params.engine_dropped_auto'));
    T.vals.conversation_cache_mib = '';
    if (T.keep.tuning) delete T.keep.tuning.conversation_cache_mib;
  }
  engineSwitchNote = { from: oldEngine, to: newEngine, dropped };
}

/* ---------- reading and writing the file ---------- */

async function load() {
  const model = T.id;
  stateGeneration += 1;
  const generation = stateGeneration;
  engineSwitchPending = null;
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
  const probe = T.repo ? await api.probe(T.repo, T.revision, null, T.file || null, T.id).catch(() => null) : null;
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
  const packEngine = packEngineOf(T.file || idParts[idParts.length - 1] || '');
  const active = instOf();
  const inst = active?.state === 'running' ? active.engine : '';
  // Only the exact selected library row supplies its engine; another revision of the same
  // repository and filename must fall back to this row's own card/default engine.
  const initialSelectedEngine = selectedEngineFor(T.id);
  const rowEngine = S.cards.get(T.repo)?.engines?.[0] || initialSelectedEngine || 'llama_cpp';
  T.engine = packEngine || fileEngine || initialSelectedEngine || inst || rowEngine;
  T.preset = T.file_?.preset || 'balanced';
  T.q = '';
  T.extraErr = '';
  T.vals = fromFile(T.file_);
  T.vals.alias = T.file_?.alias || '';
  T.vals.embedding = !!T.file_?.embedding;
  T.saved = snapshot();
  T.selectedBuild = '';
  T.selectedBuildEngine = '';
  await loadCatalog();
  if (request !== T.reading || model !== T.id || generation !== stateGeneration) return;
  const savedEngine = T.file_ ? (packEngine || fileEngine || '') : '';
  const selectedEngine = selectedEngineFor(T.id);
  loadedSelection = selectionToken(selectedEngine);
  engineSwitchNote = null;
  engineConflict = savedEngine && selectedEngine && savedEngine !== selectedEngine ? { saved: savedEngine, selected: selectedEngine } : null;
  if (engineConflict) {
    T.engine = savedEngine;
  } else {
    const chosen = savedEngine || packEngine || selectedEngine;
    if (chosen && chosen !== T.engine) {
      T.engine = chosen;
      await loadCatalog();
      if (request !== T.reading || model !== T.id || generation !== stateGeneration) return;
    }
  }
  T.saved = snapshot();
  if (request === T.reading) T.reading = null;
}

const previewBuildToken = () => `${buildQueryValue(S.current?.build)}|${buildQueryValue(S.instance?.build)}`;
const selectionToken = (engine) => `${engine}|${previewBuildToken()}`;
const previewBuild = () => (T.selectedBuildEngine === T.engine ? T.selectedBuild : '');

/** The selection's build only when that selection is for the engine and model being edited/started.
 *  A build chosen for another engine is never forwarded; a same-engine missing build stays named. */
function currentSelectionBuild() {
  const cur = S.current;
  if (!cur || cur.engine !== T.engine) return '';
  // Same repository and filename can exist at another revision; only the exact row's selection may supply a build.
  if (currentId() !== T.id) return '';
  return buildQueryValue(cur.build);
}

async function selectedBuildQuery() {
  // Pass the explicit build selected for this launch through to catalog and fit so both describe the
  // same build. A running instance owns the live preview; otherwise the Prepare selection for this
  // same engine/model (or active) applies, and an explicit missing build stays named so the backend
  // reports unknown/no build.
  const inst = instOf();
  if (inst?.state === 'running' && inst.repo === T.repo && inst.file === T.file) {
    const running = H.running?.engine === T.engine ? H.running : (await ask('GET', '/running').catch(() => null))?.running;
    if (running?.engine === T.engine) return buildQueryValue(running.build);
  }
  return currentSelectionBuild();
}

async function loadCatalog() {
  T.catalog = [];
  T.ninferCaps = null;
  T.owned = [];
  T.selectedBuild = '';
  T.selectedBuildEngine = '';
  const model = T.id, generation = stateGeneration, engine = T.engine;
  try {
    const build = await selectedBuildQuery();
    if (model !== T.id || generation !== stateGeneration || engine !== T.engine) return;
    T.selectedBuild = build;
    T.selectedBuildEngine = engine;
    const q = `engine=${encodeURIComponent(T.engine)}&native=${nativeStrata() ? 'true' : 'false'}&model=${encodeURIComponent(T.id)}${build ? `&build=${encodeURIComponent(build)}` : ''}`;
    const r = await ask('GET', '/params/catalog', null, q);
    if (model !== T.id || generation !== stateGeneration || engine !== T.engine) return;
    T.owned = r?.owned_flags || [];
    T.catalog = r?.params || [];
    T.ninferCaps = T.engine === 'ninfer' ? (r?.ninfer_caps || null) : null;
  } catch { /* the local catalog remains available */ }
}

function applyLoaded(r) {
  stateGeneration += 1;
  engineSwitchPending = null;
  T.file_ = r?.file || null;
  T.fingerprint = r?.fingerprint || null;
  T.path = r?.path || T.path;
  T.conflict = null;
  engineConflict = null;
  engineSwitchNote = null;
  loadedSelection = selectionToken(selectedEngineFor(T.id));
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
  if (T.busy || T.reading || engineConflict || engineSwitchPending || !problem?.recoverable || !problem.fingerprint) return;
  commitNumbers(); stopRefresh();
  if (replace && !(dirty() || T.file_)) return;
  if (replace && !extraOk(button)) return;
  if (replace && rawBlocking().length) return refuse(button);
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
  if (T.busy || T.reading || T.problem || engineConflict || engineSwitchPending) return false;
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
  ctx: ['-c', '--ctx-size', '--max-context', '--max-ctx', '--context-length'],
  ngl: ['-ngl', '--gpu-layers', '--n-gpu-layers'],
  cpu_moe: ['-cmoe', '--cpu-moe', '-ncmoe', '--n-cpu-moe'],
  kv: ['-ctk', '-ctv', '--cache-type-k', '--cache-type-v', '--kv'],
  fa: ['-fa', '--flash-attn'],
  batch: ['-b', '--batch-size'],
  threads: ['-t', '--threads'],
  parallel: ['-np', '--parallel'],
  // The union of both lines: the llama.cpp preview's spellings (`-dev`, `-a`, `--spec-type`, `--mmproj-offload`) and the
  // Strata/PolyStrata line's own words (`--devices`, `--mmap-experts`) stay detectable, so neither engine's raw flag is
  // written twice and issue #377's switch keeps its stated precedence.
  devices: ['-dev', '--device', '--devices'],
  drafting: ['--no-draft', '--spec-type'],
  projector_on_cpu: ['--mmproj-offload', '--no-mmproj-offload'],
  mmap_experts: ['--mmap-experts'],
  alias: ['-a', '--alias'],
};
// Issue #377: the Strata GGUF route's expert mapping is the one control whose raw flag is not a duplicate to settle. The
// launch writes Plinth's switch only while the person wants it and named none of their own (strata::gguf_args::own_switch),
// so their copy is the one that runs and the start's command line carries exactly one switch either way. The two saved
// values are kept as they are — the switch keeps its on/off and the extra arguments keep their flag — the page states which
// one runs and the two ways to turn the mapping off, and removing their flag is what restores the switch. The control is
// never cleared behind their back, so no `params-raw-use` is offered for it.
const RAW_PRECEDENCE = new Set(['mmap_experts']);
const rawConflicts = () => {
  const args = T.vals?.extra_args || [], out = [];
  for (const [k, flags] of Object.entries(RAW_FLAGS)) {
    const hit = args.findIndex((a) => flags.some((f) => a === f || String(a).startsWith(`${f}=`)));
    const owned = args.some((a) => flags.includes(String(a).split('=')[0]) && T.owned.includes(String(a).split('=')[0]));
    if (hit >= 0 && (owned || !isDefault(k))) {
      // a reserved flag the engine owns is always a duplicate to remove; a valid flag of the person's own that has a
      // stated precedence over the control is said, never refused
      out.push({ k, owned, flag: String(args[hit]).split('=')[0], precedence: RAW_PRECEDENCE.has(k) && !owned });
    }
  }
  return out;
};
// Only these stop a save: a precedence entry is answered by the launch itself and never blocks the file.
const rawBlocking = () => rawConflicts().filter((r) => !r.precedence);
const isDefault = (k) => k === 'ctx' ? !T.vals.ctx : k === 'ngl' ? Number(T.vals.ngl) >= 99 && !T.vals.cpu_moe : T.vals[k] === '' || T.vals[k] == null || T.vals[k] === false;
function dropRaw(k) {
  const args = [...T.vals.extra_args];
  for (let i = args.length - 1; i >= 0; i--) {
    if (RAW_FLAGS[k].some((f) => args[i] === f || String(args[i]).startsWith(`${f}=`))) {
      const takesValue = !args[i].includes('=') && !['--no-draft', '--mmproj-offload', '--no-mmproj-offload', '--mmap-experts', '-cmoe', '--cpu-moe'].includes(args[i]);
      if (takesValue && args[i + 1] != null && !String(args[i + 1]).startsWith('-')) args.splice(i, 2);
      else args.splice(i, 1);
    }
  }
  T.vals.extra_args = args;
}
function useRaw(k) {
  // The file's own value is a fallback in `toFile`, so choosing the raw flag must clear that too (otherwise the control
  // reappears on the next save and the raw argument is appended beside it).
  if (k === 'ctx') { T.vals.ctx = ''; T.keep.ctx = null; T.touched.add('ctx'); }
  else if (k === 'ngl') { T.vals.ngl = 99; T.keep.gpu_layers = null; T.touched.add('ngl'); }
  else if (k === 'cpu_moe') { T.vals.cpu_moe = false; T.keep.n_cpu_moe = null; T.touched.add('cpu_moe'); }
  else if (k === 'alias') T.vals.alias = '';
  else if (k === 'devices') T.vals.devices = '';
  else T.vals[k] = '';
}

/* ---------- controls ---------- */
function isOn(v) { return v === true || v === 'on'; }
function param(key, label, why, control, term, forId, extra = '') {
  const p = specOf(key);
  const unsupported = !!p && !p.supported;
  // A control the engine has no option for says that and nothing else: the long description of an option that does not
  // exist is noise on a first screen full of real ones. When evidence is merely unread, keep the control editable and
  // append the distinct unknown-capabilities explanation instead of treating it as absent or disabled.
  const unknown = !!p && p.supported && p.why_not === 'build_capabilities_unknown';
  const whyText = unsupported ? catWhy(key)
    : unknown ? [why || specWhy(key, ''), catWhy(key)].filter(Boolean).join(' · ')
    : why || specWhy(key, '');
  const unit = unitOf(key);
  // What the backend has to say beside this control (the conversation cache precision has it): each reason as an i18n key,
  // so both interface languages say the same thing, with the backend's own English sentence as the fallback.
  const notes = notesHtml(p, t, esc);
  return `<div class="param" data-pkey="${esc(key)}" ${extra}><div class="lbl"><label for="${forId || `p-${key}`}">${label}${unit ? ` <span class="t-meta">${esc(unit)}</span>` : ''}</label>${term ? hint(term, t('common.what_is_this')) : ''}</div>${control}<p class="why"${unsupported ? ` id="why-${esc(key)}" role="note"` : ''}>${esc(whyText)}</p>${notes}</div>`;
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
  // Two numbers, said apart for Basalt: the one a start writes (its own default for the preset, or the person's) and the
  // card's recommendation. The recommendation is never written by a save that did not set it.
  const rec = T.engine === 'basalt' ? cardRecommendationCtx() : recommendedCtx();
  const own = defaultsCtx();
  const basaltNote = T.engine === 'basalt' && rec !== own && Number(v.ctx) === own ? t('params.ctx_basalt_default', { tokens: own, recommended: rec }) : '';
  return `<div class="ctx-set"><div class="input-row"><input class="input ctx-num" id="ctx-num" type="number" inputmode="numeric" min="${ctxFloor()}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" ${d}><span class="ctx-unit t-meta">${t('params.unit.tokens')}</span></div><input id="p-ctx" type="range" min="${ctxFloor()}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" aria-label="${ta('params.context')}" ${d}><p class="why" id="ctx-note">${esc(note)}</p>${basaltNote ? `<p class="why" id="ctx-default">${esc(basaltNote)}</p>` : ''}</div>`;
}
function setCtx(n) {
  const field = $('#ctx-num'), range = $('#p-ctx');
  if (field) field.value = String(n);
  if (range) range.value = String(n);
}

function devicesControl(v, d) {
  const all = cardsOf(), mode = deviceMode(v.devices), picked = chosenOf(v.devices), llama = T.engine === 'llama_cpp';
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

function ninferControl(p, v, dis) {
  const key = p.key, ui = UI_KEY[key], id = `p-${ui}`, val = v[ui] ?? '';
  const label = t(p.label), why = t(p.description);
  if (p.kind === 'bool') {
    return param(key, label, why, `<select class="input" id="${id}" data-p="${ui}" ${dis}><option value=""${val === '' ? ' selected' : ''}>${t('params.default')}</option><option value="on"${val === 'on' ? ' selected' : ''}>${t('tuning.on')}</option><option value="off"${val === 'off' ? ' selected' : ''}>${t('tuning.off')}</option></select>`, '', id);
  }
  if (p.kind === 'enum') {
    const opts = p.options || [];
    const own = val && !opts.includes(String(val)) ? `<option value="${esc(String(val))}" selected>${esc(String(val))} (${esc(t('params.file_own_value'))})</option>` : '';
    return param(key, label, why, `<select class="input" id="${id}" data-p="${ui}" ${dis}><option value=""${val === '' ? ' selected' : ''}>${t('params.default')}</option>${own}${opts.map((o) => `<option value="${esc(o)}"${String(val) === o ? ' selected' : ''}>${esc(o)}</option>`).join('')}</select>`, '', id);
  }
  if (p.kind === 'path' || p.kind === 'text') {
    return param(key, label, why, `<input class="input" id="${id}" type="text" value="${esc(String(val))}" data-p="${ui}" autocomplete="off" spellcheck="false" ${dis}>`, '', id);
  }
  if (ui === 'ninfer_kv_capacity') {
    return param(key, label, why, `<input class="input" id="${id}" type="text" value="${esc(String(val))}" placeholder="${ta('params.ninfer_kv_capacity_placeholder')}" data-p="${ui}" autocomplete="off" spellcheck="false" ${dis}>`, '', id);
  }
  if (NINFER_FLOAT.includes(ui)) {
    return param(key, label, why, `<input class="input" id="${id}" type="text" inputmode="decimal" value="${esc(String(val))}" placeholder="${ta('params.default')}" data-p="${ui}" autocomplete="off" spellcheck="false" ${dis}>`, '', id);
  }
  return param(key, label, why, `<input class="input" id="${id}" type="number" step="1" value="${esc(String(val))}" placeholder="${ta('params.default')}" data-p="${ui}" ${dis}>`, '', id);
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
  // The conversation cache precision: the catalog's choices, and the value the file already holds when that is not one of
  // them. A select whose options do not hold the current value would show Plinth's default while the launch kept the old
  // word, so the file's own value is drawn as its own choice: the screen says what the start uses, and the person can
  // switch back to the default in one move.
  if (key === 'tuning.cache_type') {
    const offered = kvOptions(T.engine);
    const own = v.kv && !offered.includes(v.kv)
      ? `<option value="${esc(v.kv)}" selected>${esc(v.kv)} (${esc(t('params.file_own_value'))})</option>`
      : '';
    // A word this engine does not take is kept as the file's own value (never replaced) and said beside the control:
    // which word, which engine, what that engine takes, and that a start refuses it with the same reason. Drawn as its
    // own paragraph under the select, the way the other reasons beside a control are (a word in the div's attributes
    // would land on the wrong element).
    const foreign = v.kv && !kvAccepted(T.engine, v.kv)
      ? `<p class="why" id="p-kv-not-for-engine" role="status">${th('tuning.kv_not_for_engine', { word: v.kv, engine: ENGINE_NAME[T.engine] || T.engine, options: kvAcceptedOptions(T.engine).join(', ') })}</p>`
      : '';
    return param(key, label, why, `<select class="input" id="p-kv" data-p="kv" ${dis}><option value=""${v.kv === '' ? ' selected' : ''}>${t('params.default')}</option>${own}${offered.map((k) => `<option value="${k}"${v.kv === k ? ' selected' : ''}>${k}</option>`).join('')}</select>${foreign}`, 'kv');
  }
  // Forked Basalt resident-memory controls. They write keys of the generated basalt_config.json and stay
  // opt-in: a default (empty) value leaves that config exactly as upstream Plinth wrote it.
  if (key === 'tuning.resident_experts') return param(key, label, why, boolControl('resident_experts', v.resident_experts, dis, t('tuning.on'), t('tuning.off')));
  if (key === 'tuning.fit_max_tokens') return param(key, label, why, boolControl('fit_max_tokens', v.fit_max_tokens, dis, t('tuning.on'), t('tuning.off')));
  if (key === 'tuning.resident_budget_gib' || key === 'tuning.checkpoint_pool_mib' || key === 'tuning.spec') {
    const ui = key.replace('tuning.', '');
    const min = ui === 'spec' ? 0 : ui === 'resident_budget_gib' ? 1 : 0;
    const max = ui === 'spec' ? 64 : ui === 'resident_budget_gib' ? 1024 : 1048576;
    return param(key, label, why, `<input class="input" id="p-${ui}" type="number" min="${min}" max="${max}" step="1" value="${esc(String(v[ui] ?? ''))}" placeholder="${ta('params.default')}" data-p="${ui}" ${dis}>`);
  }
  if (key === 'tuning.flash_attn') return param(key, label, why, boolControl('fa', v.fa, dis, t('tuning.on'), t('tuning.off')));
  if (key === 'tuning.batch') return param(key, label, why, `<select class="input" id="p-batch" data-p="batch" ${dis}><option value=""${v.batch === '' ? ' selected' : ''}>${t('params.default')}</option>${['128', '256', '512', '1024', '2048'].map((n) => `<option value="${n}"${String(v.batch) === n ? ' selected' : ''}>${n}</option>`).join('')}</select>`);
  if (key === 'tuning.threads') return param(key, label, why, `<input class="input" id="p-threads" type="number" min="0" max="64" value="${esc(v.threads)}" placeholder="${ta('params.all_cores')}" data-p="threads" ${dis}>`);
  if (key === 'tuning.parallel') return param(key, label, why, `<input class="input" id="p-parallel" type="number" min="1" max="64" value="${esc(v.parallel)}" placeholder="${ta('params.default')}" data-p="parallel" ${dis}>`);
  if (key === 'tuning.drafting') {
    const llama = T.engine === 'llama_cpp';
    const supportsMtp = !llama && (T.engine !== 'ninfer' || T.probe?.mtp === true);
    return param(key, label, why, `<select class="input" id="p-drafting" data-p="drafting" ${dis}><option value=""${v.drafting === '' ? ' selected' : ''}>${t('params.drafting_auto')}</option>${supportsMtp ? `<option value="mtp"${v.drafting === 'mtp' ? ' selected' : ''}>${t('tuning.drafting_mtp')}</option>` : ''}<option value="off"${v.drafting === 'off' ? ' selected' : ''}>${t('tuning.drafting_off')}</option></select>`);
  }
  if (key === 'tuning.projector_on_cpu') return param(key, label, why, boolControl('projector_on_cpu', v.projector_on_cpu, dis, t('tuning.on'), t('tuning.off')));
  // Issue #377: `--mmap-experts` has always been passed, so its empty choice is "Plinth's default (on)"; off leaves the flag out
  // and the engine loads every expert into RAM instead.
  if (key === 'tuning.mmap_experts') {
    return param(key, label, why, `<select class="input" id="p-mmap_experts" data-p="mmap_experts" ${dis}><option value=""${v.mmap_experts === '' ? ' selected' : ''}>${t('params.default_on')}</option><option value="on"${v.mmap_experts === 'on' ? ' selected' : ''}>${t('tuning.on')}</option><option value="off"${v.mmap_experts === 'off' ? ' selected' : ''}>${t('tuning.off')}</option></select>`, 'mmap_experts');
  }
  // The external picture reader's device: the CPU is Plinth's default and the start every earlier launch made; the card is the reader's
  // own `--gpu`. An explicit CPU is a saved choice, not the default.
  if (key === 'tuning.vision_gpu') {
    return param(key, label, why, `<select class="input" id="p-vision_gpu" data-p="vision_gpu" ${dis}><option value=""${v.vision_gpu === '' ? ' selected' : ''}>${t('params.vision_device_default')}</option><option value="cpu"${v.vision_gpu === 'cpu' ? ' selected' : ''}>${t('params.vision_device_cpu')}</option><option value="gpu"${v.vision_gpu === 'gpu' ? ' selected' : ''}>${t('params.vision_device_gpu')}</option></select>`, 'vram');
  }
  // The most image tokens one picture may become: per picture, not the conversation length and not a video memory figure. An empty
  // box is Plinth's 300; 0 is the engine's own no-limit word, passed as itself.
  if (key === 'tuning.vision_max_tokens') {
    return param(key, label, why, `<input class="input" id="p-vision_max_tokens" type="number" min="0" step="1" value="${esc(String(v.vision_max_tokens ?? ''))}" placeholder="${ta('params.default')}" data-p="vision_max_tokens" ${dis}>`, 'toks');
  }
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
  if (key.startsWith('tuning.ninfer_')) return ninferControl(p, v, dis);
  if (key === 'extra_args') {
    return `<div class="param" data-pkey="extra_args"><div class="lbl"><label for="p-extra_args">${label}</label></div><input class="input" id="p-extra_args" data-p="extra_args" value="${esc(formatExtraArgs(v.extra_args))}" placeholder="${ta('tuning.extra_args_placeholder')}" autocomplete="off" spellcheck="false" ${d}><p class="why">${esc(why)}</p><p class="why" id="extra-err" role="alert"${T.extraErr ? '' : ' hidden'}>${esc(T.extraErr)}</p></div>`;
  }
  return '';
}

const UI_KEY = {
  context: 'ctx', preset: 'preset', gpu_layers: 'ngl', n_cpu_moe: 'cpu_moe', alias: 'alias', embedding: 'embedding',
  'tuning.cache_type': 'kv', 'tuning.flash_attn': 'fa', 'tuning.batch': 'batch', 'tuning.threads': 'threads',
  'tuning.parallel': 'parallel', 'tuning.vram_reserve_mib': 'vram_reserve_mib', 'tuning.ram_keep_gib': 'ram_keep_gib',
  'tuning.pool_workers': 'pool_workers', 'tuning.prefill': 'prefill', 'tuning.conversation_cache_mib': 'conversation_cache_mib',
  'tuning.projector_on_cpu': 'projector_on_cpu', 'tuning.drafting': 'drafting', 'tuning.devices': 'devices', 'tuning.yarn_target': 'yarn',
  'tuning.mmap_experts': 'mmap_experts', 'tuning.vision_gpu': 'vision_gpu', 'tuning.vision_max_tokens': 'vision_max_tokens',
  'tuning.resident_experts': 'resident_experts', 'tuning.resident_budget_gib': 'resident_budget_gib', 'tuning.checkpoint_pool_mib': 'checkpoint_pool_mib', 'tuning.fit_max_tokens': 'fit_max_tokens', 'tuning.spec': 'spec',
  extra_args: 'extra_args',
};
for (const k of NINFER_FIELDS) UI_KEY[`tuning.${k}`] = k;

const GROUP_KEY = { basics: 'params.group_basics', memory: 'params.group_memory', speed: 'params.group_speed', advanced: 'params.group_advanced' };
const ctxCeiling = () => ctxMax(T.probe, T.vals?.ctx);
/** The lowest length the two controls can hold: Plinth's own 2,048, or Basalt's 1,024, the value its Low-vram preset writes. */
const ctxFloor = () => (T.engine === 'basalt' ? 1024 : CTX_MIN);
/** `--rope-freq-scale` for an extension from `stated` to `target`: the raw ggml knob, 1 / factor (`llama_cpp::rope_freq_scale`). */
const ropeFreqScale = (stated, target) => (stated / target).toFixed(6).replace(/0+$/, '').replace(/\.$/, '');

/* ---------- the command preview ---------- */
// The argv shape a start builds from these values, for the engine being configured. Only set values add a flag (an
// empty value is Plinth's default), a raw option shows the person's own value instead of a second copy of Plinth's
// (the backend drops its copy for every option in `extra::parse`), and the person's extra arguments come last and
// verbatim. The start still probes the build for its device numbers, so the preview shows the host, port and alias it
// knows and the card set the plan can prove; `-ot` for a model's own PLE tensor and an auto-sized context are facts of
// the model, not of this file, and are reported as remaining preview limits (see the evidence report).
function ninferPreview(v, name, extra, quote) {
  const preset = T.preset || 'balanced';
  const table = {
    balanced: { ctx: 16384, kv: 16384, host: 3072, max: 12288 },
    long_context: { ctx: 32768, kv: 16384, host: 4096, max: 16384 },
    low_vram: { ctx: 8192, kv: 8192, host: 2048, max: 8192 },
  }[preset] || { ctx: 16384, kv: 16384, host: 3072, max: 12288 };
  const num = (x, fallback) => (x === '' || x == null || !Number.isFinite(Number(x)) ? fallback : Number(x));
  const word = (x, fallback) => String(x ?? '').trim() || String(fallback);
  const on = (x, fallback) => (x === 'on' ? true : x === 'off' ? false : fallback);
  const ctx = Math.min(262144, Math.max(1024, num(v.ctx, table.ctx)));
  const presetKv = Math.min(ctx, Math.max(1024, table.kv));
  const cap = String(v.ninfer_kv_capacity ?? '').trim();
  const kvText = cap ? (/^auto$/i.test(cap) ? 'auto' : String(Math.max(1024, num(cap, presetKv)))) : String(presetKv);
  const numericKv = /^auto$/i.test(kvText) ? null : Number(kvText);
  const parallel = Math.max(1, num(v.parallel, 1));
  const caps = T.ninferCaps;
  const ringKnown = caps ? caps.kvmem_ring === true : catOk('tuning.ninfer_kv_ring');
  const ringUnknown = !!caps && caps.probed === false;
  const ringExplicit = v.ninfer_kv_ring === 'on' || String(v.ninfer_kv_ring_window ?? '').trim() !== '' || String(v.ninfer_kv_ring_retrieve ?? '').trim() !== '';
  const ringAuto = ringKnown && numericKv != null && numericKv < ctx && parallel === 1;
  const ringActive = (ringKnown || (ringUnknown && ringExplicit)) && v.ninfer_kv_ring !== 'off' && (ringExplicit || ringAuto);
  const a = ['ninfer-serve.exe', quote(name), '--host', '127.0.0.1', '--port', 1221, '--model-id', quote(v.alias || name.replace(/\.ninfer$/i, '')), '--max-context', ctx];
  const binding = ninferDeviceBinding(v.devices, S.hw?.gpus || [], caps);
  a.push(...binding.args);
  if (catOk('tuning.ninfer_kv_capacity')) a.push('--kv-capacity', kvText);
  if (catOk('tuning.ninfer_kv_dtype')) a.push('--kv-dtype', word(v.ninfer_kv_dtype, 'k8v4'));
  const kvCap = num(v.ninfer_kv_capacity, presetKv);
  if (catOk('tuning.ninfer_host_cache_mib') && String(v.ninfer_host_cache_mib ?? '').trim() !== '') a.push('--host-cache-mib', num(v.ninfer_host_cache_mib, 0));
  else if (catOk('tuning.ninfer_host_kv_mib')) a.push('--host-kv-mib', num(v.ninfer_host_kv_mib, table.host));
  if (catOk('tuning.ninfer_kv_headroom_mib') && String(v.ninfer_kv_headroom_mib ?? '').trim() !== '') a.push('--kv-headroom-mib', num(v.ninfer_kv_headroom_mib, 0));
  if (on(v.ninfer_cuda_graphs, true)) {
    if (catOk('tuning.ninfer_cuda_graph_allowance_mib')) a.push('--cuda-graph-allowance-mib', num(v.ninfer_cuda_graph_allowance_mib, 0));
  } else if (catOk('tuning.ninfer_cuda_graphs')) a.push('--no-cuda-graph');
  if (catOk('tuning.prefill')) a.push('--prefill-chunk', num(v.prefill, 1024));
  const draftOn = T.probe?.mtp === true && v.drafting !== 'off';
  if (draftOn && catOk('tuning.drafting')) {
    a.push('--spec', 'mtp');
    if (catOk('tuning.ninfer_draft_tokens')) a.push('--draft-tokens', num(v.ninfer_draft_tokens, 1));
    if (catOk('tuning.ninfer_mtp_attention_window')) a.push('--mtp-attention-window', num(v.ninfer_mtp_attention_window, 8));
  }
  if (catOk('tuning.ninfer_default_max_tokens')) a.push('--default-max-tokens', num(v.ninfer_default_max_tokens, table.max));
  if (catOk('tuning.ninfer_reasoning_effort')) a.push('--default-reasoning-effort', word(v.ninfer_reasoning_effort, 'none'));
  if (catOk('tuning.parallel')) a.push('--max-concurrency', ringActive ? 1 : parallel);
  if (catOk('tuning.ninfer_max_shared_prefixes')) a.push('--max-shared-prefixes', ringActive ? 0 : num(v.ninfer_max_shared_prefixes, 7));
  if (catOk('tuning.ninfer_presence_penalty')) a.push('--presence-penalty', word(v.ninfer_presence_penalty, '0'));
  if (catOk('tuning.ninfer_temperature')) a.push('--temperature', word(v.ninfer_temperature, '0.8'));
  if (catOk('tuning.ninfer_top_p')) a.push('--top-p', word(v.ninfer_top_p, '0.9'));
  if (catOk('tuning.ninfer_top_k')) a.push('--top-k', num(v.ninfer_top_k, 20));
  if (catOk('tuning.ninfer_min_p') && String(v.ninfer_min_p ?? '').trim() !== '') a.push('--min-p', word(v.ninfer_min_p, '0'));
  if (v.ninfer_greedy === 'on' && catOk('tuning.ninfer_greedy')) a.push('--greedy');
  if (v.ninfer_structured_output === 'on' && catOk('tuning.ninfer_structured_output')) a.push('--structured-output');
  if (on(v.ninfer_derive_session_keys, true) && catOk('tuning.ninfer_derive_session_keys')) a.push('--derive-session-keys');
  if (catOk('tuning.ninfer_context_cache_policy')) a.push('--context-cache-policy', word(v.ninfer_context_cache_policy, 'rolling'));
  const anchors = on(v.ninfer_auto_long_anchors, true);
  if (anchors && catOk('tuning.ninfer_auto_long_anchors')) {
    a.push('--auto-long-anchors');
    if (catOk('tuning.ninfer_long_anchor_spacing')) a.push('--long-anchor-spacing', num(v.ninfer_long_anchor_spacing, 0));
  }
  if (catOk('tuning.ninfer_thinking_budget')) a.push('--default-thinking-budget', num(v.ninfer_thinking_budget, 600));
  const visionOn = v.ninfer_vision !== 'off' && (v.ninfer_vision === 'on' || T.probe?.vision === true);
  if (visionOn && catOk('tuning.ninfer_vision')) {
    a.push('--vision');
    const residency = word(v.ninfer_vision_residency, preset === 'low_vram' ? 'overlay' : '');
    if (residency && catOk('tuning.ninfer_vision_residency')) a.push('--vision-residency', residency);
    if (String(v.ninfer_vision_max_merged ?? '').trim() && catOk('tuning.ninfer_vision_max_merged')) a.push('--vision-max-merged', num(v.ninfer_vision_max_merged, 1));
  }
  if (catOk('tuning.ninfer_media_cache_mib') && String(v.ninfer_media_cache_mib ?? '').trim() !== '') a.push('--media-cache-mib', num(v.ninfer_media_cache_mib, 0));
  if (String(v.ninfer_disk_kv_path ?? '').trim() && catOk('tuning.ninfer_disk_kv_path')) {
    a.push('--disk-kv-path', quote(v.ninfer_disk_kv_path));
    if (catOk('tuning.ninfer_disk_kv_gib') && String(v.ninfer_disk_kv_gib ?? '').trim() !== '') a.push('--disk-kv-gib', num(v.ninfer_disk_kv_gib, 1));
    if (v.ninfer_disk_kv_restore === 'on' && catOk('tuning.ninfer_disk_kv_restore')) a.push('--disk-kv-restore');
  }
  for (const x of extra) a.push(quote(x));
  const window = Math.max(1024, num(v.ninfer_kv_ring_window, numericKv != null ? numericKv : Math.min(ctx, 16384)));
  const retrieve = String(v.ninfer_kv_ring_retrieve ?? '').trim() === '' ? null : num(v.ninfer_kv_ring_retrieve, 0);
  const env = [...binding.env, ...ninferRingEnv(caps, ringActive, window, retrieve)];
  const windows = onWindows();
  return shellEnvPrefix(env, windows) + a.join(' ');
}

export function argv() {
  const v = T.vals, llama = T.engine === 'llama_cpp', f = T.entry;
  const name = f?.name || T.file || T.id.split('/').pop() || '';
  const extra = v.extra_args || [];
  const extraHas = (flags) => extra.some((x) => flags.some((f) => x === f || String(x).startsWith(`${f}=`)));
  // The last value of an option the person wrote, for the two numbers the preview's `-ub` depends on. The backend parses
  // the same words; an unreadable value is left to the plan's unknown estimate.
  const extraValue = (flags) => {
    let value = null;
    for (let i = 0; i < extra.length; i++) {
      const x = String(extra[i]);
      const f = flags.find((f) => x === f || x.startsWith(`${f}=`));
      if (!f) continue;
      value = x === f ? extra[i + 1] : x.slice(f.length + 1);
      if (value != null && String(value).startsWith('-')) value = null;
    }
    return value;
  };
  const quote = (x) => (/^[^\s"]+$/.test(String(x)) ? String(x) : `"${String(x).replace(/"/g, '\\"')}"`);
  const stem = (n) => String(n).replace(/\.gguf$/i, '').replace(/-\d{5}-of-\d{5}$/i, '');
  // An explicit extension (issue #279) is the length this start runs at, and the rope flags are the ones the engine
  // writes for it (`llama_cpp::build_args`): `--rope-scaling yarn --yarn-orig-ctx <stated> --rope-freq-scale <stated /
  // target>`. The person's own rope arguments decide the scaling instead and Plinth writes none of its own, so the
  // preview shows theirs (they are in the extra arguments below) and no second copy. A target that cannot be written
  // is refused by the plan, so no extension is shown for it. No other engine takes these flags.
  const y = llama ? yarnPreview(T.probe, v.yarn, v.extra_args) : { state: 'off' };
  // Basalt is started with a generated config file, not an argument line (`serve --config`), so the preview shows the
  // model entry Plinth writes — the word of the conversation cache precision in the engine's own spelling — and says that
  // it is the requested value. Basalt takes no rope flags, so the YaRN extension above is not part of it.
  if (T.engine === 'basalt') return basaltPreview(v.kv, catOk('tuning.cache_type'), v.ctx, v.parallel);
  if (T.engine === 'ninfer') return ninferPreview(v, name, extra, quote);
  const ctx = y.state === 'ok' || y.state === 'raw' ? y.target : v.ctx;
  if (!llama) {
    const a = [`${T.engine}.exe`, '--model', `"${name}"`, '--max-context', ctx];
    // PolyStrata has no `--device` argument: a start binds the chosen cards through CUDA_VISIBLE_DEVICES or
    // HIP_VISIBLE_DEVICES and lets the engine spread the model over what it sees (polystrata::device_plan). The note under
    // the preview says so; the line itself shows no flag this engine does not take.
    if (Array.isArray(v.devices) && v.devices.length && T.engine !== 'polystrata') a.push('--device', v.devices.join(','));
    const ownKv = extraHas(['--kv', '--cache-type-k']);
    // the engine's own word: PolyStrata writes `q8_0` where Strata writes `int8` (see js/kv.js)
    if (catOk('tuning.cache_type') && v.kv && !ownKv) a.push('--kv', engineKvWord(T.engine, v.kv));
    // the Strata GGUF route's switch Plinth has always passed: an empty control is Plinth's default (mapped), and off leaves the flag
    // out so the engine loads every expert into RAM (issue #377). A person's own copy in the extra arguments comes last and is the one
    // that runs, so the preview writes no second copy of it either. The `.strata` native route has no such flag.
    const ownMmap = extraHas(['--mmap-experts']);
    if (T.engine === 'strata' && !nativeStrata() && catOk('tuning.mmap_experts') && v.mmap_experts !== 'off' && !ownMmap) a.push('--mmap-experts');
    if (catOk('tuning.threads') && v.threads) a.push('--threads', v.threads);
    // the two values only a specialist start writes, in the numbers the person set (an empty value is Plinth's default)
    if (T.engine === 'polystrata') {
      if (v.vram_reserve_mib !== '' && v.vram_reserve_mib != null) a.push('--vram-reserve-mib', v.vram_reserve_mib);
      if (v.conversation_cache_mib !== '' && v.conversation_cache_mib != null) a.push('--conversation-cache-mib', v.conversation_cache_mib);
    }
    a.push('--host', '127.0.0.1', '--port', 18082);
    if (y.state === 'ok') a.push('--rope-scaling', 'yarn', '--yarn-orig-ctx', String(y.declared), '--rope-freq-scale', ropeFreqScale(y.declared, y.target));
    if (T.engine === 'polystrata' && v.drafting === 'off') a.push('--no-draft');
    for (const x of extra) a.push(quote(x));
    return a.join(' ');
  }
  // The order is `launch_spec_bound` + `build_args`: the identity and loopback first, then the launch settings, then
  // the card arguments and the person's own list.
  const alias = v.alias || stem(name);
  const a = ['llama-server.exe', '-m', `"${name}"`, '--host', '127.0.0.1', '--port', 18081, '--alias', quote(alias)];
  // The context is the last option in `extra::parse` that the preview did not drop with the others: `-c/--ctx-size` is
  // the person's when they name it, and `llama_cpp::extra::filter` removes Plinth's copy. Without this guard the command
  // carried `-c` with an empty value and then the person's `-c 4096`, which no start builds.
  if (!extraHas(['-c', '--ctx-size'])) a.push('-c', ctx);
  if (!extraHas(['-np', '--parallel'])) a.push('-np', String(v.parallel || 1));
  const presetBatch = T.preset === 'low_vram' ? 256 : 512;
  const presetUb = T.preset === 'low_vram' ? 128 : 256;
  const userBatch = Number(extraValue(['-b', '--batch-size']));
  const userUb = Number(extraValue(['-ub', '--ubatch-size']));
  const batch = String(v.batch || (userBatch > 0 ? userBatch : presetBatch));
  const ub = String(userUb > 0 ? userUb : Math.min(presetUb, Number(batch)));
  if (!extraHas(['-b', '--batch-size'])) a.push('-b', batch);
  if (!extraHas(['-ub', '--ubatch-size'])) a.push('-ub', ub);
  if (v.threads && !extraHas(['-t', '--threads'])) a.push('-t', v.threads);
  if (v.fa && !extraHas(['-fa', '--flash-attn'])) a.push('-fa', v.fa);
  if (catOk('tuning.cache_type') && v.kv) {
    if (!extraHas(['-ctk', '--cache-type-k'])) a.push('--cache-type-k', v.kv);
    if (!extraHas(['-ctv', '--cache-type-v'])) a.push('--cache-type-v', v.kv);
  }
  const userGpu = extraHas(['-ngl', '--gpu-layers', '--n-gpu-layers']);
  const userMoe = extraHas(['-cmoe', '--cpu-moe', '-ncmoe', '--n-cpu-moe']);
  if (v.devices === 'cpu') {
    if (!userGpu) a.push('-ngl', '0');
  } else {
    if (!userGpu) a.push('-ngl', cardOf(T.repo)?.moe && v.cpu_moe ? '99' : v.ngl);
    if (!userMoe && cardOf(T.repo)?.moe && v.cpu_moe) a.push('--cpu-moe');
  }
  if (v.embedding) a.push('--embedding');
  if (catOk('tuning.projector_on_cpu') && v.projector_on_cpu === 'on' && !extraHas(['--mmproj-offload', '--no-mmproj-offload'])) a.push('--no-mmproj-offload');
  // A saved draft model and the MTP blocks are the same decision as `build_args`: `Drafting::Off` writes neither. The
  // library row names the draft file; a saved draft id that is not in the row keeps its file name as the row does.
  if (v.drafting !== 'off') {
    const row = (S.library || []).find((l) => l.repo === T.repo && (l.files || []).some((x) => x.name === T.file));
    const wanted = T.keep?.draft_model;
    const draft = wanted
      ? ((S.library || []).flatMap((l) => l.files || []).find((x) => x.id === wanted) || { name: String(wanted).split('/').pop() })
      : row?.files?.find((x) => x.kind === 'draft' && /\.gguf$/i.test(x.name));
    const spec = [];
    if (draft) {
      a.push('-md', quote(draft.name));
      if (!extraHas(['-ngld', '--n-gpu-layers-draft', '--spec-draft-ngl', '--gpu-layers-draft'])) a.push('-ngld', v.devices === 'cpu' ? '0' : '99');
      spec.push(/mtp/i.test(draft.name) ? 'draft-mtp' : 'draft-simple');
    }
    if (T.keep?.mtp && !spec.includes('draft-mtp')) spec.push('draft-mtp');
    if (spec.length && !extraHas(['--spec-type'])) a.push('--spec-type', spec.join(','));
  }
  a.push('--no-webui');
  if (y.state === 'ok') a.push('--rope-scaling', 'yarn', '--yarn-orig-ctx', String(y.declared), '--rope-freq-scale', ropeFreqScale(y.declared, y.target));
  if (Array.isArray(v.devices) && v.devices.length && !extraHas(['-dev', '--device'])) a.push('--device', v.devices.join(','));
  for (const x of extra) a.push(quote(x));
  return a.join(' ');
}

/* ---------- rendering ---------- */

/**
 * The Strata GGUF route's run config "vision" section, as these values would write it (issue #377): the reader's device and the
 * most image tokens one picture may become, both the engine's own keys (`gpu`, `max_tokens`; the thread count stays Plinth's own
 * and is not a control). Nothing here turns pictures on: the section is written only when the model has its projector and the engine
 * folder its reader, and a missing file never starts one. An empty budget is Plinth's 300; 0 is the engine's no-limit word.
 */
function visionConfig() {
  if (T.engine !== 'strata' || nativeStrata()) return '';
  const gpu = T.vals?.vision_gpu === 'gpu' ? 'true' : 'false';
  const tokens = T.vals?.vision_max_tokens === '' || T.vals?.vision_max_tokens == null ? '300' : String(T.vals.vision_max_tokens);
  return `<p class="t-meta" id="params-vision-config">${esc(t('params.vision_config'))} <span class="mono">gpu ${gpu}, max_tokens ${tokens}</span></p><p class="t-meta">${esc(t('params.vision_config_why'))}</p>`;
}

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
        ${(dirty() || T.file_) && !rawBlocking().length ? `<button class="btn btn-outline sm" data-action="params-backup-replace">${t('params.backup_replace')}</button>` : ''}` : ''}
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
  const list = rawBlocking();
  if (!list.length) return '';
  return `<div class="notice caution" id="params-raw-conflict" role="alert" tabindex="-1">${ico('warning')}<div class="grow">
    <p class="t-item">${t('params.raw_conflict_title')}</p>
    <p class="t-meta">${t('params.raw_conflict_body')}</p>
    <ul class="items">${list.map((r) => `<li><span class="grow"><span class="t-item mono">${esc(r.flag)}</span><span class="t-meta">${esc(t(`params.field.${r.k}`))}</span></span><span class="chips"><button class="btn btn-ghost sm" data-action="params-raw-drop" data-k="${r.k}">${t('params.remove_raw')}</button>${r.owned ? '' : `<button class="btn btn-ghost sm" data-action="params-raw-use" data-k="${r.k}">${t('params.use_raw')}</button>`}</span></li>`).join('')}</ul>
  </div></div>`;
}

function rawPrecedenceHtml() {
  const list = rawConflicts().filter((r) => r.precedence);
  if (!list.length) return '';
  // A statement, not a question: their own flag is what the extra arguments' position makes effective, and the two
  // saved values stay what the file holds. Removing the flag is the one way back to the switch (no control is cleared).
  return `<div class="notice" id="params-raw-precedence" role="status" tabindex="-1">${ico('info')}<div class="grow">
    <p class="t-item">${t('params.raw_precedence_title')}</p>
    <ul class="items">${list.map((r) => `<li><span class="grow"><span class="t-item mono">${esc(r.flag)}</span><span class="t-meta">${esc(t(`params.field.${r.k}`))}</span></span><span class="chips"><button class="btn btn-ghost sm" data-action="params-raw-drop" data-k="${r.k}">${t('params.remove_raw')}</button></span></li>`).join('')}</ul>
    <p class="t-meta">${t('params.raw_precedence_body')}</p>
  </div></div>`;
}

function engineConflictHtml() {
  const k = engineConflict;
  if (!k) return '';
  const original = ENGINE_NAME[k.saved] || k.saved;
  const selected = ENGINE_NAME[k.selected] || k.selected;
  const pending = engineSwitchPending ? ' disabled aria-disabled="true"' : '';
  return `<div class="notice caution" id="params-engine-conflict" role="alert" tabindex="-1">${ico('warning')}<div class="grow">
    <p class="t-item">${th('params.engine_conflict_title', { original, selected })}</p>
    <p class="t-meta">${th('params.engine_conflict_body', { original, selected })}</p>
    ${T.path ? `<p class="t-meta mono">${esc(T.path)}</p>` : ''}
    <div class="chips">
      <button class="btn btn-outline sm" data-action="params-engine-keep"${pending}>${th('params.engine_conflict_keep', { original })}</button>
      <button class="btn btn-primary sm" data-action="params-engine-switch"${pending}>${th('params.engine_conflict_switch', { selected })}</button>
    </div>
  </div></div>`;
}

function engineSwitchHtml() {
  const n = engineSwitchNote;
  if (!n || !T.file_) return '';
  const original = ENGINE_NAME[n.from] || n.from;
  const selected = ENGINE_NAME[n.to] || n.to;
  const dropped = n.dropped.join('; ');
  return `<div class="notice" id="params-engine-switch-note" role="status" tabindex="-1">${ico('info')}<div class="grow">
    <p class="t-item">${th('params.engine_switch_title', { selected })}</p>
    <p class="t-meta">${th('params.engine_switch_body', { original, selected })}</p>
    ${dropped ? `<p class="t-meta" id="params-engine-dropped">${th('params.engine_switch_dropped', { original, dropped })}</p>` : ''}
    <div class="chips"><button class="btn btn-ghost sm" data-action="params-engine-back">${th('params.engine_switch_back', { original })}</button></div>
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
    + `<details class="more" id="params-advanced"${T.advOpen ? ' open' : ''}><summary class="t-meta">${t('params.group_advanced')}</summary><div class="param-grid">${advanced}${extra}</div></details>`;
}

// The library is read once, in the background (issue #137): a read from inside `render` answers with a `refresh`
// notification, which draws this page again — an endless loop while the library is empty (issue #219).
let libAsked = 0;

export async function render() {
  pendingUpdate = false;
  stopRefresh();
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
  const selectedNow = selectedEngineFor(id);
  const selectionNow = selectionToken(selectedNow);
  if (T.id !== id || T.loadedFor !== id || loadedSelection !== selectionNow) { T.id = id; await load(); }
  if (T.reading || T.id !== id) return;
  if (engineConflict) {
    const k = engineConflict;
    const original = ENGINE_NAME[k.saved] || k.saved;
    const selected = ENGINE_NAME[k.selected] || k.selected;
    el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${esc(elName())} · ${esc(T.entry?.quant || '')} · ${esc(original)} → ${esc(selected)}</p>
      <h1 class="t-display" id="h-params" tabindex="-1">${t('params.title')}</h1></div>
    <div class="chips">${link ? `<button class="btn btn-ghost sm" data-action="goto" data-to="models/downloaded">${t('params.back_models')}</button>` : `<button class="btn btn-ghost sm" data-action="goto" data-to="prepare">${t('prepare.back_to_confirmation')}</button>`}<span class="badge sand" id="params-dirty">${t('params.badge_conflict')}</span></div>
  </div>
  <p class="t-meta">${t('params.intro')}</p>
  ${engineConflictHtml()}`;
    applyVars(el());
    return;
  }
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
  const fitBuild = previewBuild();
  const rep = fitNow(T.id, { engine: T.engine, context: v.ctx, tuning: tuningOf(v), extra_args: [...(v.extra_args || [])], ...(fitBuild ? { build: fitBuild } : {}) });
  const fv = fitText(rep), exr = extraRows(rep);
  const rc = rawBlocking(), conflicted = !!(T.problem || T.conflict), blocked = conflicted || rc.length > 0 || !!engineSwitchPending;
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
  // The advanced controls fold is independent of the launch-file fold: an invalid extra-args commit redraws the page
  // with the restored list and its error, and closing the fold under it would hide both the sentence and the field.
  const domAdv = $('#params-advanced');
  T.advOpen = domAdv ? !!domAdv.open : !!T.advOpen;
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
  const instBtn = live || busy ? `<button class="btn btn-ghost" data-action="goto" data-to="workspace">${ico('terminal', true)}${t('params.go_to_studio')}</button>` : '';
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
  ${engineSwitchHtml()}
  ${conflictHtml()}
  ${rawConflictHtml()}
  ${rawPrecedenceHtml()}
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
        <button class="btn btn-ghost sm" data-action="params-reset" ${exists && !conflicted && !engineSwitchPending ? '' : 'aria-disabled="true"'}>${ico('reset', true)}${t('params.reset')}</button></div>
        <p class="t-meta">${t('params.file_note')}</p>
      </section>
      <section class="card" aria-labelledby="h-cmd">
        <header><h2 class="t-card" id="h-cmd">${t('tuning.launch_command')}</h2>${copyCommandDisabled() ? '' : `<button class="btn btn-pebble sm" data-action="params-copy">${ico('copy', true)}<span>${t('common.copy')}</span></button>`}</header>
        <pre class="code" tabindex="0" aria-label="${ta('tuning.launch_command')}">${esc(argv())}</pre>
        <p class="t-meta pin-end">${t('params.command_note')}</p>
        ${copyCommandDisabled() ? `<p class="t-meta" id="params-cmd-shell">${t('params.ninfer_command_shell')}</p>` : ''}
        ${T.engine === 'polystrata' ? `<p class="t-meta" id="params-cards-note">${t('params.polystrata_cards_note')}</p>` : ''}
        ${visionConfig()}
        ${fv ? `<p class="t-meta" id="est-engine">${ico(fv.confirmed ? 'success' : 'warning', true)}${th('tuning.engines_own_verdict', { text: fv.text })}${fv.estimated ? t('common.estimate') : ''}</p>${rawDetails('est-raw', fv.raw)}` : ''}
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
  pendingUpdate = false;
  stopRefresh();
  refresh.t = afterPress(120, () => {
    // a draft is never replaced: the box that holds it redraws the page when it commits
    if (hasDraft(el())) return;
    const y = $('#main').scrollTop, id = document.activeElement?.id;
    const q = $('#params-q')?.value ?? T.q;
    T.q = q;
    render().then(() => {
      const search = $('#params-q');
      if (search && document.activeElement?.id !== 'params-q') search.value = q;
      $('#main').scrollTop = y;
      if (id && id !== 'params-q') $('#' + id)?.focus();
    });
  });
}
/** A redraw that is still waiting has nothing left to do once another one starts. */
function stopRefresh() { refresh.t?.cancel(); refresh.t = null; }

/** The unsaved-changes badge and the Save/Revert buttons follow a draft, without redrawing the page under the box. */
function syncPending() {
  const root = el();
  if (!root || T.problem || T.conflict || engineConflict || engineSwitchPending) return;
  const d = dirty(), raw = rawBlocking().length > 0, save = root.querySelector('#params-save'), badge = root.querySelector('#params-dirty');
  if (badge) {
    badge.className = `badge ${raw ? 'sand' : d ? 'sand' : 'sage'}`;
    badge.textContent = raw ? t('params.badge_raw_conflict') : d ? t('tuning.unsaved_changes') : t('common.saved');
  }
  if (save) { if (!raw && d && !T.busy) save.removeAttribute('aria-disabled'); else save.setAttribute('aria-disabled', 'true'); }
  const revert = root.querySelector('[data-action="params-revert"]');
  if (revert) { if (d && !T.busy) revert.removeAttribute('aria-disabled'); else revert.setAttribute('aria-disabled', 'true'); }
}

/**
 * Every number box commits, once: the text is judged by the rule the save itself uses, the last legal value is what
 * the file will hold and the box shows, and text that is not a legal value is not committed at all. A draft of another
 * model is dropped, never carried over. Returns what changed, so the caller redraws once.
 */
function commitNumbers() {
  const root = el(), token = modelToken();
  let changed = false, dropped = false;
  for (const box of root?.querySelectorAll('input[data-draft]') || []) {
    const k = box.dataset.p;
    if (!isDraft(box, token)) { clearDraft(box); dropped = true; continue; }
    const r = parseDraft(box.value, k);
    clearDraft(box);
    if (!r.ok) { box.value = String(T.vals[k] ?? ''); continue; }
    // a value that did not change is not written again, and does not count as a control the person moved
    const before = T.vals[k];
    if (!sameValue(before, r.value)) { T.vals[k] = r.value; if (k) T.touched.add(k); changed = true; }
    const shown = String(T.vals[k] ?? '');
    if (box.value !== shown) box.value = shown;
  }
  syncPending();
  return { changed, dropped };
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
  T.extraErr = msg || '';
  const e = $('#extra-err');
  if (!e) return;
  e.hidden = !msg;
  e.textContent = msg || '';
}
function onExtra(box, commit = false) {
  const r = parseExtraArgs(box.value);
  if (r.error) {
    showExtraErr(extraMsg(r));
    if (commit) {
      box.value = formatExtraArgs(T.vals.extra_args);
      // The restored last-good list may carry raw flags whose conflict notice was never drawn; refresh the preview/fit
      // and keep the refusal sentence in T.extraErr so the redraw shows it beside the restored field.
      refresh();
    }
    return;
  }
  showExtraErr('');
  T.vals.extra_args = r.args;
  // Typing keeps the box: a full redraw replaces it, closes the advanced fold, drops the caret/selection and can
  // land inside an input method's composition. The values and the unsaved marks follow each valid edit; the redraw
  // (command preview, fit, conflict notice) waits for the box to be left or an explicit action.
  if (!commit) { syncPending(); return; }
  box.value = box.value.trim() ? box.value : formatExtraArgs(r.args);
  refresh();
}
/**
 * A save, a start or a profile that finds an open conflict stops and says so on the page: the conflict's own controls
 * are drawn, what the person typed stays in the boxes, and nothing is written or started until it is resolved.
 */
async function refuse(b) {
  const typed = el()?.querySelector('#p-extra_args')?.value ?? null;
  await render();
  const box = el()?.querySelector('#p-extra_args');
  if (box && typed != null && !parseExtraArgs(typed).error) box.value = typed;
  const n = el()?.querySelector('#params-engine-conflict') || el()?.querySelector('#params-raw-conflict') || el()?.querySelector('#params-problem') || el()?.querySelector('#params-conflict');
  if (n) { n.scrollIntoView?.({ block: 'center' }); n.focus?.(); }
  if (b) bad(b);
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
  async 'params-engine-keep'() {
    const c = engineConflict;
    if (!c || T.reading || engineSwitchPending) return;
    commitNumbers(); stopRefresh();
    const model = T.id, oldFile = T.file_, generation = stateGeneration;
    const pending = engineSwitchPending = { model, generation };
    T.engine = c.saved;
    engineConflict = null;
    engineSwitchNote = null;
    T.vals = fromFile(T.file_);
    T.preset = T.file_?.preset || 'balanced';
    T.vals.alias = T.file_?.alias || '';
    T.vals.embedding = !!T.file_?.embedding;
    T.saved = snapshot();
    await loadCatalog();
    if (T.id !== model || T.file_ !== oldFile || T.reading || stateGeneration !== generation) {
      if (engineSwitchPending === pending) engineSwitchPending = null;
      return;
    }
    engineSwitchPending = null;
    await render();
  },
  async 'params-engine-switch'() {
    const c = engineConflict;
    if (!c || T.reading || engineSwitchPending) return;
    commitNumbers(); stopRefresh();
    const model = T.id, oldFile = T.file_, generation = stateGeneration;
    const pending = engineSwitchPending = { model, generation };
    T.engine = c.selected;
    await loadCatalog();
    if (T.id !== model || T.file_ !== oldFile || T.reading || stateGeneration !== generation) {
      if (engineSwitchPending === pending) engineSwitchPending = null;
      return;
    }
    engineSwitchPending = null;
    engineConflict = null;
    buildSwitchDraft(oldFile, c.saved, c.selected);
    await render();
  },
  async 'params-engine-back'() {
    const n = engineSwitchNote;
    if (!n || T.reading || engineSwitchPending) return;
    commitNumbers(); stopRefresh();
    const model = T.id, oldFile = T.file_, generation = stateGeneration;
    const pending = engineSwitchPending = { model, generation };
    const selectedEngine = selectedEngineFor(T.id);
    engineConflict = selectedEngine && selectedEngine !== n.from ? { saved: n.from, selected: selectedEngine } : null;
    engineSwitchNote = null;
    T.engine = n.from;
    T.vals = fromFile(T.file_);
    T.preset = T.file_?.preset || 'balanced';
    T.vals.alias = T.file_?.alias || '';
    T.vals.embedding = !!T.file_?.embedding;
    T.saved = snapshot();
    await loadCatalog();
    if (T.id !== model || T.file_ !== oldFile || T.reading || stateGeneration !== generation) {
      if (engineSwitchPending === pending) engineSwitchPending = null;
      return;
    }
    engineSwitchPending = null;
    engineConflict = selectedEngine && selectedEngine !== n.from ? { saved: n.from, selected: selectedEngine } : null;
    await render();
  },
  async 'params-save'(b) {
    commitNumbers(); stopRefresh();
    if (!extraOk(b)) return;
    if (engineConflict || engineSwitchPending || rawBlocking().length || T.conflict || T.problem) return refuse(b);
    const ok = await save();
    if (ok) { T.err = ''; render(); } else if (T.conflict) render(); else { bad(b); render(); }
  },
  async 'params-save-start'(b) {
    commitNumbers(); stopRefresh();
    if (!extraOk(b)) return;
    // an open conflict is never a silent stop: the page shows its own controls and nothing is started
    if (engineConflict || engineSwitchPending || rawBlocking().length || T.conflict || T.problem) return refuse(b);
    // Never a start while the engine holds a model: this one's own would be a second start, another model's would stop
    // it first (there is no silent switch from a parameter page).
    if (liveState()) { const i = instOf(); T.err = t('params.start_over_running', { port: Number(i?.port) || 0 }); bad(b); return render(); }
    const busy = otherLive();
    if (busy) { T.err = t('params.start_over_other', { model: otherName(busy), port: Number(busy.port) || 0 }); bad(b); return render(); }
    if (!(await save())) { bad(b); return render(); }
    const selectedBuild = previewBuild() || currentSelectionBuild() || null;
    try { await api.start(T.repo, T.file, T.engine, null, null, rowFor(T.id)?.revision, T.id, selectedBuild); go('workspace'); } catch (e) { T.err = e.message; bad(b, e.message); render(); }
  },
  async 'params-save-profile'(b) {
    commitNumbers(); stopRefresh();
    if (engineConflict || engineSwitchPending || rawBlocking().length || T.conflict || T.problem) return refuse(b);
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
    if (T.reading || T.busy || engineSwitchPending) return;
    const model = T.id, oldFile = T.file_, beforeGeneration = stateGeneration;
    const ok = await confirmDialog({ title: t('params.revert_title'), body: `<p>${t('params.revert_body')}</p>`, ok: t('params.revert') });
    if (!ok || model !== T.id || T.file_ !== oldFile || T.reading || T.busy || engineSwitchPending || stateGeneration !== beforeGeneration) return;
    for (const box of el()?.querySelectorAll('input[data-draft]') || []) clearDraft(box);
    const oldEngine = T.engine;
    const fileEngine = T.file_?.engine || T.engine;
    const generation = stateGeneration;
    const pending = engineSwitchPending = { model, generation };
    const selected = selectedEngineFor(T.id);
    const nextConflict = T.file_?.engine && selected && T.file_.engine !== selected ? { saved: T.file_.engine, selected } : null;
    engineConflict = nextConflict;
    engineSwitchNote = null;
    T.engine = fileEngine;
    T.vals = fromFile(T.file_);
    T.preset = T.file_?.preset || 'balanced';
    T.vals.alias = T.file_?.alias || '';
    T.vals.embedding = !!T.file_?.embedding;
    T.err = ''; T.conflict = null; T.extraErr = '';
    T.saved = snapshot();
    if (oldEngine !== T.engine) await loadCatalog();
    if (T.id !== model || T.file_ !== oldFile || T.reading || stateGeneration !== generation) {
      if (engineSwitchPending === pending) engineSwitchPending = null;
      return;
    }
    engineSwitchPending = null;
    loadedSelection = selectionToken(selected);
    engineConflict = nextConflict;
    await render();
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
    if (T.problem || T.reading || T.busy || engineConflict || engineSwitchPending) return;
    const model = T.id, expected = T.fingerprint;
    const ok = await confirmDialog({ title: t('params.reset_title'), body: `<p>${t('params.reset_body')}</p>`, ok: t('params.reset'), danger: true });
    if (!ok || model !== T.id || T.reading || T.busy || engineConflict || engineSwitchPending) return;
    try {
      await ask('POST', '/models/params/reset', { model, expected });
      if (model !== T.id) return;
      toast(t('params.reset_done'), 'reset');
      await load();
      if (model !== T.id) return;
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
    commitNumbers(); stopRefresh();
    if (!extraOk(b)) return;
    if (engineConflict || engineSwitchPending || rawBlocking().length) return refuse(b);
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
    const n = $('#params-engine-conflict') || $('#params-problem') || $('#params-conflict') || $('#params-raw-conflict');
    if (!n) return;
    n.scrollIntoView({ block: 'center' });
    if (typeof n.focus === 'function') n.focus();
  },
  'params-raw-drop'(b) { commitNumbers(); stopRefresh(); dropRaw(b.dataset.k); T.err = ''; showExtraErr(''); render(); },
  'params-raw-use'(b) { commitNumbers(); stopRefresh(); useRaw(b.dataset.k); T.err = ''; showExtraErr(''); render(); },
  'params-copy'(b) { if (copyCommandDisabled()) return; if (commitNumbers().changed) refresh(); copyButton(b, argv()); },
};

/* ---------- input and change ---------- */
export function onInput(e) {
  const box = e.target;
  if (box.id === 'params-q') { T.q = box.value; applyFilter(); return; }
  if (!T.vals || !el().contains(box)) return;
  // a typed number is marked as moved when it commits (js/numinput.js), not while it is still a draft
  if (box.dataset?.p && !isTypedNumber(box)) T.touched.add(box.dataset.p);
  if (box.id === 'p-preset') {
    T.preset = box.value;
    // With no length of its own, a Basalt page shows (and its config would use) the default of the preset it just picked:
    // its own default follows the preset, so the field follows it here; a length the person set stays theirs.
    if ((T.engine === 'basalt' || T.engine === 'ninfer') && !T.touched.has('ctx') && T.keep.ctx == null) T.vals.ctx = defaultsCtx();
    return render();
  }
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
  // A number being typed is a draft (js/numinput.js): the box keeps its text, the unsaved marks follow it, and
  // nothing is redrawn, re-estimated or asked of the engine until the box is left.
  if (isTypedNumber(box)) { markDraft(box, modelToken()); syncPending(); return; }
  if (box.id === 'p-extra_args') { onExtra(box); return; }
  if (box.id === 'ctx-num') {
    // The field takes the exact number that is typed; the slider's steps are the slider's own. While the number is
    // being typed, only a value the field can hold as it stands is applied (a rebuild would clamp "2" on the way to
    // "262144"), and the commit on change settles the rest.
    const n = ctxExact(box.value, ctxCeiling(), ctxFloor());
    if (n == null || String(n) !== box.value.trim()) return;
    T.vals.ctx = n; setCtx(n);
    return;
  }
  if (k === 'ctx') {
    const n = ctxClamp(box.value, ctxCeiling(), ctxFloor());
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
  if (box.id !== 'ctx-num') {
    if (isTypedNumber(box) && commitNumbers().changed) refresh();
    return;
  }
  const next = ctxCommitExact(box.value, ctxCeiling(), T.vals.ctx, ctxFloor());
  T.vals.ctx = next;
  setCtx(next);
  refresh();
}

/** Enter commits the box it is in (a browser fires `change` on Enter only inside a form). */
export function onKey(e) {
  const box = e.target;
  if (e.key !== 'Enter' || !el().contains(box)) return;
  // Enter that picks an input method's candidate is not a commit (js/compose.js)
  if (imeKeystroke(e)) return;
  if (box.id === 'p-extra_args') {
    e.preventDefault?.();
    const r = parseExtraArgs(box.value);
    if (r.error) {
      // Keep the invalid text until the browser's own Enter change event (if any) or the redraw restores the last good
      // list, so that change event cannot turn the restored text into a valid commit and clear the refusal sentence.
      showExtraErr(extraMsg(r));
      refresh();
      return;
    }
    onExtra(box, true);
    return;
  }
  if (!isTypedNumber(box)) return;
  if (commitNumbers().changed) refresh();
}

export function update(what) {
  // A box someone is typing in is never replaced: the draft would be lost, and so would the click under the pointer.
  // The redraw the draft's own commit asks for brings everything up to date.
  if (hasDraft(el())) return;
  if (document.activeElement?.id === 'p-extra_args' && el().contains(document.activeElement)) { pendingUpdate = true; return; }
  if (what === 'hub') {
    const a = document.activeElement;
    if (a && /^p-|^ctx-num$|^params-/.test(a.id) && el().contains(a)) return;
    render();
  } else if (what === 'instance' || what === 'current' || what === 'refresh' || what === 'library') render();
}
