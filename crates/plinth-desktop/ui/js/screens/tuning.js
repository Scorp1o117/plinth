// Parameters: launch options for the current model and engine, in plain words, with the command line shown.
import { $, esc, ico, toast, bad, go, gb, hint, applyVars, copyButton, errorBlock, confirmDialog, ENGINE_NAME } from '../util.js';
import { CTX_MIN, CTX_STEP, ctxMax, ctxClamp, ctxExact, ctxCommitExact, ctxFacts } from '../ctxlen.js';
import { parseExtraArgs, formatExtraArgs } from '../extraargs.js';
import { isTypedNumber, parseDraft, sameValue, markDraft, isDraft, clearDraft, hasDraft, watchPointer, watchFocusOut, afterPress } from '../numinput.js';
import { imeKeystroke } from '../compose.js';
import { S, cardOf, fileOf, setCurrent, instanceBusy, notify, currentSavePending, currentSavingMessage, sameSelection, buildKeyOf } from '../store.js';
import { H, ask, fitText, rawDetails, PRESET_NAME, ENGINE_LABEL, exactIdOf, fitNow, extraRows, ensureModels, ensureMeta, saveProfile, deleteProfile, setDefaultProfile, profileText, profileNameProblem } from '../hub.js';
import { kvOptions as kvOptionsOf, basaltPreview, kvmemPreview, engineKvWord, kvSpec, notesHtml, kvAccepted, kvAcceptedOptions, kvBytes, rawKv } from '../kv.js';
import { api } from '../api.js';
import { t, th, ta, raw } from '../i18n.js';

const el = () => $('[data-view=tuning]');
const T = { repo: '', vals: null, saved: '', probe: null, catalog: [], catFor: '', extraErr: '' };
/** A store update that arrived while the extra-arguments box had focus; replayed when the box is left. */
let pendingUpdate = false;
// The conversation-memory formats this surface offers come from the catalog (`GET /params/catalog`, the one judge the
// plans and the launch use) through the mapping it shares with the Parameters page (js/kv.js), so the two screens can
// never offer a different precision. An older management API that answers no catalog gets the same adapter list of
// 0.1.9 that mapping falls back to.

// Every tuning value the person did not choose is '' : an empty value is "Plinth's default", worked out for this PC and this
// engine at launch. The four controls used to show fixed numbers from the audit (f16, Flash Attention on, batch 512, 8
// threads) that were saved and never passed; now they are passed, and the empty option keeps Plinth's own choice (row 84).
const defaults = (c, f) => ({ ctx: f.verdict.ctx, ngl: f.verdict.gpu_layers ?? 99, cpu_moe: !!f.verdict.cpu_moe, kv: '', fa: '', batch: '', threads: '', parallel: '', vram_reserve_mib: '', ram_keep_gib: '', pool_workers: '', prefill: '', conversation_cache_mib: '', projector_on_cpu: '', drafting: '', devices: '', extra_args: [] });

// Which graphics cards: '' is `auto` (every card that suits the engine, so two cards are both used), 'cpu' keeps the launch off
// every card, and an array of card numbers is a choice of exactly those. A saved profile may keep the array (the backend reads it
// the same way); the screen shows it as "chosen" with the matching boxes ticked.
const deviceMode = (v) => (Array.isArray(v) ? 'chosen' : v === 'cpu' ? 'cpu' : '');
// The cards this PC has, in the order the launch names them (`engine_index`, the same number `--devices` takes). A virtual
// display adapter is not one an engine can run on, so the backend leaves it out of that list and it has no number here.
const cardsOf = () => (S.hw?.gpus || []).map((g, i) => ({ ...g, n: Number.isInteger(g.engine_index) ? g.engine_index : i })).filter((g) => Number.isInteger(g.engine_index)).sort((a, b) => a.n - b.n);
const chosenOf = (v) => (Array.isArray(v) ? v : []);
// The video memory this start really has: the engine's own answer (its effective card set, `report.gpus`), never a sum of cards
// that may stay idle. `null` when the engine picks its own cards and Plinth cannot tell — the page then says so instead of drawing
// a meter against a figure nobody confirmed. Before the first answer arrives, the chosen cards' total stands in, so the meter is
// drawn while the check runs and is corrected by the answer.
const vramTotalGb = (v, rep) => {
  const g = rep?.gpus;
  if (g && g.memory_known && g.total_mib != null) return Math.max(0.1, g.total_mib / 1024);
  if (g && !g.memory_known) return null;
  const all = cardsOf(), picks = chosenOf(v).length ? all.filter((g) => chosenOf(v).includes(g.n)) : all;
  const t = (picks.length ? picks : all).reduce((a, g) => a + (Number(g.vram_gb) || 0), 0);
  return t || 16;
};

// Which of the four controls each engine really has (plinth-engines' Tuning::supported): a control an engine has no option for
// is shown disabled with the reason, never as a switch that does nothing.
const TUNING_OF = {
  llama_cpp: { kv: true, fa: true, batch: true, threads: true, parallel: true, projector_on_cpu: true, drafting: true, devices: true },
  strata: { kv: true, vram_reserve_mib: true, ram_keep_gib: true, pool_workers: true, prefill: true, conversation_cache_mib: true, devices: true },
  polystrata: { kv: true, threads: true, vram_reserve_mib: true, conversation_cache_mib: true, drafting: true, devices: true },
  // Basalt reads the conversation cache precision from the model entry's `kv` key of the config Plinth generates
  // (issue #279), so it is a control here too — this surface is the one a selection lands on before it has a library id.
  basalt: { kv: true, devices: true },
  kvmem: { kv: true, vram_reserve_mib: true, prefill: true, devices: true },
};

/**
 * The catalog of the engine this selection would start (`GET /params/catalog`, the same endpoint the Parameters page
 * reads). No model id: a selection on this surface has no library id yet, so there is nothing to read about a launch and
 * the endpoint answers the engine's own list. An older management API that has no such route leaves the shared fallback
 * list standing; the screen never waits on it.
 */
let catSeq = 0;
async function ensureCatalog() {
  const engine = S.current?.engine || '';
  if (!engine || T.catFor === engine) return;
  const token = ++catSeq;
  let list = [];
  try { list = (await ask('GET', '/params/catalog', null, `engine=${encodeURIComponent(engine)}&native=false`))?.params || []; }
  catch { list = []; }
  if (token !== catSeq) return;
  T.catalog = list;
  T.catFor = engine;
}

async function ensure() {
  const cur = S.current, c = cur && cardOf(cur.repo);
  if (!c) return false;
  if (T.repo !== `${cur.repo}|${cur.file}`) {
    T.repo = `${cur.repo}|${cur.file}`;
    const f = fileOf(c, cur.file);
    // The revision of the model being tuned is part of the ask: a pinned commit is never answered from `main` (issue #279).
    T.probe = await api.probe(cur.repo, cur.revision || null, null, cur.file || null).catch(() => null);
    T.vals = { ...defaults(c, f), ...(S.settings?.presets?.[cur.repo]?.[cur.file] || {}) };
    // "off" is a real choice now (it passes --no-draft), so it is shown as itself; an empty control is Plinth's default, which is
    // auto: the engine uses the model's own MTP when the file has it (issue #135)
    // A saved context is kept as it was saved: the slider cannot show a length that is not one of its steps, and snapping
    // it here would rewrite a number nobody touched (issue #279 review). A saved value above what this model states is
    // bounded by the control's own ceiling when the person moves it.
    T.saved = JSON.stringify(T.vals);
    T.extraErr = '';
  }
  return true;
}

