// Prepare: check, download or reuse, convert, launch. Also exports the run view the tutorial reuses.
import { $, esc, ico, toast, bad, go, fmtGb, fmtRate, fmtEta, gb, verdictBadge, hint, errorBlock, applyVars, patchBar, patchText, confirmBig, copyText, ENGINE_NAME, quantLabel, mediaLabel, driveLetter } from '../util.js';
import { downloadLinks, huggingFaceLinks, linksText, planFirstSource, planSource } from '../links.js';
import { S, selectedCard, librarySelection, fileOf, newRun, setCurrent, notify } from '../store.js';
import { idOf } from '../hub.js';
import { api } from '../api.js';
import { libraryIdentity } from '../modelidentity.js';
import { DRAFTING, draftFiles, draftState, savedDrafting, saveDraftChoice } from '../drafting.js';
import { t, th, ta, lz, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=prepare]');
// The plan cache: `key` is the last *settled* key (the plan, or the failure, it describes), `flight` the one
// request in the air for a key, and `token` decides which answer may still land. A key is only ever published
// with its plan in hand, never before the request returns (issue #76).
// The buttons a coded failure of this page can offer (see `errors::default_next` and `plan_q4`): the next step for a
// native package whose companions are missing is opening the model folder (issues #75 and #94).
export const PLAN_ERROR_ACTIONS = { retry: 'prep-retry', retry_launch: 'prep-retry', open_settings: 'open-settings', open_logs: 'open-logs', choose_location: 'prep-focus-loc', choose_file: 'choose-file', choose_ple: 'prep-choose-ple', open_model_folder: 'prep-open-folder' };
const P = { plan: null, key: '', flight: null, token: 0, loading: false, err: null, errObj: null, errKey: '', root: null, visionFetch: null, mtpKey: '', mtp: undefined };
const paramsOf = (...errs) => errs.find((e) => e?.params)?.params || {};
/** The folder the prepare page's "open the model folder" action opens (issues #75 and #94): the plan's native package
 *  first, then the folder the last coded failure named — the plan's error, then the run's. */
const modelFolder = () => {
  const p = paramsOf(P.errObj, S.run?.error);
  return P.plan?.q4?.native_package?.dir || p.pack_dir || p.dir || p.folder || '';
};

export const STEPS = [
  ['check', lz('common.check'), lz('prepare.checks_that_theres_enough_disk')],
  ['download', lz('prepare.download_reuse'), lz('prepare.downloads_the_files_you_need')],
  ['convert', lz('prepare.convert'), lz('prepare.some_engines_need_the_files')],
  ['launch', lz('common.start'), lz('prepare.loads_the_model_onto_the')],
];
const pillState = (s) => ({ done: 'done', skipped: 'done', ready: 'done', running: 'on', paused: 'on', error: 'fail', cancelled: 'fail' }[s] || 'todo');
const WORD = { done: lz('prepare.done'), on: lz('prepare.in_progress'), fail: lz('common.failed'), todo: lz('prepare.not_started') };
const prev = new Map();

/** The four step pills. `key` keeps the previous states so only changed pills animate. */
export function stagesHtml(run, key) {
  const st = STEPS.map(([k]) => pillState(run?.steps[k]?.state));
  const before = prev.get(key);
  prev.set(key, st);
  return `<div class="stages" role="list" aria-label="${ta('prepare.preparation_stages')}">${STEPS.map(([k, label], i) => {
    const s = st[i], enter = before && before[i] !== s ? ' enter' : '';
    const sk = run?.steps[k]?.state === 'skipped';
    const mark = s === 'done' ? `<span class="draw">${ico('check', true)}</span>` : s === 'on' ? '<i class="beat"></i>' : s === 'fail' ? '!' : i + 1;
    return `<div class="stage ${s}${enter}" role="listitem"${s === 'on' || s === 'fail' ? ' aria-current="step"' : ''} aria-label="${ta('prepare.text', { label, s: sk ? t('prepare.skipped') : WORD[s] })}"><span class="n">${mark}</span><span>${label}${sk ? t('prepare.skipped_2') : ''}</span></div>`;
  }).join('')}</div>`;
}

