// Prepare: check, download or reuse, convert, launch. Also exports the run view the tutorial reuses.
import { $, esc, ico, toast, bad, go, fmtGb, fmtRate, fmtEta, gb, verdictBadge, hint, errorBlock, applyVars, patchBar, patchText, confirmBig, confirmDialog, copyText, ENGINE_NAME, quantLabel, mediaLabel, driveLetter, appControlNotice } from '../util.js';
import { spacePanel, spaceRows } from '../prepare-space.js';
import { phaseOf, transferView, fmtBps, fmtBytes } from '../downloadphase.js';
import { downloadLinks, huggingFaceLinks, linksText, planFileSource, planFirstSource, planSource } from '../links.js';
import { S, selectedCard, librarySelection, fileOf, newRun, setCurrent, notify, isRunningSelection, buildKeyOf, buildsArray, parseBuilds, buildRoles, invalidateInstancesScope } from '../store.js';
import { liveDownloads } from '../store.js';
import { duplicateOf } from '../downloadreg.js';
import { launchNotice } from '../launchcheck.js';
import { idOf, dropFits } from '../hub.js';
import { visionState } from '../visionstate.js';
import { api } from '../api.js';
import { fileRoleKey, libraryIdentity } from '../modelidentity.js';
import { prepareQengError } from '../prepare-guidance.js';
import { t, th, ta, lz, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=prepare]');
// The plan cache: `key` is the last *settled* key (the plan, or the failure, it describes), `flight` the one
// request in the air for a key, and `token` decides which answer may still land. A key is only ever published
// with its plan in hand, never before the request returns (issue #76).
// The buttons a coded failure of this page can offer (see `errors::default_next` and `plan_q4`): the next step for a
// native package whose companions are missing is opening the model folder (issues #75 and #94).
export const PLAN_ERROR_ACTIONS = { open_params: 'open-params', retry: 'prep-retry', retry_launch: 'prep-retry', open_settings: 'open-settings', open_logs: 'open-logs', choose_location: 'prep-focus-loc', choose_file: 'choose-file', choose_ple: 'prep-choose-ple', open_model_folder: 'prep-open-folder' };
// A plan failure only refreshes the plan: never route its retry through start() (which may launch a run).
const PLAN_FAILURE_ACTIONS = { ...PLAN_ERROR_ACTIONS, retry: 'prep-replan', retry_launch: 'prep-replan' };
const P = { plan: null, key: '', flight: null, token: 0, loading: false, err: null, errObj: null, errKey: '', root: null, visionFetch: null };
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

/** The source the transfer is about to reach, or is using: the endpoint the backend named, else the plan's first
 *  source. `kind` is the registry behind it (the backend matches it against the settings' source plan, issue #80). */
function sourceOf(run, dl) {
  const first = planFirstSource(run?.plan) || planFirstSource({ source_plan: S.settings?.source_plan });
  const endpoint = (dl?.endpoint || '').trim() || (first?.endpoint || '').trim();
  const kind = dl?.source || first?.kind || 'huggingface';
  return { name: t(kind === 'modelscope' ? 'prepare.source_modelscope' : 'prepare.source_huggingface'), endpoint };
}

/** The words of one download phase (issue #228): exactly the phase the backend reported, never a guess. */
function phaseLabel(run, dl, phase) {
  const src = sourceOf(run, dl);
  switch (phase) {
    case 'queued': return t('prepare.phase_queued');
    case 'connecting': return src.endpoint
      ? th('prepare.phase_connecting', { source: raw(esc(src.name)), endpoint: raw(esc(src.endpoint)) })
      : th('prepare.phase_connecting_bare', { source: raw(esc(src.name)) });
    case 'engine': return t('prepare.phase_engine');
    case 'verifying': return t('prepare.phase_verifying');
    case 'importing': return t('prepare.phase_importing');
    case 'retrying': return t('prepare.phase_retrying');
    case 'paused': return t('prepare.phase_paused');
    case 'failed': return t('common.failed');
    case 'cancelled': return t('prepare.phase_cancelled');
    case 'done': return t('prepare.done');
    default: return t('prepare.phase_downloading');
  }
}

/** Bytes, percent, speed and ETA of a transfer, each state said in words: `calculating`, an explicit "—", or the
 *  stalled note — never an empty part (issue #228). Used for the first draw and for every in-place patch. */
function dlLine(dl, now = Date.now()) {
  const v = transferView(dl, now);
  const amount = v.hasTotal ? `${fmtBytes(v.done)} / ${fmtBytes(v.total)}` : v.done > 0 ? fmtBytes(v.done) : '—';
  const pct = v.percent == null ? '' : ` (${v.percent}%)`;
  const speed = v.speed.state === 'ok' ? fmtBps(v.speed.bps) : v.speed.state === 'calculating' ? t('prepare.speed_calculating') : v.speed.state === 'stalled' ? t('prepare.stalled') : '—';
  const eta = v.eta.state === 'ok' ? t('prepare.eta_left', { eta_s: fmtEta(v.eta.seconds) }) : v.eta.state === 'calculating' ? t('prepare.eta_calculating') : '—';
  return `${amount}${pct} · ${speed} · ${eta}`;
}

/** The download step's own block: the phase the backend reported, its bar (a percent is drawn even when the total is
 *  not known), the amounts and the retry note. */