function estimate(c, f, rep, engine = S.current?.engine) {
  const v = T.vals, p = T.probe, total = vramTotalGb(v, rep);
  const frac = c.moe && v.cpu_moe ? 0.18 : Math.min(1, v.ngl / (p?.layers || 48));
  // The context the launch really runs at: the person's own `-c/--ctx-size` (last spelling wins, `=` accepted), else
  // the control. The backend's `resolve_parts` reads the same word; without it the card described a launch that would
  // not happen.
  let rawCtx = null;
  const args = (v.extra_args || []).map(String);
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '-c' || a === '--ctx-size') rawCtx = args[i + 1];
    else if (a.startsWith('--ctx-size=')) rawCtx = a.slice('--ctx-size='.length);
  }
  const n = Number(rawCtx);
  const ctx = rawCtx != null && Number.isFinite(n) && n > 0 ? n : v.ctx;
  // The cache word the launch really uses: the person's own last raw word, else the control. A word the engine does not
  // take, or one Plinth cannot size, has no figure: the card says unknown instead of inventing an f16 cache. An empty
  // control is Plinth's own default, for which f16 stays the conservative upper bound it always was.
  const raw = rawKv(args);
  // The word the launch really uses: a raw flag's own value, else the control. A raw flag with no value is not sizeable
  // (the engine would refuse it); an empty control is Plinth's default and keeps the conservative f16 upper bound.
  const size = (rawWord, control) => {
    const word = rawWord != null ? rawWord : control;
    if (word == null || word === '') return rawWord != null ? null : 2;
    return kvBytes(word);
  };
  const accepted = kvAccepted(engine, v.kv);
  let bytes;
  if (engine === 'llama_cpp') {
    const kb = size(raw.k, v.kv), vb = size(raw.v, v.kv);
    bytes = accepted && kb != null && vb != null ? Math.max(kb, vb) : null;
  } else {
    bytes = accepted ? size(raw.kv, v.kv) : null;
  }
  const unknown = bytes == null;
  const kv = unknown || !p ? (unknown ? null : 1) : 2 * p.layers * ctx * p.kv_heads * p.head_dim * bytes / 1e9;
  const w = f.size_gb * (f.verdict.verified && f.quant === 'q4-lite' ? 0.8 : frac);
  return { w, kv, other: 0.9, total, used: w + (kv ?? 0) + 0.9, unknown };
}