/** Progress and plain-words state for the running step; used by the screen and the tutorial. */
export function runBlock(run, ctl = true) {
  if (!run) return '';
  const cur = STEPS.find(([k]) => ['running', 'paused', 'error', 'cancelled'].includes(run.steps[k].state)) || [...STEPS].reverse().find(([k]) => run.steps[k].state !== 'todo');
  const s = cur ? run.steps[cur[0]] : null;
  const dl = run.steps.download;
  let html = '';
  if (run.error) {
    html += errorBlock(run.error, PLAN_ERROR_ACTIONS);
  } else if (run.cancelled) {
    html += `<div class="notice">${ico('info')}<span>${t('prepare.cancelled_what_was_already_downloaded')}</span></div>`;
  } else if (run.finished) {
    html += `<div class="notice ok-note">${ico('success')}<span>${run.mode === 'prepare_and_start' ? t('prepare.ready_the_model_has_started') : t('prepare.files_downloaded_and_verified')}</span></div>`;
  } else if (s) {
    html += `<div class="notice">${ico('loader').replace('class="icon', 'class="icon spin')}<span>${esc(s.message ? msgText(s.message) : t('prepare.one_moment'))}</span></div>`;
  }
  if (dl.state && dl.state !== 'todo' && dl.bytes_total) {
    const pct = Math.min(1, dl.pct || 0);
    html += `<div class="bar${dl.state === 'paused' ? ' paused' : ''}" id="prep-dl-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('prepare.download_progress')}"><i></i></div>
    <div class="split t-meta"><span id="prep-dl-text">${fmtGb(dl.bytes_done / 1e9)} / ${fmtGb(dl.bytes_total / 1e9)}${dl.state === 'running' && dl.rate_bps ? t('prepare.left', { rate_bps: fmtRate(dl.rate_bps), eta_s: fmtEta(dl.eta_s) }) : dl.state === 'paused' ? t('prepare.paused') : ''}</span><span>${t('common.source')} ${dl.endpoint ? esc(dl.endpoint) + (dl.source === 'modelscope' ? ` (${esc(t('prepare.source_modelscope'))})` : '') : esc(S.settings?.source_plan?.[0]?.endpoint || 'hf-mirror.com')}${dl.switched ? t('prepare.switched_to_the_official_source') : ''} ${hint('mirror', '?')}</span></div>`;
  }
  const cv = run.steps.convert;
  if (cv.state === 'running' && cv.bytes_total) {
    const pct = Math.min(1, cv.pct || 0);
    html += `<div class="bar" id="prep-cv-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('prepare.conversion_progress')}"><i></i></div>
    <div class="split t-meta"><span id="prep-cv-text">${t('prepare.processed', { e9: fmtGb(cv.bytes_done / 1e9), e92: fmtGb(cv.bytes_total / 1e9) })}</span><span>${esc(cv.file || '')}</span></div>`;
  }
  if (ctl && !run.finished && !run.error && !run.cancelled) {
    html += `<div class="chips">${dl.state === 'running' || dl.state === 'paused' ? `<button class="btn btn-outline sm" data-action="prep-pause">${ico(dl.state === 'paused' ? 'resume' : 'pause', true)}${dl.state === 'paused' ? t('common.resume') : t('prepare.pause')}</button>` : ''}<button class="btn btn-ghost sm" data-action="prep-cancel">${t('prepare.cancel_keep_whats_downloaded')}</button></div>`;
  }
  return html;
}

/**
 * Leftover `.part.json` downloads (issue #130): files a stopped download left in `<library>/downloads`, with no task
 * behind them any more. Read-only on purpose: the downloader resumes from such a file when the same file is downloaded
 * again, so the page says that instead of offering a resume the backend cannot do.
 */
function partialsBlock() {
  const list = S.partials || [];
  if (!list.length) return '';
  return `<div class="notice">${ico('info')}<div class="grow"><p class="t-item">${t('prepare.leftover_downloads')}</p><p class="t-meta">${t('prepare.leftover_downloads_hint')}</p>
    <ul class="items">${list.map((p) => `<li>${ico('download', true)}<span class="grow"><span class="t-item mono">${esc(p.file || '')}</span><span class="t-meta">${esc(p.repo || '')}</span></span><span class="badge mist">${fmtGb((p.done || 0) / 1e9)} / ${fmtGb((p.size || 0) / 1e9)}</span></li>`).join('')}</ul>
  </div></div>`;
}

export function stepNotes(run) {
  return `<ol class="step-notes">${STEPS.map(([k, label, note], i) => `<li class="${pillState(run?.steps[k]?.state)}"><span class="t-item">${i + 1}. ${label}</span><span class="t-meta">${note}</span></li>`).join('')}</ol>`;
}

/** The read a plan does before it can be approved (a large model file or a native pack): the file, its part of the set and the
 *  bytes read of it. Shown while the plan is being made; the plan itself appears when the read is done. */
function planReadBlock(r) {
  if (!r) return '';
  const pct = Math.min(1, r.pct || 0);
  return `<div class="notice">${ico('loader').replace('class="icon', 'class="icon spin')}<span>${th('prepare.reading_model_files', { file: r.file || '', part: raw(r.part || 1), parts: raw(r.parts || 1) })}</span></div>
  <div class="bar" id="prep-read-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('prepare.reading_progress')}"><i></i></div>
  <div class="split t-meta"><span id="prep-read-text">${t('prepare.reading_bytes', { done: fmtGb((r.bytes_done || 0) / 1e9), total: fmtGb((r.bytes_total || 0) / 1e9) })}</span><span>${esc(r.file || '')}</span></div>`;
}

/** The multimodal state of the plan (issue #73): 图文 when the model understands images, 仅文本 otherwise,
 *  and the missing-projector warning for a vision model whose files hold no mmproj. A native pack never
 *  warns about a projector — the engine reads its pictures itself. */
export function multimodalHtml(plan, withOffer = false) {
  const s = plan?.multimodal || {};
  const missing = Boolean(s.understands_images && !s.turned_off && !s.projector_present && s.kind !== 'native_pack');
  const label = missing ? t('task.vision_without_projector') : s.understands_images ? t('task.text_vision') : t('task.text_only');
  let html = `<div class="notice">${ico(s.understands_images ? 'eye' : 'eye-off')}<div class="grow"><p class="t-item">${esc(label)}</p></div></div>`;
  if (missing && withOffer) {
    const fetchable = Boolean(s.projector_fetchable);
    const busy = P.visionFetch === 'busy', done = P.visionFetch === 'done', failed = P.visionFetch === 'error';
    html += `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${t('prepare.vision_missing_offer')}</p>
      ${fetchable && !done ? `<div class="chips"><button class="btn btn-primary sm" data-action="prep-vision-fetch" ${busy ? 'aria-disabled="true"' : ''}>${ico('download', true)}${busy ? t('prepare.vision_fetching') : t('prepare.vision_fetch')}</button><button class="btn btn-ghost sm" data-action="prep-vision-later" ${busy ? 'aria-disabled="true"' : ''}>${t('prepare.vision_fetch_later')}</button></div>` : ''}
      ${done ? `<p class="t-meta">${t('prepare.vision_fetch_done')}</p>` : ''}
      ${failed ? `<p class="t-meta">${t('prepare.vision_fetch_failed')}</p>` : ''}
      </div></div>`;
  }
  return html;
}