export function downloadBlock(run, dl = run?.steps?.download) {
  if (!dl || !dl.state || dl.state === 'todo') return '';
  // The run failed later. The transfer itself already finished or reused the local file.
  const phase = run.error?.step === 'launch' && ['done', 'skipped'].includes(dl.state) ? 'done' : phaseOf(run);
  const v = transferView(dl);
  const src = sourceOf(run, dl);
  const bar = v.pct != null
    ? `<div class="bar${phase === 'paused' ? ' paused' : ''}" id="prep-dl-bar" data-p="${v.pct.toFixed(3)}" data-phase="${esc(phase)}" role="progressbar" aria-valuenow="${v.percent ?? 0}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('prepare.download_progress')}"><i></i></div>`
    : '';
  // The note belongs to the retrying phase: once bytes flow again, a step that still carries the last note must not
  // keep saying it is retrying while the badge says downloading.
  const retry = phase === 'retrying' ? dl.retry : null;
  const retryLine = retry
    ? `<p class="t-meta" id="prep-dl-retry">${ico('warning', true)}${th('prepare.retry_line', { from: raw(esc(retry.from || '')), to: raw(esc(retry.to || '')), reason: raw(esc(retry.reason || '')) })}</p>`
    : '';
  const source = `${t('common.source')} ${src.endpoint ? esc(src.endpoint) : esc(src.name)}${dl.source === 'modelscope' && src.endpoint ? ` (${esc(t('prepare.source_modelscope'))})` : ''}${dl.switched && !dl.smart_source && phase !== 'retrying' ? t('prepare.switched_to_the_official_source') : ''} ${hint('mirror', '?')}`;
  return `<div class="dl-block">
    <div class="split"><span class="badge mist plain" id="prep-dl-phase" data-phase="${esc(phase)}">${phaseLabel(run, dl, phase)}</span><span class="t-meta mono">${esc(dl.file || '')}</span></div>
    ${bar}
    <div class="split t-meta"><span id="prep-dl-text">${esc(dlLine(dl))}</span><span id="prep-source" data-endpoint="${esc(dl.endpoint || '')}">${source}</span></div>
    ${dl.smart_source ? `<p class="t-meta" id="prep-smart-source" data-code="${esc(dl.smart_source.code)}">${dl.smart_cross ? `${t('smart_source.cross')} · ` : ''}${esc(msgText(dl.smart_source))}</p>` : ''}
    ${retryLine}
  </div>`;
}