export function argv() {
  const cur = S.current, c = cardOf(cur.repo), f = fileOf(c, cur.file), v = T.vals;
  // Basalt is started with a generated config file (`serve --config`), never with an argument line, so the preview shows
  // the model entry Plinth writes — the precision in the engine's own spelling — instead of a command Basalt does not take.
  if (cur.engine === 'basalt') return basaltPreview(v.kv, !!(TUNING_OF.basalt || {}).kv);
  if (cur.engine === 'kvmem') return kvmemPreview(f.name, { ...v, ctx: v.ctx }, v.extra_args || []);
  const llama = cur.engine === 'llama_cpp', sup = TUNING_OF[cur.engine] || {};
  // A raw option the person wrote is the one that runs; the backend drops Plinth's copy of the same canonical option
  // (`llama_cpp::extra::filter`), so the preview must not print a second answer beside it. `-c` is the one the audit's
  // row 84 and issue #362 found doubling here.
  const extraHas = (flags) => (v.extra_args || []).some((x) => flags.some((f) => x === f || String(x).startsWith(`${f}=`)));
  // Only what is set is shown: an empty value is Plinth's default and adds no flag (the audit's row 84).
  const a = llama ? ['llama-server.exe', '-m', `"${f.name}"`] : [`${cur.engine}.exe`, '--model', `"${f.name}"`, '--max-context', v.ctx];
  if (llama && !extraHas(['-c', '--ctx-size'])) a.push('-c', v.ctx);
  if (llama) {
    if (v.devices === 'cpu') a.push('-ngl', '0');
    else if (c.moe && v.cpu_moe) a.push('--cpu-moe');
    else a.push('-ngl', v.ngl);
  }
  // a chosen set of cards is the one argument both routes can be shown with (`--device 0,1`; the Strata GGUF route writes its own
  // split flags at the start, from what the build's --help documents). PolyStrata has no `--device` at all: its start binds the
  // cards with CUDA_VISIBLE_DEVICES/HIP_VISIBLE_DEVICES and lets the engine spread over what it sees, and the note says so.
  if (Array.isArray(v.devices) && v.devices.length && cur.engine !== 'polystrata') a.push('--device', v.devices.join(','));
  // a `--kv` in the person's own extra arguments is the one that runs (the backend writes no second copy of its own), so the preview
  // shows theirs and not Plinth's
  const ownKv = extraHas(['--kv']);
  // the engine's own word: PolyStrata writes `q8_0` where Strata writes `int8` (see js/kv.js)
  if (sup.kv && v.kv) {
    if (llama) {
      if (!extraHas(['-ctk', '--cache-type-k'])) a.push('--cache-type-k', v.kv);
      if (!extraHas(['-ctv', '--cache-type-v'])) a.push('--cache-type-v', v.kv);
    } else if (!ownKv) a.push('--kv', engineKvWord(cur.engine, v.kv));
  }
  if (llama && sup.fa && v.fa) a.push('-fa', v.fa);
  if (llama && sup.batch && v.batch) a.push('-b', v.batch, '-ub', Math.min(256, Number(v.batch)));
  // the projector's own choice: `--no-mmproj-offload` alone, never `-ngl 0`, so the model can stay on the card
  if (llama && sup.projector_on_cpu && v.projector_on_cpu === 'on') a.push('--no-mmproj-offload');
  if (sup.threads && v.threads) a.push(llama ? '-t' : '--threads', v.threads);
  // the two values only a specialist start writes, in the numbers the person set (an empty value is Plinth's default)
  if (cur.engine === 'polystrata') {
    if (v.vram_reserve_mib !== '' && v.vram_reserve_mib != null) a.push('--vram-reserve-mib', v.vram_reserve_mib);
    if (v.conversation_cache_mib !== '' && v.conversation_cache_mib != null) a.push('--conversation-cache-mib', v.conversation_cache_mib);
  }
  a.push('--host', '127.0.0.1', '--port', llama ? 18081 : 18082);
  // PolyStrata's speculative decoding (issue #135): Plinth adds no argument for auto (the default, and the engine's own behaviour), and
  // the MTP draft vocabulary and its 4-bit draft head only when MTP was asked for and the control folder ships data/draft_vocab.bin (the
  // engines list names the file it found). Only an explicit off passes --no-draft.
  const vocab = cur.engine === 'polystrata' && v.drafting === 'mtp' ? (S.engines || []).find((e) => e.id === 'polystrata')?.draft_vocab : null;
  if (vocab) a.push('--draft-vocab-file', `"${vocab}"`, '--draft-head-q4');
  // llama.cpp pairs the MTP draft layer of the model's own folder in Auto (issue #163): the preview shows the file the
  // library row lists as the draft, and Off shows nothing. The backend makes the same choice at the start.
  if (llama && sup.drafting && v.drafting !== 'off') {
    const row = S.library.find((l) => l.repo === cur.repo && (l.files || []).some((f) => f.name === cur.file));
    const draft = row?.files.find((f) => f.kind === 'draft' && /\.gguf$/i.test(f.name));
    if (draft) a.push('-md', `"${draft.name}"`, '--spec-type', 'draft-mtp');
  }
  // the person's own extra arguments, last and verbatim (one argv element each; the backend checks them again at the start)
  for (const x of v.extra_args || []) a.push(/^[^\s"]+$/.test(String(x)) ? String(x) : `"${String(x).replace(/"/g, '\\"')}"`);
  if (cur.engine === 'polystrata' && v.drafting === 'off') a.push('--no-draft');
  return a.join(' ');
}

const dirty = () => JSON.stringify(T.vals) !== T.saved || hasDraft(el());
const locked = () => instanceBusy();
/** The model a draft belongs to: a draft of one model is never committed into another's values. */
const modelToken = () => `${S.current?.repo}|${S.current?.file}`;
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

/* ---------- saved launch profiles ---------- */
// A profile is a named set of launch options kept in the model's own folder (plinth.model.json): engine, preset, context
// length, layers on the GPU, experts in RAM. The sliders below still edit the options of the file; "Save the current options as a new profile" turns the
// current ones into a profile, and a profile can start the model by itself. One profile can be the default: the Start button on
// the workspace, a model loaded from another device and auto-load all use it.
const P = { editing: '', err: '', errAt: '', name: '', preset: 'balanced', busy: false };

// The identity a start of this selection really reads (hub.js `exactIdOf`). A selection without one is not a model of
// the model library, so this page keeps its note and offers no profiles: a profile saved there, or set as the default,
// was a configuration no start could use (issue #291). Nothing already saved is touched.
const curId = () => (S.current ? exactIdOf(S.current) : null);
const profilesOf = () => H.meta.get(curId())?.profiles || [];
const defaultOf = () => H.meta.get(curId())?.default_profile || '';
const fail = (where, msg) => { P.err = msg; P.errAt = where; };

function profileRow(p, def, lock) {
  if (P.editing === p.name) {
    return `<li class="prof-row"><span class="grow"><label class="sr" for="prof-rename">${t('tuning.new_name')}</label><input class="input" id="prof-rename" value="${esc(p.name)}" maxlength="96" data-prof-old="${esc(p.name)}" autocomplete="off"></span>
      <span class="chips"><button class="btn btn-primary sm" data-action="prof-rename-ok" data-name="${esc(p.name)}">${ico('check', true)}${t('tuning.save')}</button><button class="btn btn-ghost sm" data-action="prof-rename-cancel">${t('common.cancel')}</button></span></li>${P.errAt === p.name ? errLine(P.err) : ''}`;
  }
  const isDef = def === p.name;
  return `<li class="prof-row">${ico('save', true)}<span class="grow"><span class="t-item">${esc(p.name)}${isDef ? t('tuning.default') : ''}${p.engine !== S.current.engine ? ` <span class="badge mist plain">${esc(ENGINE_LABEL[p.engine] || p.engine)}</span>` : ''}</span><span class="t-meta">${esc(profileText(p))}</span></span>
    <span class="chips"><button class="btn btn-primary sm" data-action="prof-launch" data-name="${esc(p.name)}" ${lock ? 'aria-disabled="true"' : ''}>${ico('start', true)}${t('tuning.start_with_it')}</button>
    <button class="btn btn-outline sm" data-action="prof-default" data-name="${esc(p.name)}" data-on="${isDef ? '' : '1'}" aria-pressed="${isDef}">${isDef ? t('tuning.remove_default') : t('tuning.set_as_default')}</button>
    <button class="btn btn-ghost sm" data-action="prof-rename" data-name="${esc(p.name)}">${t('tuning.rename')}</button>
    <button class="btn btn-ghost sm" data-action="prof-delete" data-name="${esc(p.name)}" aria-label="${ta('tuning.delete_profile', { name: p.name })}">${t('tuning.delete')}</button></span></li>${P.errAt === p.name ? errLine(P.err) : ''}`;
}
const errLine = (msg) => `<li class="prof-err"><div class="notice caution" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(msg)}</p></div></div></li>`;

function profileBar() {
  const id = curId();
  if (!id) return `<div class="profile-bar" id="profile-bar"><span class="t-meta">${ico('save', true)}${t('tuning.this_models_files_arent_in')}</span></div>`;
  if (H.error && !H.meta.has(id)) return `<div class="profile-bar" id="profile-bar"><span class="t-meta">${ico('warning', true)}${th('tuning.launch_profiles_arent_available_right', { error: H.error })}</span></div>`;
  const ps = profilesOf(), def = defaultOf(), lock = locked();
  return `<div class="profiles" id="profile-bar" role="group" aria-labelledby="h-prof">
    <div class="prof-head"><h3 class="t-item" id="h-prof">${t('tuning.launch_profiles')}</h3><span class="badge mist plain">${ps.length} / 32</span></div>
    <p class="t-meta">${t('tuning.a_profile_is_a_combination')}</p>
    ${ps.length ? `<ul class="items prof-list">${ps.map((p) => profileRow(p, def, lock)).join('')}</ul>` : `<p class="t-meta">${t('tuning.no_profile_saved_yet_set')}</p>`}
    <div class="prof-new">
      <div class="field"><label for="prof-name">${t('tuning.name_of_the_new_profile')}</label><input class="input" id="prof-name" value="${esc(P.name)}" maxlength="96" placeholder="${ta('tuning.for_example_long_chats')}" autocomplete="off"></div>
      <div class="field"><label for="prof-preset">${t('tuning.preset')}</label><select class="input" id="prof-preset">${Object.entries(PRESET_NAME).map(([k, l]) => `<option value="${k}"${P.preset === k ? ' selected' : ''}>${l}</option>`).join('')}</select></div>
      <button class="btn btn-outline" data-action="prof-create">${ico('plus', true)}${t('tuning.save_the_current_options_as')}</button>
    </div>
    ${P.errAt === 'new' ? `<div class="notice caution" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(P.err)}</p></div></div>` : ''}
    ${lock ? t('tuning.the_model_is_running_stop') : ''}
  </div>`;
}

/** The tuning the profile keeps: only what the engine has an option for, and only what the person set (empty = default). */
function tuningOf(v) {
  const sup = TUNING_OF[S.current.engine] || {}, t = {};
  if (sup.kv && v.kv) t.cache_type = v.kv;
  if (sup.fa && v.fa) t.flash_attn = v.fa === 'on';
  // on, off, or nothing at all: an empty control is Plinth's own rule, and "off" is a real choice (the engine's default here)
  if (sup.projector_on_cpu && v.projector_on_cpu) t.projector_on_cpu = v.projector_on_cpu === 'on';
  const nums = { batch: 'batch', threads: 'threads', parallel: 'parallel', vram_reserve_mib: 'vram_reserve_mib', ram_keep_gib: 'ram_keep_gib', pool_workers: 'pool_workers', prefill: 'prefill', conversation_cache_mib: 'conversation_cache_mib' };
  for (const [k, field] of Object.entries(nums)) {
    if (!sup[k] || v[k] === '' || v[k] == null) continue;
    const raw = String(v[k]).trim();
    // the conversation cache also takes the engine's own `auto` (PolyStrata then sizes it from the free RAM itself); a box holding
    // neither a number nor auto is not saved as a broken value, so the start command never gets one
    if (field === 'conversation_cache_mib') {
      if (raw.toLowerCase() === 'auto') t[field] = 'auto';
      else if (/^\d+$/.test(raw)) t[field] = Number(raw);
    } else t[field] = Number(raw);
  }
  // only PolyStrata has a drafter of its own, and only an explicit choice is saved: an empty control is Plinth's default (auto, the
  // engine uses the model's MTP when the file has it), while off and mtp are the person's own decision and are kept as such
  if (sup.drafting && v.drafting) t.drafting = v.drafting;
  // which graphics cards: unset is auto (every card the engine suits), a list of card numbers is a choice, 'cpu' is another
  if (sup.devices) {
    if (Array.isArray(v.devices) && v.devices.length) t.devices = [...v.devices];
    else if (v.devices === 'cpu') t.devices = 'cpu';
  }
  return t;
}

/** The profile that "Save as a new profile" would make from the sliders: only what a profile can hold. */
function profileFromOptions(name) {
  const v = T.vals, c = cardOf(S.current.repo), L = T.probe?.layers || 0;
  const p = { name, engine: S.current.engine, preset: P.preset, context: v.ctx };
  if (c?.moe && v.cpu_moe) { if (L) p.n_cpu_moe = L; }
  else if (v.ngl < 99) p.gpu_layers = Math.min(v.ngl, L || v.ngl);
  const t = tuningOf(v);
  if (Object.keys(t).length) p.tuning = t;
  if ((v.extra_args || []).length) p.extra_args = [...v.extra_args];
  return p;
}

function loadMeta() { ensureModels(); ensureMeta(curId()); }

function param(id, label, why, control, term, forId, extra = '') {
  return `<div class="param" data-k="${id}"><div class="lbl"><label for="${forId || `p-${id}`}">${label}</label>${term ? hint(term, t('common.what_is_this')) : ''}</div>${control}<p class="why">${why}</p>${extra}</div>`;
}

/**
 * The conversation cache precision, exactly as the Parameters page draws it: the catalog's own choices, and a value the
 * catalog does not offer — one this selection already asks for — as its own choice instead of "Plinth's default", so the
 * screen never says default while the start writes the old word. Choosing the default again is one move, and the save
 * then writes no precision at all. The reasons the backend sends are drawn under the control in the interface language.
 */
function kvParam(v, d) {
  const engine = S.current.engine, offered = kvOptionsOf(T.catalog, engine);
  const own = v.kv && !offered.includes(v.kv)
    ? `<option value="${esc(v.kv)}" selected>${esc(v.kv)} (${esc(t('tuning.saved_own_value'))})</option>`
    : '';
  const off = (TUNING_OF[engine] || {}).kv ? '' : ' disabled';
  const control = `<select class="input" id="p-kv" data-p="kv" ${d}${off}><option value=""${v.kv === '' ? ' selected' : ''}>${t('tuning.plinths_default')}</option>${own}${offered.map((k) => `<option value="${k}"${v.kv === k ? ' selected' : ''}>${k}</option>`).join('')}</select>`;
  const why = (TUNING_OF[engine] || {}).kv ? t('tuning.f16_is_the_most_accurate') : th('tuning.engine_works_this_out_itself', { engine: ENGINE_NAME[engine] || engine });
  // A saved word the new engine does not take is kept (the person's explicit value never disappears on a switch), and
  // said: which word, which engine, what that engine takes, and that a start with it is refused with the same reason.
  const foreign = v.kv && !kvAccepted(engine, v.kv)
    ? `<p class="why" id="p-kv-not-for-engine" role="status">${th('tuning.kv_not_for_engine', { word: v.kv, engine: ENGINE_NAME[engine] || engine, options: kvAcceptedOptions(engine).join(', ') })}</p>`
    : '';
  return param('kv', t('tuning.chat_cache_precision'), why, control, 'kv', null, foreign + notesHtml(kvSpec(T.catalog), t, esc));
}

// The context length is the one value with two controls (issue #53): the field you type an exact number into, above the
// slider that drags it. Both carry v.ctx and the same min, max and step, so neither can show a number the other cannot;
// js/ctxlen.js decides what a typed number may be. The field commits when it is left, the slider on every move.
function ctxControl(v, maxCtx, d) {
  // Where the ceiling comes from (issue #279): the length this model states, or nothing at all. An unknown length is
  // said to be unknown; it is never shown as a number that looks like the model's own.
  const f = ctxFacts(T.probe);
  const note = f.known ? t('params.ctx_declared', { tokens: f.declared, source: t(`params.ctx_source.${f.source}`) }) : t('params.ctx_unknown');
  return `<div class="ctx-set"><div class="input-row"><input class="input ctx-num" id="ctx-num" type="number" inputmode="numeric" min="${CTX_MIN}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" ${d}><span class="ctx-unit t-meta">${t('tuning.tokens')}</span></div><input id="p-ctx" type="range" min="${CTX_MIN}" max="${maxCtx}" step="${CTX_STEP}" value="${esc(String(v.ctx))}" data-p="ctx" aria-label="${ta('tuning.context_length')}" ${d}><p class="why" id="ctx-note">${esc(note)}</p></div>`;
}

/** Both context controls carry the same number: the field above the slider and the slider itself. */
function setCtx(n) {
  const field = $('#ctx-num'), range = $('#p-ctx');
  if (field) field.value = String(n);
  if (range) range.value = String(n);
}

/**
 * Which graphics cards (issue: multi-GPU). `auto` is every card that suits the engine, which is the default and the widening choice;
 * `cpu` keeps llama.cpp off the cards; "chosen" ticks the cards the launch may use, by the number the plan and `--devices` use. The
 * Strata engines and Basalt can only start on a card, so the CPU line is not offered for them (the plan would say it is not applied).
 */
function devicesControl(v, c, d) {
  const all = cardsOf(), mode = deviceMode(v.devices), picked = chosenOf(v.devices);
  const llama = c && S.current?.engine === 'llama_cpp';
  const label = (g) => th('tuning.device_card', { n: g.n, name: g.name, vram: raw(Number(g.vram_gb || 0).toFixed(1)) });
  const boxes = all.length
    ? `<div class="param-grid" id="p-devices-list">${all.map((g) => `<label class="switch"><input type="checkbox" data-p="devices" value="${g.n}" ${picked.includes(g.n) ? 'checked' : ''} ${mode === 'chosen' && !d ? '' : 'disabled'}><span class="track"></span><span>${label(g)}</span></label>`).join('')}</div>`
    : `<p class="t-meta">${t('tuning.no_graphics_card_found')}</p>`;
  // A card the scan did not find is not a reason to take the choice away: `auto` and `cpu` still mean something on a PC
  // whose card Plinth could not read, and the engine is the one that answers a start (rule 1: an unknown is warned about,
  // never used to disable a choice).
  const control = `<select class="input" id="p-devices-mode" ${d}>
    <option value=""${mode === '' ? ' selected' : ''}>${t('tuning.device_auto')}</option>
    ${llama ? `<option value="cpu"${mode === 'cpu' ? ' selected' : ''}>${t('tuning.device_cpu')}</option>` : ''}
    <option value="chosen"${mode === 'chosen' ? ' selected' : ''}>${t('tuning.device_chosen')}</option>
  </select>${mode === 'chosen' ? boxes : ''}`;
  return param('devices', t('tuning.graphics_cards'), th('tuning.graphics_cards_why', { n: all.length }), control, 'devices', 'p-devices-mode');
}

/** The ceiling of the field and the slider for this model, with the number it already holds as the fallback probe fails. */
const ctxCeiling = () => ctxMax(T.probe, T.vals?.ctx);

/** The unsaved-changes marks and the Save button follow a draft, without redrawing the page under the box. */
function syncPending() {
  const root = el(), d = dirty(), save = root?.querySelector('[data-action="tune-save"]');
  const badge = root?.querySelector('#dirty');
  if (badge) { badge.className = `badge ${d ? 'sand' : 'sage'}`; badge.textContent = d ? t('tuning.unsaved_changes') : t('common.saved'); }
  if (save) { if (d && !locked()) save.removeAttribute('aria-disabled'); else save.setAttribute('aria-disabled', 'true'); }
  const bar = root?.querySelector('.save-bar .t-meta');
  if (bar) bar.textContent = d ? t('tuning.changes_not_saved_yet') : t('tuning.current_settings_saved');
}

/**
 * Every number box commits, once: the text is judged by the rule the save itself uses, the last legal value is what
 * the screen keeps and the box shows, and text that is not a legal value is not committed at all. A draft of another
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
    // a value that did not change is not written again: leaving a box must not turn a clean page into an unsaved one
    const before = T.vals[k];
    if (!sameValue(before, r.value)) { T.vals[k] = r.value; changed = true; }
    const shown = String(T.vals[k] ?? '');
    if (box.value !== shown) box.value = shown;
  }
  syncPending();
  return { changed, dropped };
}

export async function render() {
  pendingUpdate = false;
  stopRefresh();
  const ok = await ensure();
  if (!ok) {
    el().innerHTML = `<div class="page-head"><div><p class="t-eyebrow">${t('prepare.eyebrow')}</p><h1 class="t-display" id="h-tuning" tabindex="-1">${t('common.run_options')}</h1></div><p class="t-meta">${t('prepare.custom_intro')}</p></div><div class="chips"><button class="btn btn-ghost sm" data-action="goto" data-to="prepare">${t('prepare.back_to_confirmation')}</button></div><section class="card"><p class="t-item">${t('common.no_model_chosen_yet')}</p><p class="t-meta">${t('tuning.parameters_follow_the_model_pick')}</p><div><button class="btn btn-primary" data-action="goto" data-to="models/find">${ico('discover', true)}${t('common.choose_a_model')}</button></div></section>`;
    return;
  }
  await ensureCatalog();
  loadMeta();
  const cur = S.current, c = cardOf(cur.repo), f = fileOf(c, cur.file), v = T.vals, p = T.probe, L = p?.layers || 48;
  // The slider reaches the model's whole trained length: a 131072- or 262144-token model is a selling point, and the old
  // 65536 cap hid it (audit row 40). Memory is the limit Plinth warns about, not a policy number. The typed field obeys
  // the same ceiling, and a length that is already saved is drawn as it is: the slider's steps are the slider's own.
  const maxCtx = ctxCeiling();
  const lock = locked(), d = lock ? 'disabled' : '';
  // What a projector (vision), a draft model and MTP blocks add, from the engine's own resource check.
  // The verdict card asks with exactly what will start: the context and the engine tuning of these controls (an empty value is
  // Plinth's default and adds nothing), so a q8_0 cache is not estimated as f16. Its `gpus` answer is the engine's own: which
  // cards it will really use and whether their video memory is known, which is what the estimate below is measured against.
  const rep = fitNow(curId(), { engine: cur.engine, context: v.ctx, tuning: tuningOf(v), extra_args: [...(v.extra_args || [])] }), exr = extraRows(rep), fv = fitText(rep), exGb = exr.reduce((a, r) => a + Number(r[2]), 0);
  const e = estimate(c, f, rep, cur.engine);
  e.used += exGb;
  const gpu = rep?.gpus;
  const gpuNote = !gpu
    ? ''
    : !gpu.memory_known
      ? `<p class="t-meta" id="est-gpus">${ico('warning', true)}${th('tuning.video_memory_unknown', { why: gpu.unknown || '' })}</p>`
      : gpu.single && gpu.requested_cards > 1
        ? `<p class="t-meta" id="est-gpus">${ico('info', true)}${th('tuning.estimate_for_one_card', { name: gpu.effective_names.join(' + '), requested: gpu.requested_cards })}</p>`
        : '';
  const has = (k) => !!(TUNING_OF[cur.engine] || {})[k];
  const off = (k) => (has(k) ? '' : ' disabled');
  const whyOr = (k, why) => (has(k) ? why : th('tuning.engine_works_this_out_itself', { engine: ENGINE_NAME[cur.engine] || cur.engine }));
  // The engine options this screen has no slider for: empty is Plinth's default, and a control the engine has no option for is
  // not shown at all (it would do nothing).
  const opt = (k, label, type = 'number') =>
    has(k)
      ? param(
          k,
          label,
          t('tuning.empty_is_the_default'),
          `<input class="input" id="p-${k}" type="${type}"${type === 'number' ? ' min="0" step="1"' : ' inputmode="numeric"'} value="${esc(String(v[k] ?? ''))}" placeholder="${ta('tuning.plinths_default')}" data-p="${k}" ${d}>`,
        )
      : '';
  const engineOpts = [
    opt('vram_reserve_mib', t('tuning.reserved_video_memory')),
    opt('ram_keep_gib', t('tuning.model_in_ram')),
    opt('pool_workers', t('tuning.pool_workers')),
    opt('prefill', t('tuning.prefill_batch')),
    // a text box, so the word `auto` (which asks PolyStrata to size the conversation cache itself) renders as itself and saves as itself
    opt('conversation_cache_mib', t('tuning.conversation_cache'), 'text'),
    opt('parallel', t('tuning.requests_at_once')),
  ].filter(Boolean);
  const over = e.total != null && e.used > e.total;
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${esc(c.name)} · ${esc(f.quant)} · ${esc(ENGINE_NAME[cur.engine] || cur.engine)}</p><h1 class="t-display" id="h-tuning" tabindex="-1">${t('common.run_options')}</h1></div>
    <div class="chips"><button class="btn btn-ghost sm" data-action="goto" data-to="prepare">${t('prepare.back_to_confirmation')}</button><span class="badge ${dirty() ? 'sand' : 'sage'}" id="dirty">${dirty() ? t('tuning.unsaved_changes') : t('common.saved')}</span></div>
  </div>
  <p class="t-meta">${t('prepare.custom_intro')}</p>
  <div class="inline-info" id="params-seam">${ico('info')}<span>${t('tuning.shared_surface_note')}</span></div>
  ${lock ? `<div class="lock-banner"><div class="hl-row">${ico('lock')}<div><p class="t-item">${t('tuning.the_model_is_running_so')}</p><p class="t-meta">${t('tuning.stop_it_first_change_them')}</p></div></div><button class="btn btn-outline sm" data-action="tune-stop">${ico('stop', true)}${t('tuning.stop_instance')}</button></div>` : ''}
  <div class="grid g-7-5">
    <section class="card" aria-labelledby="h-par">
      <header><h2 class="t-card" id="h-par">${t('common.run_options')}</h2><button class="btn btn-ghost sm" data-action="tune-reset" ${d}>${ico('reset', true)}${t('tuning.restore_recommended')}</button></header>
      ${profileBar()}
      <div class="param-grid">
        ${param('ctx', t('tuning.context_length'), t('tuning.how_long_a_conversation_it'), ctxControl(v, maxCtx, d), 'context', 'ctx-num')}
        ${c.moe ? param('cpu_moe', t('tuning.expert_weights_in_memory'), t('tuning.puts_the_large_weights_of'), `<label class="switch"><input id="p-cpu_moe" type="checkbox" data-p="cpu_moe" ${v.cpu_moe ? 'checked' : ''} ${d}><span class="track"></span><span>${v.cpu_moe ? t('tuning.on') : t('tuning.off')}</span></label>`, 'moe')
          : param('ngl', th('tuning.layers_on_the_gpu', { L: raw(Math.min(v.ngl, L)), L2: raw(L) }), t('tuning.more_is_faster_if_vram'), `<input id="p-ngl" type="range" min="0" max="${L}" step="1" value="${Math.min(v.ngl, L)}" data-p="ngl" ${d}>`, 'offload')}
        ${has('devices') ? devicesControl(v, c, d) : ''}
        ${kvParam(v, d)}
        ${param('fa', 'Flash Attention', whyOr('fa', t('tuning.a_faster_computation_method_that')), `<select class="input" id="p-fa" data-p="fa" ${d}${off('fa')}><option value=""${v.fa === '' ? ' selected' : ''}>${t('tuning.plinths_default')}</option><option value="on"${v.fa === 'on' ? ' selected' : ''}>${t('tuning.on')}</option><option value="off"${v.fa === 'off' ? ' selected' : ''}>${t('tuning.off')}</option></select>`)}
        ${has('drafting') ? param('drafting', t('tuning.speculative_decoding'), cur.engine === 'llama_cpp' ? t('tuning.mtp_drafting_why') : t('tuning.speculative_decoding_why'), `<select class="input" id="p-drafting" data-p="drafting" ${d}><option value=""${v.drafting === '' ? ' selected' : ''}>${t('tuning.drafting_auto_default')}</option>${cur.engine === 'llama_cpp' ? '' : `<option value="mtp"${v.drafting === 'mtp' ? ' selected' : ''}>${t('tuning.drafting_mtp')}</option>`}<option value="off"${v.drafting === 'off' ? ' selected' : ''}>${t('tuning.drafting_off')}</option></select>`) : ''}
        ${has('projector_on_cpu') ? param('projector_on_cpu', t('tuning.vision_projector_in_system_memory'), t('tuning.only_a_model_with_a_vision_projector_uses_it'), `<select class="input" id="p-projector_on_cpu" data-p="projector_on_cpu" ${d}><option value=""${v.projector_on_cpu === '' ? ' selected' : ''}>${t('tuning.plinths_default')}</option><option value="on"${v.projector_on_cpu === 'on' ? ' selected' : ''}>${t('tuning.on')}</option><option value="off"${v.projector_on_cpu === 'off' ? ' selected' : ''}>${t('tuning.off')}</option></select>`) : ''}
        ${param('batch', t('tuning.batch_size'), whyOr('batch', t('tuning.how_many_tokens_are_processed')), `<select class="input" id="p-batch" data-p="batch" ${d}${off('batch')}>${[['', t('tuning.plinths_default')], [128, 128], [256, 256], [512, 512], [1024, 1024], [2048, 2048]].map(([k, l]) => `<option value="${k}"${String(v.batch) === String(k) ? ' selected' : ''}>${l}</option>`).join('')}</select>`)}
        ${param('threads', t('tuning.cpu_threads'), whyOr('threads', t('tuning.the_part_kept_in_memory')), `<input class="input" id="p-threads" type="number" min="0" max="64" value="${esc(v.threads)}" placeholder="${ta('tuning.all_physical_cores')}" data-p="threads" ${d}${off('threads')}>`)}
      </div>
      ${engineOpts.length ? `<details class="more" id="engine-opts"><summary class="t-meta">${t('tuning.engine_options')}</summary><p class="t-meta">${t('tuning.engine_options_hint')}</p><div class="param-grid">${engineOpts.join('')}</div></details>` : ''}
      <div class="param" data-k="extra_args"><div class="lbl"><label for="p-extra_args">${t('tuning.extra_args')}</label></div><input class="input" id="p-extra_args" data-p="extra_args" value="${esc(formatExtraArgs(v.extra_args))}" placeholder="${ta('tuning.extra_args_placeholder')}" autocomplete="off" spellcheck="false" ${d}><p class="why">${t('tuning.extra_args_hint')}</p><p class="why" id="extra-err" role="alert"${T.extraErr ? '' : ' hidden'}>${esc(T.extraErr)}</p></div>
    </section>
    <div class="stack">
      <section class="card" aria-labelledby="h-est">
        <header><h2 class="t-card" id="h-est">${t('tuning.vram_estimate')}</h2>${e.unknown ? `<span class="badge mist">${t('tuning.estimate_unknown')}</span>` : e.total == null ? `<span class="badge mist">${t('tuning.no_video_memory_figure')}</span>` : `<span class="badge ${over ? 'sand' : 'sage'}">${over ? t('tuning.exceeds_vram') : t('tuning.fits')}</span>`}</header>
        ${gpuNote}
        ${e.unknown ? `<p class="t-meta" id="est-unknown">${t('tuning.estimate_unknown_note')}</p>` : `<div class="meter" role="img" aria-label="${ta('tuning.vram_estimate')}">${[['c1', e.w], ['c2', e.kv], ['c3', e.other], ...exr.map((r) => ['c4', Number(r[2])])].map(([k, x]) => `<i class="${k}" data-w="${x}"></i>`).join('')}<i class="c0" data-w="${Math.max(0, (e.total ?? e.used) - e.used)}"></i></div>
        <ul class="legend">${[['c1', t('common.model_weights'), e.w], ['c2', t('common.chat_cache'), e.kv], ['c3', t('tuning.other'), e.other], ...exr.map((r) => ['c4', r[1], Number(r[2])])].map(([k, l, x]) => `<li><i class="${k}"></i>${esc(l)}<b>${gb(x, 2)} GB</b></li>`).join('')}</ul>
        <p class="t-meta">${e.total == null ? t('tuning.estimate_without_a_video_memory_figure', { used: gb(e.used, 2) }) : t('tuning.about_gb_in_total_estimate', { used: gb(e.used, 2), total: e.total })}${over ? t('tuning.the_part_that_doesnt_fit') : ''}</p>`}
        ${fv ? `<p class="t-meta" id="est-engine">${ico(fv.confirmed ? 'success' : 'warning', true)}${th('tuning.engines_own_verdict', { text: fv.text })}${fv.estimated ? t('common.estimate') : ''}</p>${rawDetails('est-raw', fv.raw)}` : ''}
      </section>
      <section class="card" aria-labelledby="h-cmd">
        <header><h2 class="t-card" id="h-cmd">${t('tuning.launch_command')}</h2>${cur.engine === 'kvmem' ? '' : `<button class="btn btn-pebble sm" data-action="tune-copy">${ico('copy', true)}<span>${t('common.copy')}</span></button>`}</header>
        <pre class="code" tabindex="0" aria-label="${ta('tuning.launch_command')}">${esc(argv())}</pre>
        <p class="t-meta pin-end">${t('tuning.this_is_the_exact_command')}</p>
        ${cur.engine === 'kvmem' ? `<p class="t-meta" id="tune-cmd-template">${t('params.kvmem_command_template')}</p>` : ''}
        ${cur.engine === 'polystrata' ? `<p class="t-meta" id="tune-cards-note">${t('params.polystrata_cards_note')}</p>` : ''}
      </section>
    </div>
  </div>
  <div class="save-bar"><span class="t-meta">${dirty() ? t('tuning.changes_not_saved_yet') : t('tuning.current_settings_saved')}</span><span class="chips"><button class="btn btn-outline" data-action="tune-save" ${dirty() && !lock ? '' : 'aria-disabled="true"'}>${ico('save', true)}${t('tuning.save')}</button><button class="btn btn-primary" data-action="tune-start" ${lock ? 'aria-disabled="true"' : ''}>${ico('start', true)}${t('tuning.save_and_start')}</button></span></div>`;
  $$meter();
}
function $$meter() { el().querySelectorAll('.meter i').forEach((i) => i.style.setProperty('--w', Math.max(0.001, +i.dataset.w))); }

export function update(what) {
  // A box someone is typing in is never replaced: the draft would be lost, and so would the click under the pointer.
  // The redraw the draft's own commit asks for brings everything up to date.
  if (hasDraft(el())) return;
  if (document.activeElement?.id === 'p-extra_args' && el().contains(document.activeElement)) { pendingUpdate = true; return; }
  if (what === 'hub') {
    // do not rebuild the page under a name or a number being typed
    const a = document.activeElement;
    if (a && (a.id === 'ctx-num' || /^prof-/.test(a.id)) && el().contains(a)) return;
    render();
  } else if (what === 'instance' || what === 'current' || what === 'refresh') render();
}

async function save() {
  const cur = S.current;
  const presets = { ...(S.settings.presets || {}) };
  presets[cur.repo] = { ...(presets[cur.repo] || {}), [cur.file]: T.vals };
  S.settings = await api.setSettings({ presets });
  T.saved = JSON.stringify(T.vals);
}

export const actions = {
  'tune-stop'() { api.stop(); },
  async 'prof-create'(b) {
    const id = curId(), name = ($('#prof-name')?.value ?? P.name);
    P.name = name;
    const why = profileNameProblem(name, profilesOf().map((p) => p.name));
    if (why) { fail('new', why); bad(b); return render(); }
    commitNumbers(); stopRefresh();
    try { await saveProfile(id, profileFromOptions(name)); P.name = ''; P.err = ''; P.errAt = ''; toast(t('tuning.saved_as_profile', { name }), 'save'); }
    catch (e) { fail('new', e.message); bad(b); }
    render();
  },
  async 'prof-launch'(b) {
    const name = b.dataset.name, p = profilesOf().find((x) => x.name === name);
    if (!p) return;
    // A launch profile belongs to the model the page shows; while its selection is still being saved, that model is
    // not the saved one yet, and this request must not name it (nor quietly start the older one).
    if (currentSavePending()) { toast(currentSavingMessage(), 'info'); return; }
    try { await api.start(S.current.repo, S.current.file, p.engine, null, name, S.current.revision, S.current.library_id || null, buildKeyOf(S.current.build) || null); go('workspace'); } catch (e) { fail(name, e.message); bad(b); render(); }
  },
  async 'prof-default'(b) {
    try { await setDefaultProfile(curId(), b.dataset.on ? b.dataset.name : null); P.err = ''; P.errAt = ''; toast(b.dataset.on ? t('tuning.is_now_the_default_profile', { name: b.dataset.name }) : t('tuning.there_is_no_default_profile'), 'success'); }
    catch (e) { fail(b.dataset.name, e.message); bad(b); }
    render();
  },
  'prof-rename'(b) { P.editing = b.dataset.name; P.err = ''; P.errAt = ''; render().then(() => { const i = $('#prof-rename'); i?.focus(); i?.select(); }); },
  'prof-rename-cancel'() { P.editing = ''; P.err = ''; P.errAt = ''; render(); },
  async 'prof-rename-ok'(b) {
    const old = b.dataset.name, name = $('#prof-rename')?.value ?? old, id = curId();
    if (name === old) { P.editing = ''; return render(); }
    const names = profilesOf().map((p) => p.name);
    const why = profileNameProblem(name, names, old);
    if (why) { fail(old, why); bad(b); return render().then(() => $('#prof-rename')?.focus()); }
    try {
      // there is no rename in the backend: save under the new name, move the default over, delete the old one
      const was = profilesOf().find((p) => p.name === old), wasDefault = defaultOf() === old;
      await saveProfile(id, { ...was, name });
      if (wasDefault) await setDefaultProfile(id, name);
      await deleteProfile(id, old);
      P.editing = ''; P.err = ''; P.errAt = ''; toast(t('tuning.renamed_to', { name }), 'success');
    } catch (e) { fail(old, e.message); bad(b); }
    render();
  },
  async 'prof-delete'(b) {
    const name = b.dataset.name;
    const ok = await confirmDialog({ title: t('tuning.delete_profile_2', { name }), body: `<p>${t('tuning.only_this_launch_profile_is')}${defaultOf() === name ? t('tuning.its_the_default_profile_after') : ''}</p>`, ok: t('tuning.delete'), danger: true });
    if (!ok) return;
    try { await deleteProfile(curId(), name); P.err = ''; P.errAt = ''; toast(t('tuning.deleted', { name }), 'success'); } catch (e) { fail(name, e.message); bad(b); }
    render();
  },
  async 'tune-reset'() {
    const c = cardOf(S.current.repo);
    for (const box of el()?.querySelectorAll('input[data-draft]') || []) clearDraft(box);
    T.vals = defaults(c, fileOf(c, S.current.file)); T.extraErr = ''; render(); toast(t('tuning.restored_recommended_values'), 'reset');
  },
  async 'tune-copy'(b) { if (S.current?.engine === 'kvmem') return; if (commitNumbers().changed) refresh(); copyButton(b, argv()); },
  // The extra arguments are judged where they were typed (js/extraargs.js, the same rules the backend enforces at the
  // start): a refusal is said here and nothing is saved or started, never silently dropped. `tune-start` judges again,
  // because the field may have been left with text that parses differently than it reads.
  async 'tune-save'(b) {
    commitNumbers(); stopRefresh();
    if (!extraOk(b)) return;
    await save(); toast(t('tuning.parameters_saved')); render();
  },
  // A tuning control the engine has no option for is disabled, and the reason is in its `why` line; nothing to do here.
  async 'tune-start'(b) {
    commitNumbers(); stopRefresh();
    if (!extraOk(b)) return;
    if (currentSavePending()) { toast(currentSavingMessage(), 'info'); return; }
    const cur = S.current;
    await save();
    // The parameters write takes a moment: if a selection save was refused (or a later click replaced it) meanwhile,
    // the page no longer shows this model, and this click must not start either one on its own.
    if (currentSavePending() || !sameSelection(S.current, cur)) return;
    try { await api.start(cur.repo, cur.file, cur.engine, T.vals, null, cur.revision, cur.library_id || null, buildKeyOf(cur.build) || null); go('workspace'); } catch (e) { bad(b, e.message); }
  },
};

export function onInput(e) {
  if (e.target.id === 'prof-name' && el().contains(e.target)) { P.name = e.target.value; return; }
  // which cards: the mode chooses auto / cpu / a set, and the boxes of that set are kept as an array of card numbers
  if (e.target.id === 'p-devices-mode' && el().contains(e.target)) {
    const mode = e.target.value;
    const all = cardsOf();
    T.vals.devices = mode === 'cpu' ? 'cpu' : mode === 'chosen' ? (chosenOf(T.vals.devices).length ? chosenOf(T.vals.devices) : all.slice(0, 1).map((g) => g.n)) : '';
    return render();
  }
  if (e.target.dataset?.p === 'devices' && e.target.type === 'checkbox' && el().contains(e.target)) {
    const n = Number(e.target.value), have = chosenOf(T.vals.devices).filter((x) => x !== n);
    if (e.target.checked) have.push(n);
    have.sort((a, b) => a - b);
    // no card ticked is not "none of them": it falls back to every card, which is what `auto` means
    T.vals.devices = have.length ? have : '';
    return render();
  }
  if (e.target.id === 'prof-preset' && el().contains(e.target)) { P.preset = e.target.value; return; }
  const k = e.target.dataset?.p; if (!k || !T.vals || !e.target.closest('[data-view=tuning]')) return;
  const box = e.target;
  // A number being typed is a draft (js/numinput.js): the box keeps its text, the unsaved marks follow it, and
  // nothing is redrawn, re-estimated or asked of the engine until the box is left.
  if (isTypedNumber(box)) { markDraft(box, modelToken()); syncPending(); return; }
  // The typed context reaches the slider at once, but the page is not redrawn while the field has focus: a rebuild would
  // clamp "2" on the way to "262144". A number both controls can show is applied here; anything else waits for the
  // commit on change (onChange below).
  if (box.id === 'p-extra_args') { onExtra(box); return; }
  if (box.id === 'ctx-num') {
    // The field takes the exact number that is typed; the slider's steps are the slider's own.
    const n = ctxExact(box.value, ctxCeiling());
    if (n == null || String(n) !== box.value.trim()) return;
    T.vals.ctx = n; setCtx(n);
    return;
  }
  if (k === 'ctx') {
    const n = ctxClamp(box.value, ctxCeiling());
    if (n == null) return;
    T.vals.ctx = n; setCtx(n);
  } else if (box.type === 'checkbox') T.vals[k] = box.checked;
  // an empty tuning control is "Plinth's default", so it must stay empty and never become 0; a batch is a number when set
  else if (box.value === '') T.vals[k] = '';
  else if (box.type === 'range' || box.type === 'number' || k === 'batch') T.vals[k] = +box.value;
  else T.vals[k] = box.value;
  if (k === 'ngl') $('#v-ngl').textContent = box.value;
  if (box.type === 'checkbox') box.parentElement.lastElementChild.textContent = box.checked ? t('tuning.on') : t('tuning.off');
  refresh();
}

// The typed context is committed when it is left (Enter or blur), the same moment the tuning number fields commit: the
// number is clamped to the model's limit, both controls are set to it, and the estimate and the launch command follow.
// Garbage and emptiness leave the number as it was, so the field always ends on a value the start command would use.
export function onChange(e) {
  const box = e.target;
  if (!box || !T.vals || !el().contains(box)) return;
  if (box.id === 'p-extra_args') { onExtra(box, true); return; }
  if (box.id !== 'ctx-num') {
    if (isTypedNumber(box) && commitNumbers().changed) refresh();
    return;
  }
  const next = ctxCommitExact(box.value, ctxCeiling(), T.vals.ctx);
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

// cheap partial refresh: estimate, command, dirty flag. The scroll position and the focused control are kept, so a number
// can be dragged or typed past a redraw. 120 ms is the shortest pause that does not redraw between two keystrokes.
function refresh() {
  pendingUpdate = false;
  stopRefresh();
  refresh.t = afterPress(120, () => {
    // a draft is never replaced: the box that holds it redraws the page when it commits
    if (hasDraft(el())) return;
    const y = $('#main').scrollTop, id = document.activeElement?.id;
    render().then(() => { $('#main').scrollTop = y; if (id) $('#' + id)?.focus(); });
  });
}
/** A redraw that is still waiting has nothing left to do once another one starts. */
function stopRefresh() { refresh.t?.cancel(); refresh.t = null; }

/* The extra-arguments field (issue #74): the typed text is parsed as it is left, shown in the command preview, and
 * kept in the values the save sends. A refusal is said in the field and keeps the last good list, so Save and Start
 * can never send a list the backend would refuse whole. Empty text is the empty list (reset-to-default). */
function extraMsg(r) {
  const p = { n: r.n, arg: r.arg, ch: r.ch };
  return t(r.error, p);
}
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
      // refresh the command preview and estimate for the restored last-good list, keeping the refusal sentence for the redraw
      refresh();
    }
    return;
  }
  showExtraErr('');
  T.vals.extra_args = r.args;
  // Typing keeps the box: a full redraw replaces it, drops the caret/selection and can land inside an input method's
  // composition. The values and the unsaved marks follow each valid edit; the redraw (preview, estimate, fit) waits
  // for the box to be left or an explicit action.
  if (!commit) { syncPending(); return; }
  box.value = box.value.trim() ? box.value : formatExtraArgs(r.args);
  refresh();
}
/** True when the field's text parses; otherwise says why in the field and shakes the button. */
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