/** Coded notices of the plan (a GGUF on Basalt is a compatibility route): shown with the engine choice and on the approval card. */
export function noticesHtml(plan) {
  const list = plan?.q4?.notices || [];
  return list.map((n) => `<div class="notice">${ico('warning')}<span>${esc(msgText(n))}</span></div>`).join('');
}

/** The SC117 native Basalt pack, offered as its own model next to a GGUF (never in its place): its relation to the selected file,
 * the route and size of getting it, the speed line and the requirement. */
function nativePackBlock(plan) {
  const np = plan?.q4?.native_pack;
  if (!np) return '';
  const selected = np.selected === true;
  const ready = np.state === 'ready';
  const refused = np.confirm?.refused;
  const s = np.speed || {};
  const speed = th('prepare.basalt_native_speed', { a: raw(s.decode_tok_s?.[0] ?? '?'), b: raw(s.decode_tok_s?.[1] ?? '?'), c: raw(s.decode_tok_s?.[2] ?? '?'), d: raw(s.prefill_tok_s ?? '?'), e: raw(s.experts_gib ?? '?') });
  const route = np.route === 'patch'
    ? th('prepare.basalt_native_patch', { download: raw(fmtGb((np.download_bytes || 0) / 1e9)), write: raw(fmtGb((np.write_bytes || 0) / 1e9)) })
    : th('prepare.basalt_native_full', { download: raw(fmtGb((np.download_bytes || 0) / 1e9)) });
  const status = selected ? t('prepare.basalt_native_selected') : ready ? t('prepare.basalt_native_ready') : route;
  const relation = selected ? '' : `<p class="t-meta">${np.same_model ? t('prepare.basalt_native_same') : t('prepare.basalt_native_different')}</p>`;
  const action = selected ? ''
    : ready && np.model_path ? `<div class="chips"><button class="btn btn-primary sm" data-action="prep-use-native">${ico('start', true)}${t('prepare.basalt_native_choose')}</button></div>`
    : ready ? `<div class="chips"><button class="btn btn-primary sm" data-action="prep-get-pack">${ico('plus', true)}${t('prepare.basalt_native_add')}</button></div>`
    : `<div class="chips"><button class="btn btn-primary sm" data-action="prep-get-pack">${ico('download', true)}${t('prepare.basalt_native_get')}</button></div>`;
  return `<div class="notice">${ico('download')}<div class="grow"><p class="t-item">${esc(np.model_name || t('prepare.basalt_native_title'))} · ${esc(fmtGb((np.size_bytes || 0) / 1e9))}</p>
    ${relation}
    <p class="t-meta">${speed}</p>
    <p class="t-meta">${status}</p>
    <p class="t-meta">${th('prepare.basalt_native_requires', { requires: np.requires || '' })}</p>
    ${refused ? `<p class="t-meta">${esc(msgText(refused))}</p>` : action}</div></div>`;
}

/** The native Strata package a plan prepares (issues #75 and #94): the main pack and the folder its companions belong in,
 *  with the one action that helps when a file is missing — open the model folder. A selection that named a companion of
 *  the pack says so in the plan's own warnings (`strata_sidecar_chosen`), worded by the catalogs. */
function strataPackageBlock(plan) {
  const np = plan?.q4?.native_package;
  if (!np) return '';
  return `<div class="notice">${ico('folder')}<div class="grow"><p class="t-item mono">${esc(np.pack || '')}</p>
    <p class="t-meta mono">${esc(np.dir || '')}</p>
    <p class="t-meta">${t('prepare.strata_folder_hint')}</p>
    <div class="chips"><button class="btn btn-outline sm" data-action="prep-open-folder">${ico('folder', true)}${t('act.open_model_folder')}</button></div></div></div>`;
}