/** Progress and plain-words state for the running step; used by the screen and the tutorial. */
export function runBlock(run, ctl = true) {
  if (!run) return '';
  const cur = STEPS.find(([k]) => ['running', 'paused', 'error', 'cancelled'].includes(run.steps[k].state)) || [...STEPS].reverse().find(([k]) => run.steps[k].state !== 'todo');
  const s = cur ? run.steps[cur[0]] : null;
  const dl = run.steps.download;
  let html = '';
  if (run.error) {
    html += run.error.step === 'launch' ? launchNotice(run.error, { downloaded: true }) : errorBlock(run.error, PLAN_ERROR_ACTIONS);
  } else if (run.cancelled) {
    html += `<div class="notice">${ico('info')}<span>${t('prepare.cancelled_what_was_already_downloaded')}</span></div>`;
  } else if (run.finished) {
    html += `<div class="notice ok-note">${ico('success')}<span>${run.mode === 'prepare_and_start' ? t('prepare.ready_the_model_has_started') : t('prepare.files_downloaded_and_verified')}</span></div>`;
  } else if (s) {
    html += `<div class="notice">${ico('loader').replace('class="icon', 'class="icon spin')}<span>${esc(s.message ? msgText(s.message) : t('prepare.one_moment'))}</span></div>`;
  }
  html += downloadBlock(run, dl);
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
export function partialsBlock() {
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

/** The selected main file's explicit GGUF architecture, as a display hint. An exact library row wins because the
 *  backend read that header; otherwise the card's own file or its GGUF architecture is used. Never guessed from a name. */
function roleFileOf(cur, c, f) {
  const listed = (librarySelection(cur)?.files || []).find((x) =>
    (cur?.library_id && x.id === cur.library_id) ||
    (x.name === (cur?.file || '') && (x.kind || 'model') === 'model'));
  if (listed) return listed.gguf_arch ? listed : null;
  if (f?.gguf_arch) return f;
  if (c?.arch && (!f?.kind || f.kind === 'model') && /\.gguf$/i.test(String(f?.name || cur?.file || ''))) return { kind: 'model', gguf_arch: c.arch };
  return null;
}

/** The model's purpose from an explicit GGUF architecture only (OCR / image generation). A display hint: it never
 *  refuses a model, chooses an engine, or changes a launch. Unknown architectures show nothing here. */
export function purposeNotice(file) {
  const role = fileRoleKey(file);
  if (role === 'assets.file_role_ocr') {
    return `<div class="notice" id="model-purpose-ocr">${ico('eye')}<div class="grow"><p class="t-item">${esc(t('assets.file_role_ocr'))}</p><p class="t-meta">${esc(t('prepare.role_ocr_hint'))}</p></div></div>`;
  }
  if (role === 'assets.file_role_image') {
    return `<div class="notice" id="model-purpose-image">${ico('assets')}<div class="grow"><p class="t-item">${esc(t('assets.file_role_image'))}</p><p class="t-meta">${esc(t('prepare.role_image_hint'))}</p></div></div>`;
  }
  return '';
}

/** What the engine of this run says it can read, as the plan carries it (issue #282): a plan is made before anything
 *  runs, so the answer is unknown — and unknown is never worded as "on" or as "text only". */
export function runVisionText(run) {
  switch (run?.engine) {
    case 'text_and_images': return t('prepare.run_vision_images');
    case 'text': return t('prepare.run_vision_text');
    default: return t('prepare.run_vision_unknown');
  }
}

/** The multimodal state of the plan (issue #73): 图文 when the model understands images, 仅文本 otherwise,
 *  and the missing-projector warning for a vision model whose files hold no mmproj. A native pack never
 *  warns about a projector — and it is never called a vision pack because of its extension either (issue #282):
 *  a pack with no tower, one nobody could read and one the user turned off are three different sentences.
 *  The request and what the engine of a run says are two facts, so both lines are drawn. */
export function multimodalHtml(plan, withOffer = false) {
  const s = plan?.multimodal || {};
  const st = visionState(s);
  const missing = Boolean(s.understands_images && !s.turned_off && !s.projector_present && s.kind !== 'native_pack');
  const key = st === 'native_pack_no_tower' ? 'task.native_pack_no_tower'
    : st === 'native_pack_unknown' ? 'task.native_pack_unknown'
      : st === 'native_pack_off' ? 'task.native_pack_off'
        : missing ? 'task.vision_without_projector'
          : s.understands_images ? 'task.text_vision' : 'task.text_only';
  const label = t(key);
  let html = `<div class="notice">${ico(s.understands_images ? 'eye' : 'eye-off')}<div class="grow"><p class="t-item">${esc(label)}</p>${plan?.run_vision ? `<p class="t-meta">${esc(runVisionText(plan.run_vision))}</p>` : ''}</div></div>`;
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

/** The explicit PLE table choice of a Strata GGUF launch (item 429): choosing is explicit, cancelling changes
 *  nothing, and clearing returns to the model's own shard or the ordinary missing-shard refusal. */
function pleChoiceBlock(cur, plan) {
  if (!cur || cur.engine !== 'strata' || !/\.gguf$/i.test(String(cur.file || ''))) return '';
  const chosen = plan?.q4?.ple_table || '';
  const busy = S.run && !S.run.finished && !S.run.error && !S.run.cancelled;
  return `<div class="notice" id="ple-429"><div class="grow"><p class="t-item">${t('prepare.ple_title')}</p>
    <p class="t-meta" id="ple-429-help">${esc(t('prepare.ple_help'))}</p>
    ${chosen ? `<p class="t-meta mono">${esc(chosen)}</p>` : ''}
    <div class="chips"><button class="btn btn-outline sm" data-action="prep-choose-ple" ${busy ? 'aria-disabled="true"' : ''}>${ico('folder', true)}${t('prepare.ple_choose')}</button><button class="btn btn-ghost sm" data-action="prep-clear-ple" ${busy ? 'aria-disabled="true"' : ''}>${t('prepare.ple_clear')}</button></div></div></div>`;
}

function pleModelId() {
  const cur = S.current;
  if (!cur) return null;
  return cur.library_id || idOf(cur.repo, cur.file, cur.revision) || null;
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

/** The registry name as the catalogs word it. */
const sourceName = (kind) => (kind === 'modelscope' ? t('prepare.source_modelscope') : t('prepare.source_huggingface'));
/** A fallback reason in the person's language; an unknown code is shown as "could not be verified". */
const FALLBACK_TEXT = {
  file_not_listed: 'prepare.fallback_file_not_listed',
  size_mismatch: 'prepare.fallback_size_mismatch',
  sha256_mismatch: 'prepare.fallback_sha256_mismatch',
  no_digest_to_compare: 'prepare.fallback_no_digest_to_compare',
  authority_has_no_digest: 'prepare.fallback_authority_has_no_digest',
  listing_empty: 'prepare.fallback_listing_empty',
  listing_failed: 'prepare.fallback_listing_failed',
};
const fallbackText = (reason) => t(FALLBACK_TEXT[String(reason || '').split(':')[0]] || 'prepare.fallback_unknown');
/** Which registry supplies this file, and — when it is not the one the order preferred — why. */
function fileSourceLine(plan, d) {
  if (String(plan?.repo || '').startsWith('local/')) return '';
  const source = sourceName(planFileSource(plan, d.name));
  if (!d.fallback) return th('prepare.file_source_line', { source });
  return th('prepare.file_fallback_line', { source, from_source: sourceName(d.fallback.from), reason: fallbackText(d.fallback.reason) });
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
  const hfLinks = msChosen && !plan.source_locked && !plan.smart_source_commit ? huggingFaceLinks(plan) : [];
  const fbName = hfLinks.length ? t('prepare.source_huggingface') : '';
  // A native pack can have a start-only prerequisite (missing NInfer build) while Download Only
  // stays available; show the refusal notice without turning plan.ok false.
  const shownProblems = plan.problems?.length ? plan.problems : (plan.native_download?.start_problems || []);
  return `<dl class="stat-grid">
    ${plan.space ? `<div class="stat"><span class="t-meta">${t('prepare_space.remaining')}</span><b>${plan.space.unknown_size ? t('common.unknown') : fmtBytes(plan.space.remaining)}</b></div>
    <div class="stat"><span class="t-meta">${t('prepare_space.resumed')}</span><b>${fmtBytes(plan.space.resumed)}</b></div>` : `
    <div class="stat"><span class="t-meta">${t('common.to_download')}</span><b>${fmtGb(plan.download_gb)}</b></div>
    <div class="stat"><span class="t-meta">${t('prepare.reuse_as_is')}</span><b>${fmtGb(plan.reuse_gb)}</b></div>`}
    ${plan.q4 ? `<div class="stat"><span class="t-meta">${t('common.to_write_converted_files')}</span><b>${fmtGb((plan.confirm?.write_bytes || 0) / 1e9)}${plan.q4.write_exact ? '' : t('prepare.approx')}</b></div>` : ''}
    ${plan.q4?.ram ? `<div class="stat"><span class="t-meta">${t('prepare.free_memory_needed')}</span><b>${th('prepare.about_gb_now', { need_gb: raw(plan.q4.ram.need_gb.toFixed(0)), GB: raw(plan.q4.ram.free_gb == null ? t('common.unknown') : `${plan.q4.ram.free_gb.toFixed(1)} GB`) })}</div>` : ''}
    ${plan.space ? '' : `
    <div class="stat"><span class="t-meta">${t('prepare.space_needed_approx')}</span><b>${fmtGb(plan.disk_needed_gb)}</b></div>
    <div class="stat"><span class="t-meta">${th('prepare.free_on', { slice: driveLetter(plan.library_root) })}</span><b>${plan.free_gb == null ? t('common.unknown') : fmtGb(plan.free_gb)}</b></div>`}
  </dl>
  ${plan.space?.resumed ? `<p class="t-meta">${t('prepare_space.upper')}</p>` : ''}
  <ul class="items">${plan.downloads.map((d) => `<li>${ico(d.reuse ? 'link' : 'download', true)}<span class="grow"><span class="t-item mono">${esc(d.name)}</span><span class="t-meta">${d.reuse ? t('prepare.already_here_fingerprint_matches_reused') : t('prepare.needs_download')}${fileSourceLine(plan, d) ? ` · ${esc(fileSourceLine(plan, d))}` : ''}</span></span><span class="badge ${d.reuse ? 'sage' : 'mist'}">${d.reuse ? t('common.reuse') : t('prepare.download')} · ${fmtGb(d.size_gb)}</span></li>`).join('')}
  ${plan.engine_install.needed ? `<li>${ico('engine-llama', true)}<span class="grow"><span class="t-item">${esc(plan.engine_install.label)}</span><span class="t-meta">${t('prepare.the_engine_that_runs_this')}${hint('engine', t('prepare.what_is_an_engine'))}</span></span><span class="badge mist">${plan.engine_install.download_available === false ? t('prepare.engine_missing') : t('prepare.download_mb', { size_mb: plan.engine_install.size_mb })}</span>${plan.engine_install.download_available !== false && (plan.engine_install.size_mb || 0) > 0 ? `<span class="t-meta eng-unpacked-note">${esc(t('prepare.engine_install_unpacked_note'))}</span>` : ''}</li>` : ''}</ul>
  ${links.length ? `<div class="chips"><button class="btn btn-outline sm" data-action="prep-copy-links">${ico('copy', true)}${t('prepare.copy_download_links')}</button>${hfLinks.length ? `<button class="btn btn-ghost sm" data-action="prep-copy-hf-links">${ico('copy', true)}${t('prepare.copy_huggingface_links')}</button>` : ''}</div>
  <p class="t-meta">${th('prepare.current_source_line', { source: raw(esc(srcName)), endpoint: raw(esc(src?.endpoint || '')) })}${hfLinks.length ? ` ${t('prepare.modelscope_new_fallback')}` : ''}${hfLinks.length ? ` ${th('prepare.fallback_line', { source: raw(esc(fbName)) })}` : ''}</p>
  ${Array.isArray(plan.source_notes) && plan.source_notes.length ? `<p class="t-meta">${plan.source_notes.map((n) => esc(th('prepare.source_note_line', { from: sourceName(n.from), to: sourceName(n.to), reason: fallbackText(n.reason) }))).join(' · ')}</p>` : ''}` : ''}
  ${plan.q4?.steps_detail?.length ? `<ul class="items">${plan.q4.steps_detail.map((s) => `<li>${ico('info', true)}<span class="t-meta">${esc(s)}</span></li>`).join('')}</ul>` : ''}
  ${multimodalHtml(plan)}
  ${noticesHtml(plan)}
  ${plan.q4?.warnings?.length ? `<div class="notice">${ico('warning')}<span>${esc(msgText(plan.q4.warnings[0]))}</span></div>` : ''}
  ${plan.confirm?.required ? `<div class="notice">${ico('lock')}<span>${t('prepare.this_step_is_large_youll')}</span></div>` : ''}
  ${shownProblems.length ? `<div class="notice">${ico('warning')}<div class="grow"><p class="t-item">${esc(msgText(shownProblems[0]))}</p><div class="chips">${shownProblems[0]?.code === 'qeng_ninfer_missing' ? `<button class="btn btn-primary sm" data-action="choose-engine">${ico('cpu', true)}${t('act.go_engines')}</button>` : `<button class="btn btn-primary sm" data-action="prep-focus-loc">${t('prepare.change_location')}</button><button class="btn btn-outline sm" data-action="goto" data-to="models/find">${t('prepare.choose_smaller_file')}</button>`}</div></div></div>` : ''}`;
}

export function volumeOptions(sel) {
  const vols = S.hw?.volumes || [];
  // The folder Plinth proposes on each disk, computed by the backend: `D:\Plinth` on Windows and the
  // person's `~/Plinth` on Unix, where the root volume is `/` and gluing the name onto it made `/Plinth`
  // (a folder only root can write, issue #289). A library chosen earlier stays selectable.
  const proposed = vols.map((v) => v.library).filter(Boolean);
  const own = sel && !proposed.includes(sel) ? `<option value="${esc(sel)}" selected>${th('prepare.current_location', { sel })}</option>` : '';
  return own + vols.filter((v) => v.library).map((v) => {
    // The free space beside the folder Plinth proposes is the folder's own, read by the backend where the
    // folder actually is (`library_free_gb`): the volume's cached figure is the disk's answer, and for the
    // person's home on another volume it was the root disk's number while the plan below used this folder's
    // own (#289). Unknown stays unknown - never another volume's figure.
    const label = v.library_free_gb == null
      ? th('prepare.library_free_unknown', { path: v.library, media: mediaLabel(v.media) })
      : th('prepare.library_free', { path: v.library, free_gb: raw(fmtGb(v.library_free_gb)), media: mediaLabel(v.media) });
    return `<option value="${esc(v.library)}"${sel === v.library ? ' selected' : ''}>${label}</option>`;
  }).join('');
}

/** The installed builds the engine list already carries for an engine, in the order the backend reported them. */
const buildsOf = (engine) => parseBuilds((S.engines || []).find((e) => e.id === engine)?.builds).builds;
const buildValueOf = (b) => typeof b === 'string' ? b : (b?.version != null && b?.backend != null ? `${b.version}-${b.backend}` : '');

/** What the engine list says about installed builds and the active/default one; a plan depends on it as much as on the selection. */
const engineInventoryKey = () => (S.engines || []).map((e) => [
  e?.id || '', e?.installed ? 1 : 0, e?.build || '', ...buildsArray(e?.builds).map(buildValueOf),
].join('~')).join(';');
const enginePlanKey = () => `${S.enginesRev ?? 0}:${engineInventoryKey()}`;
const planBuildOf = (plan) => buildKeyOf(plan?.selected_build || plan?.q4?.selected_build);
let knownEngines = '';

const SOURCE_ORDER_KINDS = {
  huggingface_only: ['huggingface'],
  huggingface_first: ['huggingface', 'modelscope'],
  modelscope_first: ['modelscope', 'huggingface'],
  modelscope_only: ['modelscope'],
};
const DEFAULT_MODELSCOPE_ENDPOINT = 'https://modelscope.cn';
/** The effective source order and endpoints the settings use for an unpinned plan (mirrors Settings::source_plan). */
function effectiveSourceKey(settings = S.settings) {
  const kinds = SOURCE_ORDER_KINDS[String(settings?.source_order || '').trim()] || SOURCE_ORDER_KINDS.huggingface_only;
  const hf = Array.isArray(settings?.endpoints) ? settings.endpoints : [];
  const configuredMs = Array.isArray(settings?.modelscope_endpoints) ? settings.modelscope_endpoints : [];
  const plan = [];
  for (const kind of kinds) {
    if (kind === 'huggingface') for (const endpoint of hf) plan.push(['huggingface', endpoint]);
    else for (const endpoint of (configuredMs.length ? configuredMs : [DEFAULT_MODELSCOPE_ENDPOINT])) plan.push(['modelscope', endpoint]);
  }
  return JSON.stringify([!!settings?.smart_source, plan]);
}
export const planKeyOf = (cur, root = P.root || S.settings?.library_root) => (cur ? `${cur.repo}|${cur.file}|${cur.revision}|${cur.library_id || ''}|${cur.engine}|${buildKeyOf(cur.build)}|${cur.source || ''}|${cur.smart_source_commit || ''}|${root}|${S.settings?.mock_fail}|${S.library.length}|${enginePlanKey()}${cur.source ? '' : `|${effectiveSourceKey()}`}` : '');

function buildField(engine, cur, busy) {
  // The selector uses the existing engine_list builds; llama.cpp's release-record path has no build selection here.
  if (engine === 'llama_cpp') return '';
  const builds = buildsOf(engine);
  const chosen = buildKeyOf(cur?.build);
  if (!builds.length && !chosen) return '';
  const missing = chosen && !builds.some((b) => buildValueOf(b) === chosen);
  const roles = buildRoles(builds);
  return `<div class="field"><label for="build">${t('prepare.build')} ${hint('engine', t('prepare.build_hint'))}</label><select class="input" id="build" ${busy ? 'disabled' : ''}><option value=""${chosen ? '' : ' selected'}>${t('prepare.build_active_default')}</option>${builds.map((b, i) => { const value = buildValueOf(b); return `<option value="${esc(value)}"${chosen === value ? ' selected' : ''}>${esc(`${b.version} · ${b.backend}${i === roles.active ? ` (${t('prepare.build_active')})` : ''}`)}</option>`; }).join('')}${missing ? `<option value="${esc(chosen)}" selected>${esc(t('prepare.build_missing', { build: chosen }))}</option>` : ''}</select></div>`;
}

/** The loading note of the plan preview: no plan yet (or a different engine's), while the request runs. */
function planLoadingBlock() {
  return `<div class="notice" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${t('prepare.making_plan')}</p><p class="t-meta">${t('prepare.making_plan_hint')}</p></div></div>`;
}

/** Drops the cached plan and error (a new choice, a finished pack run): the next ensurePlan makes a fresh one. */
export function invalidatePlan() {
  P.plan = null; P.key = ''; P.err = null; P.errObj = null; P.errKey = ''; P.flight = null; P.token += 1; P.visionFetch = null;
}

export async function ensurePlan(force = false) {
  const cur = S.current;
  if (!cur) { invalidatePlan(); return null; }
  const root = P.root || S.settings?.library_root;
  knownEngines = enginePlanKey();
  const key = planKeyOf(cur, root);
  if (!force && key === P.key) return P.plan;
  if (!force && P.err && key === P.errKey) return null;
  // One request per key: a re-render during the flight joins it instead of starting another (issue #76).
  if (P.flight && P.flight.key === key && !force) return P.flight.promise;
  const token = ++P.token;
  // The cached plan describes the previous choice, not this key: drop it now, so the page shows the
  // loading state (and disabled buttons) instead of the old engine's plan while the new one is made.
  // The projector offer state belongs to the selected row too: a new row starts with its own offer.
  if (key !== P.key) { P.plan = null; P.visionFetch = null; }
  P.loading = true; P.err = null; P.errObj = null; P.errKey = '';
  const promise = (async () => {
    let plan, error;
    try { plan = await api.plan(cur.repo, cur.file, cur.engine, root, cur.revision, cur.source, cur.smart_source_commit, cur.library_id || null, cur.build || null); } catch (e) { error = e; }
    // A newer request (another engine, another location, a changed engine inventory or source
    // settings) has taken over, or the selection changed while this request was away: its answer is
    // the page's, ours is dropped without touching the current plan or error cache.
    const currentKey = planKeyOf(S.current, P.root || S.settings?.library_root);
    if (token !== P.token || currentKey !== key) {
      if (P.flight?.token === token) { P.flight = null; P.loading = false; }
      const flight = P.flight && P.flight.key === currentKey ? P.flight.promise : null;
      if (P.key && P.key !== currentKey) { P.plan = null; P.key = ''; }
      // Hand the caller the current flight/settled plan only when it belongs to the page's current key.
      return flight || (P.key === currentKey ? P.plan : null);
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
      P.loading = false;
      // Keep an explicit build choice when redirecting to the local import: dropping it here
      // would let the second plan fall back to the active build and adopt a differently pinned instance.
      const redirected = { repo: pl, file: plan.file, engine: cur.engine };
      if (cur.build) redirected.build = cur.build;
      const saved = await setCurrent(redirected);
      // A refused save keeps the page on the selection it has; the plan that is already here stays the page's plan.
      if (!saved.ok) return P.plan;
      toast(t('prepare.youve_already_imported_this_exact'), 'link');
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
  const requested = planKeyOf(S.current);
  const plan = await ensurePlan(true);
  if (plan?.space && requested !== planKeyOf(S.current)) throw new Error(t('prepare.no_preparation_plan_available_yet'));
  if (!plan) throw new Error(P.err || t('prepare.no_preparation_plan_available_yet'));
  if (!plan.ok) { const e = new Error(msgText(plan.problems[0])); e.plan = plan; throw e; }
  const nativeStart = mode === 'prepare_and_start' && plan.native_download;
  if (nativeStart?.start_problems?.length) throw new Error(msgText(nativeStart.start_problems[0]));
  const confirm = nativeStart?.start_confirm || plan.confirm;
  // The same model file is already downloading. A second task would download the same bytes twice and leave two rows
  // that disagree (#235): the downloads page is shown at the row that is already going, and nothing new is started.
  const dup = duplicateOf(liveDownloads(), plan.repo, plan.file, plan);
  if (dup) {
    const downloads = await import('./downloads.js');
    downloads.jumpToDuplicate(dup);
    return 'duplicate';
  }
  let confirmed = false;
  if (confirm?.required) {
    const yes = await confirmBig(confirm, { diskRows: plan.space && spaceRows(plan.space), title: mode === 'download_only' ? t('prepare.there_is_a_lot_to') : t('prepare.this_preparation_is_large'), intro: confirm.reasons?.map(msgText).join(t('prepare.text_2')), ok: t('common.confirm_and_start') });
    if (!yes) throw new Error(t('prepare.not_started_you_cancelled_the'));
    if (plan.space && (plan !== P.plan || P.key !== planKeyOf(S.current))) throw new Error(t('prepare.no_preparation_plan_available_yet'));
    confirmed = true;
  }
  // An instance can finish starting while the plan or confirmation is open.
  if (mode === 'prepare_and_start' && isRunningSelection(S.current, planBuildOf(plan))) return 'running';
  const task = await api.run(plan.id, mode, confirmed);
  newRun(task, plan, mode);
  return task;
}

/** The little the prepare page needs of a run whose model card is not in this page's cache (a reloaded page): the
 *  run's own plan carries the repo, file, engine and name, so its detail is reachable with one click (#228). */
const runCard = (p) => ({
  name: p.name || String(p.repo || '').split('/').pop(),
  repo: p.repo,
  engines: [p.engine || 'llama_cpp'],
  files: [{ name: p.file, quant: p.quant, size_gb: p.download_gb, verdict: p.verdict }],
  recommended: 0,
});

export async function render() {
  const run = S.run;
  const busy = run && !run.finished && !run.error && !run.cancelled;
  if (!run && S.ambiguousTasks.filter(id => S.downloads.has(id)).length > 1) {
    el().innerHTML = `<section class="card"><p role="alert">${t('prepare.multiple_tasks')}</p>
      <button class="btn btn-primary" data-action="goto" data-to="downloads">${t('studio.view_downloads')}</button></section>`;
    return;
  }
  let cur = S.current;
  // A model in the library that has no Hub card (the native Basalt pack is one) is still a model to prepare: build the little the
  // page needs from the library row, so choosing it there starts it like any other.
  const libRow = librarySelection(cur);
  let c = selectedCard(cur) || (libRow ? { name: libRow.name, repo: libRow.repo, engines: ['basalt'], files: libRow.files } : null);
  // A run the backend still has is this page's subject, whatever else the saved selection says: after a reload or a
  // page switch, the top-bar entry's one click lands on the running task and its phase, not on "no model chosen".
  if ((busy || run?.error?.step === 'launch') && run?.plan?.repo && !c) {
    cur = { repo: run.plan.repo, file: run.plan.file, engine: run.plan.engine };
    c = runCard(run.plan);
  }
  const f = c && fileOf(c, cur.file);
  if (!c) {
    el().innerHTML = `<div class="page-head"><div><p class="t-eyebrow">${t('prepare.eyebrow')}</p><h1 class="t-display" id="h-prepare" tabindex="-1">${t('common.prepare')}</h1></div></div>
      <section class="card"><p class="t-item">${t('common.no_model_chosen_yet')}</p><p class="t-meta">${t('prepare.pick_one_on_the_models')}</p><div><button class="btn btn-primary" data-action="goto" data-to="models/find">${ico('discover', true)}${t('common.choose_a_model')}</button></div>${partialsBlock()}</section>`;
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

/** The plan failure block: every plan failure gets an explicit manual replan, never a download/run action. */
function planFailureBlock() {
  const base = prepareQengError(P.errObj) || { what: t('prepare.cant_build_a_plan_yet'), why: P.err, next: [{ label: t('common.choose_a_model'), action: 'choose-file' }] };
  const next = Array.isArray(base.next) ? [...base.next] : [];
  if (!next.some((n) => n && ['retry', 'retry_launch', 'prep-replan'].includes(n.action))) next.push({ key: 'act.retry', action: 'prep-replan' });
  return errorBlock({ ...base, next }, PLAN_FAILURE_ACTIONS);
}

function drawPlanPage(c, f, cur, run, busy, plan) {
  const focused = document.activeElement?.id === 'btn-run';
  const ready = isRunningSelection(cur, planBuildOf(plan));
  const startProblems = plan?.native_download?.start_problems || [];
  const nativeStartBlocked = startProblems.length > 0;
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
  const roleFile = roleFileOf(cur, c, f);
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${t('prepare.eyebrow')}</p><h1 class="t-display" id="h-prepare" tabindex="-1">${t('common.prepare')}</h1></div>
    <p class="t-meta">${t('prepare.four_steps_check_download_or')}</p>
  </div>
  ${stagesHtml(run, 'prepare')}
  <div class="grid prepare-grid">
    <section class="card" aria-labelledby="h-plan">
      <header><h2 class="t-card" id="h-plan">${t('prepare.what_to_prepare')}</h2>${f ? verdictBadge(f.verdict) : ''}</header>
      <div class="hl-row"><span class="thumb th-sand">${ico('engine-llama')}</span><div class="grow"><p class="t-item model-name" title="${esc(ident.name)}">${esc(ident.name)}</p><p class="t-meta mono model-sub" title="${esc(fileName)}">${esc(fileName)}</p><div class="file-tags"><span class="badge mist plain" title="${ta('glossary.quant.name')}">${esc(quant)}</span><span class="t-meta">${esc(c.repo)}</span></div></div><button class="btn btn-ghost sm" data-action="choose-file">${ico('discover', true)}${t('prepare.change')}</button></div>
      <div class="field"><label for="eng">${t('common.engine')} ${hint('engine', '?')}</label><select class="input" id="eng" ${busy ? 'disabled' : ''}>${c.engines.map((id) => { const o = order.find((x) => x.engine === id); return `<option value="${id}"${cur.engine === id ? ' selected' : ''}>${esc(ENGINE_NAME[id] || id)}${o?.fallback ? ` (${t('studio.engine_fallback')})` : ''}</option>`; }).join('')}</select>${engReason ? `<p class="t-meta">${esc(msgText(engReason.reason))}</p>` : ''}</div>
      ${buildField(cur.engine, cur, busy)}
      ${noticesHtml(plan)}
      ${pleChoiceBlock(cur, plan)}
      ${appControlNotice(S.settings)}
      ${purposeNotice(roleFile)}
      ${multimodalHtml(plan, true)}
      <div class="field"><label for="loc">${t('common.location')} <span class="hint">${t('prepare.models_and_temporary_download_files')}</span></label><select class="input" id="loc" ${busy ? 'disabled' : ''}>${volumeOptions(root)}</select></div>
      ${busy ? '' : spacePanel(plan)}
      <div class="chips">
        ${ready ? `<button class="btn btn-primary" id="btn-run" data-action="goto" data-to="chat">${ico('chat', true)}${t('studio.chat_now')}</button>`
          : `<button class="btn btn-primary" id="btn-run" data-action="prep-run" data-mode="prepare_and_start" ${busy || !plan || !plan.ok || nativeStartBlocked ? 'aria-disabled="true"' : ''} ${P.loading && !plan ? 'disabled' : ''}>${ico('start', true)}${t('common.prepare_and_start')}</button>`}
        <button class="btn btn-outline" data-action="prep-run" data-mode="download_only" ${busy || !plan || !plan.ok ? 'aria-disabled="true"' : ''} ${P.loading && !plan ? 'disabled' : ''}>${ico('download', true)}${t('prepare.download_only')}</button>
        <button class="btn btn-ghost" data-action="goto" data-to="prepare/config">${ico('tuning', true)}${t('nav.parameters')}</button>
      </div>
      ${P.loading && !plan ? planLoadingBlock() : ''}
      ${P.err ? planFailureBlock() : ''}
    </section>
    <section class="card" aria-labelledby="h-prev">
      <header><h2 class="t-card" id="h-prev">${t('prepare.plan_preview')}</h2>${plan && !(plan.ok && !nativeStartBlocked && run?.error?.step === 'launch') ? `<span class="badge ${plan.ok && !nativeStartBlocked ? 'sage' : 'sand'}">${plan.ok && !nativeStartBlocked ? t(ready ? 'downloads.server_running' : 'prepare.ready_to_start') : t(['qeng_ninfer_missing', 'no_build'].includes((plan.problems?.[0] || startProblems[0])?.code) ? 'prepare.engine_missing' : 'prepare.not_enough_space')}</span>` : ''}</header>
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
  if (focused) $('#btn-run').focus({ preventScroll: true });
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
  if (dl && dl.state && dl.state !== 'todo') {
    // The phase (and the retry note that only exists in some phases) changes the block's shape: one redraw for that
    // change, then ticks patch in place (issue #70). A bar that appears or disappears for a total that became known
    // is a shape change too.
    const phase = phaseOf(run);
    const bar = r.querySelector('#prep-dl-bar');
    const phaseEl = r.querySelector('#prep-dl-phase');
    const v = transferView(dl);
    if (!phaseEl || phaseEl.dataset.phase !== phase) ok = false;
    if ((r.querySelector('#prep-source')?.dataset.endpoint || '') !== (dl.endpoint || '')) ok = false;
    if (r.querySelector('#prep-smart-source')?.dataset.code !== dl.smart_source?.code) ok = false;
    if (!!r.querySelector('#prep-dl-retry') !== (phase === 'retrying' && !!dl.retry)) ok = false;
    if (v.pct != null) { if (!patchBar(bar, v.pct)) ok = false; }
    else if (bar) ok = false;
    const textEl = r.querySelector('#prep-dl-text');
    if (textEl) patchText(textEl, dlLine(dl)); else ok = false;
  } else if (r.querySelector('#prep-dl-bar') || r.querySelector('#prep-dl-phase')) ok = false;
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
  // `.part.json` list the backend answered with (issue #130). An engine import/refresh changes installed builds:
  // drop the settled plan, errors and any flight before redrawing so a late pre-import answer cannot land either.
  else if (what === 'current' || what === 'refresh' || what === 'library' || what === 'partials' || what === 'instance' || what === 'engine-discovery' || what === 'engines' || what === 'engine') {
    if (what === 'engines' || what === 'engine' || what === 'engine-discovery' || what === 'refresh') {
      const enginesNow = enginePlanKey();
      if (enginesNow !== knownEngines) {
        knownEngines = enginesNow;
        invalidatePlan();
      }
    }
    render();
  }
}

let submitting = false;
async function submit(mode, button) {
  if (mode === 'prepare_and_start' && isRunningSelection(S.current, planBuildOf(currentPlan()))) { go('chat'); return; }
  if (submitting) return;
  submitting = true;
  try {
    const result = await start(mode);
    if (result !== 'duplicate') update('run');
  } catch (e) {
    if (button) bad(button, e.message);
    else toast(e.message, 'error');
    if (e.plan) render();
  } finally { submitting = false; }
}

export const actions = {
  'prep-run'(b) { return submit(b.dataset.mode, b); },
  'prep-retry'() { return submit(S.run?.mode || 'prepare_and_start'); },
  async 'prep-replan'() {
    // Explicit manual plan refresh for the same selection: it never starts a download/run and never
    // retries on its own; rapid clicks share the one in-flight request.
    if (P.loading) return P.flight?.promise || null;
    const plan = await ensurePlan(true);
    await render();
    return plan;
  },
  async 'prep-pause'() { const d = S.run.steps.download; await api.downloadPause(S.run.task_id, d.state !== 'paused'); },
  async 'prep-cancel'() { await api.downloadCancel(S.run.task_id); },
  async 'prep-vision-fetch'() {
    // The offer: fetch the projector the repository ships, through the existing download path — `downloadStart`
    // plans the current model (its plan already carries the projector beside the weights) and runs it
    // download-only, so no new download code exists for this one file. The selected exact library row id
    // travels with the action so the backend plans that row (v2/main/imported), never Hub main or an import.
    if (P.visionFetch === 'busy') return;
    const cur = S.current;
    if (!cur) return;
    const root = P.plan?.library_root || S.settings?.library_root;
    const key = planKeyOf(cur, root);
    const plan = P.plan;
    const libraryId = cur.library_id || null;
    P.visionFetch = 'busy';
    render();
    try {
      const r = await api.downloadStart(cur.repo, cur.file, cur.engine, root, false, cur.source, cur.revision, cur.revision ? undefined : plan?.smart_source_commit || cur.smart_source_commit, true, libraryId, cur.build || null);
      if (planKeyOf(S.current, root) !== key) return;
      newRun(r.task_id, r.plan, 'download_only');
      P.visionFetch = 'done';
    } catch (e) {
      if (planKeyOf(S.current, root) !== key) return;
      P.visionFetch = 'error';
      toast(e.message, 'error');
    } finally {
      if (planKeyOf(S.current, root) === key) render();
    }
  },
  'prep-vision-later'() { P.visionFetch = 'later'; render(); },
  async 'prep-space-recheck'() {
    invalidatePlan();
    await render();
    $('[data-action="prep-space-recheck"]')?.focus?.();
  },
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
    // Choose the PLE table file yourself (issue #62 / item 429): the GGUF holding per_layer_token_embd.weight,
    // usually the last shard of a multi-shard model. Cancelling the picker or the confirmation changes nothing;
    // the existing settings command stores the chosen file id and validates it in the model's context before saving.
    const cur = S.current;
    if (!cur) return;
    const picked = await api.pickPleFile();
    if (!picked) { toast(t('prepare.ple_choice_cancelled'), 'info'); return; }
    const yes = await confirmDialog({
      title: t('prepare.ple_choose_title'),
      body: `<p>${esc(t('prepare.ple_choose_confirm'))}</p><p class="t-meta mono">${esc(picked)}</p>`,
      ok: t('prepare.ple_choose_ok'),
      cancel: t('common.cancel'),
    });
    if (!yes) { toast(t('prepare.ple_choice_cancelled'), 'info'); return; }
    const id = pleModelId();
    if (!id) { toast(t('prepare.ple_no_model_save'), 'error'); return; }
    try {
      await api.setModelSettings(id, { ple_gguf: picked });
    } catch (e) { toast(e.message, 'error'); return; }
    invalidatePlan();
    await render();
  },
  async 'prep-clear-ple'() {
    const cur = S.current;
    if (!cur) return;
    const yes = await confirmDialog({
      title: t('prepare.ple_clear_title'),
      body: `<p>${esc(t('prepare.ple_clear_confirm'))}</p>`,
      ok: t('prepare.ple_clear_ok'),
      cancel: t('common.cancel'),
    });
    if (!yes) { toast(t('prepare.ple_clear_cancelled'), 'info'); return; }
    const id = pleModelId();
    if (!id) { toast(t('prepare.ple_no_model_save'), 'error'); return; }
    try {
      await api.setModelSettings(id, { ple_gguf: null });
    } catch (e) { toast(e.message, 'error'); return; }
    invalidatePlan();
    await render();
    toast(t('prepare.ple_cleared'), 'success');
  },
  async 'prep-use-native'() {
    const np = P.plan?.q4?.native_pack;
    if (!np?.model_repo || !np?.model_file) return;
    const saved = await setCurrent({ repo: np.model_repo, file: np.model_file, engine: 'basalt' });
    if (saved.ok) go('prepare');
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
  if (e.target.id === 'loc') {
    // A rejected or still-pending location must never become a plan input.
    const select = e.target;
    select.disabled = true;
    try {
      S.settings = await api.setSettings({ library_root: select.value });
      P.root = S.settings.library_root;
      invalidateInstancesScope();
    } catch (error) {
      P.root = null;
      select.value = S.settings?.library_root || '';
      toast(error.message || String(error), 'error');
    } finally {
      select.disabled = false;
    }
    render();
  }
  if (e.target.id === 'eng') { await setCurrent({ ...S.current, engine: e.target.value }); }
  if (e.target.id === 'build') {
    const select = e.target;
    const next = { ...S.current };
    if (select.value) next.build = select.value; else delete next.build;
    select.disabled = true;
    // A build choice belongs to this plan: clear the settled plan, errors and fit cache before the
    // store notification starts the new plan, so no result from the old build can be reused or raced.
    invalidatePlan();
    dropFits();
    try {
      await setCurrent(next);
    } finally { select.disabled = false; }
    render();
  }
}