export function planHtml(plan) {
  if (!plan) return '';
  // The links of the plan's own files (issue #80): model file first, companions after it, on the source
  // the plan chose. Built from what the plan already carries (repo, revision, downloads, source order),
  // so nothing is probed or fetched for the button to work. A plan with no repository or no revision
  // has no link, and then no button is drawn at all.
  const links = downloadLinks(plan);
  const src = planFirstSource(plan);
  const srcName = src?.kind === 'modelscope' ? t('prepare.source_modelscope') : t('prepare.source_huggingface');
  const msChosen = planSource(plan) === 'modelscope';
  const hfLinks = msChosen ? huggingFaceLinks(plan) : [];
  const fbName = hfLinks.length ? t('prepare.source_huggingface') : '';
  return `<dl class="stat-grid">
    <div class="stat"><span class="t-meta">${t('common.to_download')}</span><b>${fmtGb(plan.download_gb)}</b></div>
    <div class="stat"><span class="t-meta">${t('prepare.reuse_as_is')}</span><b>${fmtGb(plan.reuse_gb)}</b></div>
    ${plan.q4 ? `<div class="stat"><span class="t-meta">${t('common.to_write_converted_files')}</span><b>${fmtGb((plan.confirm?.write_bytes || 0) / 1e9)}${plan.q4.write_exact ? '' : t('prepare.approx')}</b></div>` : ''}
    ${plan.q4?.ram ? `<div class="stat"><span class="t-meta">${t('prepare.free_memory_needed')}</span><b>${th('prepare.about_gb_now', { need_gb: raw(plan.q4.ram.need_gb.toFixed(0)), GB: raw(plan.q4.ram.free_gb == null ? t('common.unknown') : `${plan.q4.ram.free_gb.toFixed(1)} GB`) })}</div>` : ''}
    <div class="stat"><span class="t-meta">${t('prepare.space_needed_approx')}</span><b>${fmtGb(plan.disk_needed_gb)}</b></div>
    <div class="stat"><span class="t-meta">${th('prepare.free_on', { slice: driveLetter(plan.library_root) })}</span><b>${fmtGb(plan.free_gb)}</b></div>
  </dl>
  <ul class="items">${plan.downloads.map((d) => `<li>${ico(d.reuse ? 'link' : 'download', true)}<span class="grow"><span class="t-item mono">${esc(d.name)}</span><span class="t-meta">${d.reuse ? t('prepare.already_here_fingerprint_matches_reused') : t('prepare.needs_download')}</span></span><span class="badge ${d.reuse ? 'sage' : 'mist'}">${d.reuse ? t('common.reuse') : t('prepare.download')} · ${fmtGb(d.size_gb)}</span></li>`).join('')}
  ${plan.engine_install.needed ? `<li>${ico('engine-llama', true)}<span class="grow"><span class="t-item">${esc(plan.engine_install.label)}</span><span class="t-meta">${t('prepare.the_engine_that_runs_this')}${hint('engine', t('prepare.what_is_an_engine'))}</span></span><span class="badge mist">${t('prepare.download_mb', { size_mb: plan.engine_install.size_mb })}</span></li>` : ''}</ul>
  ${links.length ? `<div class="chips"><button class="btn btn-outline sm" data-action="prep-copy-links">${ico('copy', true)}${t('prepare.copy_download_links')}</button>${hfLinks.length ? `<button class="btn btn-ghost sm" data-action="prep-copy-hf-links">${ico('copy', true)}${t('prepare.copy_huggingface_links')}</button>` : ''}</div>
  <p class="t-meta">${th('prepare.current_source_line', { source: raw(esc(srcName)), endpoint: raw(esc(src?.endpoint || '')) })}${msChosen ? ` ${t('prepare.modelscope_new_fallback')}` : ''}${hfLinks.length ? ` ${th('prepare.fallback_line', { source: raw(esc(fbName)) })}` : ''}</p>` : ''}
  ${plan.q4?.steps_detail?.length ? `<ul class="items">${plan.q4.steps_detail.map((s) => `<li>${ico('info', true)}<span class="t-meta">${esc(s)}</span></li>`).join('')}</ul>` : ''}
  ${multimodalHtml(plan)}
  ${noticesHtml(plan)}
  ${plan.q4?.warnings?.length ? `<div class="notice">${ico('warning')}<span>${esc(msgText(plan.q4.warnings[0]))}</span></div>` : ''}
  ${plan.confirm?.required ? `<div class="notice">${ico('lock')}<span>${t('prepare.this_step_is_large_youll')}</span></div>` : ''}
  ${plan.problems.length ? `<div class="notice">${ico('warning')}<div class="grow"><p class="t-item">${esc(msgText(plan.problems[0]))}</p><div class="chips"><button class="btn btn-primary sm" data-action="prep-focus-loc">${t('prepare.change_location')}</button><button class="btn btn-outline sm" data-action="goto" data-to="models">${t('prepare.choose_smaller_file')}</button></div></div></div>` : ''}`;
}

export function volumeOptions(sel) {
  const vols = S.hw?.volumes || [];
  // A library chosen earlier (or set in settings) may not be one of the "<drive>:\Plinth" defaults; keep it selectable.
  const own = sel && !vols.some((v) => `${v.mount}Plinth` === sel) ? `<option value="${esc(sel)}" selected>${th('prepare.current_location', { sel })}</option>` : '';
  return own + vols.map((v) => `<option value="${esc(v.mount)}Plinth"${sel === `${v.mount}Plinth` ? ' selected' : ''}>${th('prepare.plinth_free', { mount: v.mount, free_gb: raw(fmtGb(v.free_gb)), media: mediaLabel(v.media) })}</option>`).join('');
}

export const planKeyOf = (cur, root = P.root || S.settings?.library_root) => (cur ? `${cur.repo}|${cur.file}|${cur.revision}|${cur.engine}|${root}|${S.settings?.mock_fail}|${S.library.length}` : '');

/** The loading note of the plan preview: no plan yet (or a different engine's), while the request runs. */
function planLoadingBlock() {
  return `<div class="notice" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${t('prepare.making_plan')}</p><p class="t-meta">${t('prepare.making_plan_hint')}</p></div></div>`;
}

/** Drops the cached plan and error (a new choice, a finished pack run): the next ensurePlan makes a fresh one. */
export function invalidatePlan() {
  P.plan = null; P.key = ''; P.err = null; P.errObj = null; P.errKey = ''; P.flight = null; P.token += 1;
}

export async function ensurePlan(force = false) {
  const cur = S.current;
  if (!cur) { invalidatePlan(); return null; }
  const root = P.root || S.settings?.library_root;
  const key = planKeyOf(cur, root);
  if (!force && key === P.key) return P.plan;
  if (!force && P.err && key === P.errKey) return null;
  // One request per key: a re-render during the flight joins it instead of starting another (issue #76).
  if (P.flight && P.flight.key === key && !force) return P.flight.promise;
  const token = ++P.token;
  // The cached plan describes the previous choice, not this key: drop it now, so the page shows the
  // loading state (and disabled buttons) instead of the old engine's plan while the new one is made.
  if (key !== P.key) P.plan = null;
  P.loading = true; P.err = null; P.errObj = null; P.errKey = '';
  const promise = (async () => {
    let plan, error;
    try { plan = await api.plan(cur.repo, cur.file, cur.engine, root, cur.revision); } catch (e) { error = e; }
    // A newer request (another engine, another location) has taken over: its answer is the page's, ours is dropped.
    if (token !== P.token) {
      if (planKeyOf(S.current) === key) return P.plan;
      // The caller asked about a choice the page has moved away from: hand it the current plan instead
      // of the stale answer it no longer needs.
      return P.flight && P.flight.key === planKeyOf(S.current) ? P.flight.promise : P.plan;
    }
    if (P.flight?.token === token) P.flight = null;
    if (error) {
      P.loading = false;
      P.err = error.message ?? String(error); P.errObj = error.coded || null; P.errKey = key; P.plan = null; P.key = '';
      render();
      return null;
    }
    P.plan = plan;
    // The key is published only now, together with the plan it describes.
    P.key = key;
    // The files are already here as an imported folder: use that, never download the same model again.
    const pl = plan?.preferred_local;
    if (pl && cur.repo !== pl) {
      toast(t('prepare.youve_already_imported_this_exact'), 'link');
      P.loading = false;
      await setCurrent({ repo: pl, file: plan.file, engine: cur.engine });
      P.key = '';
      return ensurePlan(true);
    }
    P.loading = false;
    return P.plan;
  })();
  P.flight = { key, token, promise };
  return promise;
}
export const currentPlan = () => P.plan;

export async function start(mode = 'prepare_and_start') {
  const plan = await ensurePlan(true);
  if (!plan) throw new Error(P.err || t('prepare.no_preparation_plan_available_yet'));
  if (!plan.ok) { const e = new Error(msgText(plan.problems[0])); e.plan = plan; throw e; }
  const nativeStart = mode === 'prepare_and_start' && plan.native_download;
  if (nativeStart?.start_problems?.length) throw new Error(msgText(nativeStart.start_problems[0]));
  const confirm = nativeStart?.start_confirm || plan.confirm;
  let confirmed = false;
  if (confirm?.required) {
    const yes = await confirmBig(confirm, { title: mode === 'download_only' ? t('prepare.there_is_a_lot_to') : t('prepare.this_preparation_is_large'), intro: confirm.reasons?.map(msgText).join(t('prepare.text_2')), ok: t('common.confirm_and_start') });
    if (!yes) throw new Error(t('prepare.not_started_you_cancelled_the'));
    confirmed = true;
  }
  const task = await api.run(plan.id, mode, confirmed);
  newRun(task, plan, mode);
  return task;
}

export async function render() {
  const cur = S.current;
  // A model in the library that has no Hub card (the native Basalt pack is one) is still a model to prepare: build the little the
  // page needs from the library row, so choosing it there starts it like any other.
  const libRow = librarySelection(cur);
  const c = selectedCard(cur) || (libRow ? { name: libRow.name, repo: libRow.repo, engines: ['basalt'], files: libRow.files } : null);
  const f = c && fileOf(c, cur.file);
  ensureDraftInfo(cur);
  const run = S.run;
  const busy = run && !run.finished && !run.error && !run.cancelled;
  if (!c) {
    el().innerHTML = `<div class="page-head"><div><p class="t-eyebrow">${t('prepare.eyebrow')}</p><h1 class="t-display" id="h-prepare" tabindex="-1">${t('common.prepare')}</h1></div></div>
      <section class="card"><p class="t-item">${t('common.no_model_chosen_yet')}</p><p class="t-meta">${t('prepare.pick_one_on_the_models')}</p><div><button class="btn btn-primary" data-action="goto" data-to="models">${ico('discover', true)}${t('common.choose_a_model')}</button></div>${partialsBlock()}</section>`;
    return;
  }
  if (!busy) {
    const pending = ensurePlan();
    if (P.loading && !P.plan) {
      // The plan is still being made: draw the page now with its loading state instead of holding a blank
      // preview until it lands (issue #76), then redraw once it settles.
      drawPlanPage(c, f, cur, run, busy, null);
      await pending;
      if (!P.loading) drawPlanPage(c, f, cur, run, busy, P.plan);
      return;
    }
    await pending;
  }
  drawPlanPage(c, f, cur, run, busy, busy ? run.plan : P.plan);
}

/** What the "automatic" line may claim about the file (issue #163 review): the header's own answer once it is read,
 *  `null` while it is being read, and `undefined` only when there is no file to read (the neutral text then says Plinth
 *  reads the header at the start). A fetched answer without a header is that same neutral case. */
function draftInfo(cur) {
  const key = `${cur.repo}|${cur.file}|${cur.revision || ''}|${cur.engine}`;
  if (P.mtpKey !== key) return null;
  if (P.mtp === undefined) return null;
  if (P.mtp === null || P.mtp.mtp_layers == null) return undefined;
  return P.mtp;
}

/** Reads the model file's own MTP facts once per model file and engine, the way the Parameters page does; the header
 *  of a file that is not here yet is not read, so nothing is downloaded and no new command is added. */
function ensureDraftInfo(cur) {
  if (!cur || cur.engine !== 'llama_cpp') return;
  const key = `${cur.repo}|${cur.file}|${cur.revision || ''}|${cur.engine}`;
  if (P.mtpKey === key) return;
  P.mtpKey = key;
  P.mtp = undefined;
  api.modelMtpInfo(cur.repo, cur.file, cur.revision)
    .then((m) => { if (P.mtpKey === key) { P.mtp = m; render(); } })
    .catch(() => { if (P.mtpKey === key) P.mtp = null; });
}

/** Speculative decoding on the Prepare page (issue #163): the same choice the Parameters page keeps, so it can be made
 *  before the first start. The engines that have no drafter of their own get no control. */
function draftField(cur, busy) {
  if (cur.engine !== 'llama_cpp' && cur.engine !== 'polystrata') return '';
  const llama = cur.engine === 'llama_cpp';
  const saved = savedDrafting(S.settings, cur.repo, cur.file);
  const files = llama ? draftFiles(S.library, cur.repo, cur.revision) : [];
  const state = draftState(cur.engine, saved.drafting, llama ? saved.draft_file : '', llama ? draftInfo(cur) : undefined);
  const label = llama
    ? { '': t('tuning.drafting_llama_auto'), mtp: t('tuning.drafting_llama_mtp'), off: t('tuning.drafting_llama_off') }
    : { '': t('tuning.drafting_auto_default'), mtp: t('tuning.drafting_mtp'), off: t('tuning.drafting_off') };
  const file = llama
    ? `<div class="field"><label for="draft_file">${t('tuning.draft_file')}</label><select class="input" id="draft_file" ${busy ? 'disabled' : ''}>
        <option value=""${saved.draft_file ? '' : ' selected'}>${t('tuning.draft_file_none')}</option>
        ${files.map((x) => `<option value="${esc(x.id)}"${saved.draft_file === x.id ? ' selected' : ''}>${esc(x.name)} · ${fmtGb(x.size_gb)}</option>`).join('')}
      </select></div>`
    : '';
  return `<div class="field"><label for="drafting">${t('tuning.speculative_decoding')}</label><select class="input" id="drafting" ${busy ? 'disabled' : ''}>${DRAFTING.map((k) => `<option value="${k}"${(saved.drafting || '') === k ? ' selected' : ''}>${esc(label[k] || k)}</option>`).join('')}</select>
    <p class="t-meta" id="draft-state">${esc(t(state.key, state.params))}</p></div>${file}`;
}

function drawPlanPage(c, f, cur, run, busy, plan) {
  const root = (plan?.library_root) || S.settings?.library_root;
  // The order the choices are listed in ([`plinth_engines::recommend`]): the plan's (made by the backend) or the card's. The last entry is
  // llama.cpp, labelled as the fallback, and each choice says why it is there.
  const order = plan?.engine_order || c.engine_order || [];
  const engReason = order.find((x) => x.engine === cur.engine);
  // The same identity the downloaded list leads with (issue #84): the model's own name, the file it
  // comes from in smaller text, and the quantization as a tag.
  const ident = libraryIdentity({ repo: c.repo, name: c.name, files: c.files }, c.name);
  const fileName = f?.name || ident.secondary;
  const quant = quantLabel(f?.quant || ident.quant);
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${t('prepare.eyebrow')}</p><h1 class="t-display" id="h-prepare" tabindex="-1">${t('common.prepare')}</h1></div>
    <p class="t-meta">${t('prepare.four_steps_check_download_or')}</p>
  </div>
  ${stagesHtml(run, 'prepare')}
  <div class="grid g-2">
    <section class="card" aria-labelledby="h-plan">
      <header><h2 class="t-card" id="h-plan">${t('prepare.what_to_prepare')}</h2>${f ? verdictBadge(f.verdict) : ''}</header>
      <div class="hl-row"><span class="thumb th-sand">${ico('engine-llama')}</span><div class="grow"><p class="t-item model-name" title="${esc(ident.name)}">${esc(ident.name)}</p><p class="t-meta mono model-sub" title="${esc(fileName)}">${esc(fileName)}</p><div class="file-tags"><span class="badge mist plain" title="${ta('glossary.quant.name')}">${esc(quant)}</span><span class="t-meta">${esc(c.repo)}</span></div></div><button class="btn btn-ghost sm" data-action="goto" data-to="models">${ico('discover', true)}${t('prepare.change')}</button></div>
      <div class="field"><label for="eng">${t('common.engine')} ${hint('engine', '?')}</label><select class="input" id="eng" ${busy ? 'disabled' : ''}>${c.engines.map((id) => { const o = order.find((x) => x.engine === id); return `<option value="${id}"${cur.engine === id ? ' selected' : ''}>${esc(ENGINE_NAME[id] || id)}${o?.fallback ? ` (${t('studio.engine_fallback')})` : ''}</option>`; }).join('')}</select>${engReason ? `<p class="t-meta">${esc(msgText(engReason.reason))}</p>` : ''}</div>
      ${draftField(cur, busy)}
      ${noticesHtml(plan)}
      ${multimodalHtml(plan, true)}
      <div class="field"><label for="loc">${t('common.location')} <span class="hint">${t('prepare.models_and_temporary_download_files')}</span></label><select class="input" id="loc" ${busy ? 'disabled' : ''}>${volumeOptions(root)}</select></div>
      <div class="chips">
        <button class="btn btn-primary" id="btn-run" data-action="prep-run" data-mode="prepare_and_start" ${busy || !plan || !plan.ok ? 'aria-disabled="true"' : ''} ${P.loading && !plan ? 'disabled' : ''}>${ico('start', true)}${t('common.prepare_and_start')}</button>
        <button class="btn btn-outline" data-action="prep-run" data-mode="download_only" ${busy || !plan || !plan.ok ? 'aria-disabled="true"' : ''} ${P.loading && !plan ? 'disabled' : ''}>${ico('download', true)}${t('prepare.download_only')}</button>
      </div>
      ${P.loading && !plan ? planLoadingBlock() : ''}
      ${P.err ? errorBlock(P.errObj || { what: t('prepare.cant_build_a_plan_yet'), why: P.err, next: [{ label: t('common.choose_a_model'), action: 'choose-file' }] }, PLAN_ERROR_ACTIONS) : ''}
    </section>
    <section class="card" aria-labelledby="h-prev">
      <header><h2 class="t-card" id="h-prev">${t('prepare.plan_preview')}</h2>${plan ? `<span class="badge ${plan.ok ? 'sage' : 'sand'}">${plan.ok ? t('prepare.ready_to_start') : t('prepare.not_enough_space')}</span>` : ''}</header>
      ${run ? `<div class="run-block">${runBlock(run)}</div>` : ''}
      ${partialsBlock()}
      ${nativePackBlock(plan)}
      ${strataPackageBlock(plan)}
      ${S.planRead ? planReadBlock(S.planRead) : ''}
      ${!plan && P.loading ? planLoadingBlock() : ''}
      ${planHtml(plan)}
    </section>
  </div>
  <section class="card" aria-labelledby="h-steps"><header><h2 class="t-card" id="h-steps">${t('prepare.what_each_step_does')}</h2></header>${stepNotes(run)}</section>`;
  applyVars(el());
}

/**
 * Moves the bars of a running prepare (or the plan read) in place and returns true when every bar the run needs is
 * already on the page, so the caller can skip the full re-render (issue #70). A step that just started, paused or
 * finished changes the page's shape (bar, buttons, notices), so the caller redraws once for it.
 */
export function patchRun(root, run, planRead) {
  const r = root || el();
  if (!r) return false;
  let ok = true;
  const dl = run?.steps?.download, cv = run?.steps?.convert;
  if (dl && dl.state && dl.state !== 'todo' && dl.bytes_total) {
    const bar = r.querySelector('#prep-dl-bar');
    if (!patchBar(bar, dl.pct)) ok = false;
    else patchText(r.querySelector('#prep-dl-text'), `${fmtGb((dl.bytes_done || 0) / 1e9)} / ${fmtGb(dl.bytes_total / 1e9)}${dl.state === 'running' && dl.rate_bps ? t('prepare.left', { rate_bps: fmtRate(dl.rate_bps), eta_s: fmtEta(dl.eta_s) }) : dl.state === 'paused' ? t('prepare.paused') : ''}`);
  } else if (r.querySelector('#prep-dl-bar')) ok = false;
  if (cv && cv.state === 'running' && cv.bytes_total) {
    if (!patchBar(r.querySelector('#prep-cv-bar'), cv.pct)) ok = false;
    else patchText(r.querySelector('#prep-cv-text'), t('prepare.processed', { e9: fmtGb((cv.bytes_done || 0) / 1e9), e92: fmtGb(cv.bytes_total / 1e9) }));
  } else if (r.querySelector('#prep-cv-bar')) ok = false;
  const pr = planRead ?? S.planRead;
  if (pr) {
    if (!patchBar(r.querySelector('#prep-read-bar'), pr.pct)) ok = false;
    else patchText(r.querySelector('#prep-read-text'), t('prepare.reading_bytes', { done: fmtGb((pr.bytes_done || 0) / 1e9), total: fmtGb((pr.bytes_total || 0) / 1e9) }));
  } else if (r.querySelector('#prep-read-bar')) ok = false;
  return ok;
}

export function update(what) {
  if (what === 'run') {
    // the native pack task is not the prepare run: once it finished, the plan is made again and shows the pack ready
    if (S.run?.finished && S.run.mode === 'pack_only') P.key = '';
    // A tick that only moves a bar stays in place (issue #70); a step change redraws the page once.
    const run = S.run, busy = run && !run.finished && !run.error && !run.cancelled;
    if (busy && patchRun(el(), run, S.planRead)) return;
    const sy = $('#main').scrollTop; render().then(() => { $('#main').scrollTop = sy; });
  }
  else if (what === 'plan') {
    if (S.planRead && patchRun(el(), S.run, S.planRead)) return;
    render();
  }
  // The library arrived after this page was drawn (issue #137): a selection whose row was not known yet is known now, and
  // the plan key carries the library's size, so the page (and its plan) is made again. `partials` is the leftover
  // `.part.json` list the backend answered with (issue #130).
  else if (what === 'current' || what === 'refresh' || what === 'library' || what === 'partials') render();
}

export const actions = {
  async 'prep-run'(b) {
    try { await start(b.dataset.mode); update('run'); } catch (e) { bad(b, e.message); if (e.plan) render(); }
  },
  async 'prep-retry'() { try { await start(S.run?.mode || 'prepare_and_start'); } catch (e) { toast(e.message, 'error'); } },
  async 'prep-pause'() { const d = S.run.steps.download; await api.downloadPause(S.run.task_id, d.state !== 'paused'); },
  async 'prep-cancel'() { await api.downloadCancel(S.run.task_id); },
  async 'prep-vision-fetch'() {
    // The offer: fetch the projector the repository ships, through the existing download path — `downloadStart`
    // plans the current model (its plan already carries the projector beside the weights) and runs it
    // download-only, so no new download code exists for this one file.
    if (P.visionFetch === 'busy') return;
    const cur = S.current;
    if (!cur) return;
    P.visionFetch = 'busy';
    render();
    try {
      const r = await api.downloadStart(cur.repo, cur.file, cur.engine, P.plan?.library_root || S.settings?.library_root, false);
      newRun(r.task_id, r.plan, 'download_only');
      P.visionFetch = 'done';
    } catch (e) {
      P.visionFetch = 'error';
      toast(e.message, 'error');
    }
    render();
  },
  'prep-vision-later'() { P.visionFetch = 'later'; render(); },
  'prep-focus-loc'() { $('#loc')?.focus(); },
  async 'prep-copy-links'() {
    // The addresses of the plan's files on the chosen source, one per line, model file first (issue #80):
    // the user pastes them into a browser or a downloader, fetches through whatever works there, and adds
    // the files back with "import local files". Nothing is requested here and no source is simulated.
    const text = linksText(downloadLinks(P.plan));
    if (!text) return;
    await copyText(text);
    toast(t('prepare.download_links_copied', { count: text.split('\n').length }));
  },
  async 'prep-copy-hf-links'() {
    // The Hugging Face addresses of the same plan, offered beside a ModelScope-first choice: the
    // fallback the settings order names, copyable for the same manual path.
    const text = linksText(huggingFaceLinks(P.plan));
    if (!text) return;
    await copyText(text);
    toast(t('prepare.download_links_copied', { count: text.split('\n').length }));
  },
  async 'prep-open-folder'() {
    // Open the folder the model's own files are in: the pack's folder, where the PLE table and the tokenizer/ folder
    // belong (issues #75 and #94). The backend only opens the library and the folders Plinth itself imported from.
    const dir = modelFolder();
    if (!dir) return;
    try { await api.reveal(dir); } catch (e) { toast(e.message, 'error'); }
  },
  async 'prep-choose-ple'() {
    // Choose the PLE table file yourself (issue #62): the GGUF holding per_layer_token_embd.weight —
    // usually the last shard of a multi-shard model. The backend validates it (exists, holds the
    // tensor) before saving it for this model; a file without it is refused with the PLE message.
    const cur = S.current;
    if (!cur) return;
    const picked = await api.pickPleFile();
    if (!picked) return;
    const root = S.settings?.library_root || '';
    const rel = picked.startsWith(root) ? picked.slice(root.length).replace(/^[\\/]+/, '').replace(/\\/g, '/') : picked;
    const id = idOf(cur.repo, cur.file, cur.revision) || rel;
    try {
      await api.setModelSettings(id, { ple_gguf: rel });
    } catch (e) { toast(e.message, 'error'); return; }
    invalidatePlan();
    render();
  },
  async 'prep-use-native'() {
    const np = P.plan?.q4?.native_pack;
    if (!np?.model_repo || !np?.model_file) return;
    await setCurrent({ repo: np.model_repo, file: np.model_file, engine: 'basalt' });
    go('prepare');
  },
  async 'prep-get-pack'() {
    const plan = P.plan;
    const np = plan?.q4?.native_pack;
    if (!np || np.selected === true) return;
    if (np.state === 'ready' && np.model_path) return;
    if (S.run && !S.run.finished && !S.run.error && !S.run.cancelled) return;
    if (np.confirm?.refused) { toast(msgText(np.confirm.refused), 'error'); return; }
    const yes = await confirmBig(np.confirm, { title: t('prepare.basalt_native_title'), intro: t('prepare.basalt_native_confirm'), ok: t('common.confirm_and_start') });
    if (!yes) return;
    try {
      const task = await api.basaltPack(plan.id, true);
      newRun(task, plan, 'pack_only');
      render();
    } catch (e) { toast(e.message, 'error'); }
  },
};

export async function onChange(e) {
  // setCurrent notifies 'current', which redraws this page and starts the one plan for the new choice
  // (joined in flight by ensurePlan); the handler itself starts nothing more (issue #76).
  if (e.target.id === 'loc') { P.root = e.target.value; await api.setSettings({ library_root: P.root }); render(); }
  if (e.target.id === 'eng') { await setCurrent({ ...S.current, engine: e.target.value }); }
  // Speculative decoding (issue #163): kept where the Parameters page keeps it, so the next start (and a restart) uses it.
  if (e.target.id === 'drafting' || e.target.id === 'draft_file') {
    const cur = S.current;
    if (!cur) return;
    const patch = e.target.id === 'drafting'
      ? { drafting: e.target.value, ...(e.target.value === 'off' ? { draft_file: '' } : {}) }
      : { draft_file: e.target.value, ...(e.target.value ? { drafting: 'mtp' } : {}) };
    try { await saveDraftChoice(cur.repo, cur.file, patch); } catch (err) { toast(err.message, 'error'); }
    render();
  }
}
