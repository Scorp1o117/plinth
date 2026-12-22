// Read-only preview of a pasted or chosen custom engine PEC description, opened from the Engines page.
// This module owns only the dialog state and display; the backend command wraps the existing
// inert contract::custom Description::import/preview. A local file is read only through the
// browser file input (bounded to 16 KiB + 1 bytes, strict UTF-8) into the same textarea, with
// no native file-picker command, permission, upload, storage, installation or execution.
// A successful preview can be explicitly kept for this page session only in module memory. The
// staged list displays safe summary fields only, never the raw description, paths or arguments;
// reopening a staged entry revalidates it with the existing backend command and never reuses a
// previous result as current. Reloading the page drops this memory and leaves nothing behind.
import { $, esc, ico, openDlg, closeDlg, applyVars } from './util.js';
import { api } from './api.js';
import { t } from './i18n.js';

export const MAX_DESCRIPTION_BYTES = 16 * 1024;
export const MAX_STAGED_ENTRIES = 8;
export const MAX_STAGED_BYTES = MAX_STAGED_ENTRIES * MAX_DESCRIPTION_BYTES;
const FORMATS = ['gguf', 'strata_pack', 'basalt_pack', 'sherpa_onnx'];
const SLOTS = ['model', 'port', 'loopback', 'context', 'gpu_layers'];
let state = null;
let staged = [];
let nextStagedId = 1;

function byteLength(text) {
  return new TextEncoder().encode(text).length;
}

function safeSummary(result, fallbackFormat) {
  const r = result && typeof result === 'object' ? result : {};
  const format = FORMATS.includes(r.format)
    ? r.format
    : (FORMATS.includes(fallbackFormat) ? fallbackFormat : 'gguf');
  const present = Array.isArray(r.slots) ? r.slots : [];
  return {
    format,
    declared: r.declared === true,
    unknown: r.unknown === true || r.support === 'unknown',
    slots: SLOTS.filter((slot) => present.includes(slot)),
    fixed_args: Number.isInteger(r.fixed_args) && r.fixed_args >= 0 ? r.fixed_args : 0,
  };
}

function isStagedExact(description, format) {
  return staged.some((entry) => entry.description === description && entry.format === format);
}

function canStage(s) {
  if (!s || !s.result || !s.previewed || s.error || s.busy || s.reading) return false;
  if (s.description !== s.previewed.description || s.format !== s.previewed.format) return false;
  return !isStagedExact(s.previewed.description, s.previewed.format);
}

function formatLabel(format) {
  switch (format) {
    case 'gguf': return t('engines.custom_preview_format_gguf');
    case 'strata_pack': return t('engines.custom_preview_format_strata_pack');
    case 'basalt_pack': return t('engines.custom_preview_format_basalt_pack');
    case 'sherpa_onnx': return t('engines.custom_preview_format_sherpa_onnx');
    default: return '';
  }
}

function errorText(err) {
  const raw = typeof err?.message === 'string' ? err.message : '';
  if (raw === 'custom_engine_description_too_large') return t('engines.custom_preview_too_large');
  if (raw === 'custom_engine_description_invalid_format') return t('engines.custom_preview_invalid_format');
  return t('engines.custom_preview_invalid');
}

function resultHtml() {
  if (!state) return '';
  if (state.error) {
    return `<div class="notice caution">${ico('warning')}<div class="grow"><p class="t-item">${esc(state.error)}</p></div></div>`;
  }
  if (state.reading) {
    return `<div class="notice">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(t('engines.custom_preview_reading_file'))}</p></div></div>`;
  }
  if (state.busy) {
    return `<div class="notice">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(t('engines.custom_preview_checking'))}</p></div></div>`;
  }
  if (!state.result) return '';
  const r = state.result;
  const declared = r.declared === true
    ? t('engines.custom_preview_declared_yes')
    : t('engines.custom_preview_declared_no');
  const unknown = r.unknown === true || r.support === 'unknown';
  const support = unknown
    ? t('engines.custom_preview_support_unknown')
    : t('engines.custom_preview_support_other');
  const present = Array.isArray(r.slots) ? r.slots : [];
  const slots = SLOTS.filter((slot) => present.includes(slot));
  const slotHtml = slots.length
    ? slots.map((slot) => `<code>${esc(slot)}</code>`).join(' ')
    : esc(t('engines.custom_preview_slots_none'));
  const fixed = Number.isInteger(r.fixed_args) && r.fixed_args >= 0 ? r.fixed_args : 0;
  return `<div class="notice"><div class="grow">
    <p class="t-item">${esc(t('engines.custom_preview_result'))}</p>
    <dl class="kv">
      <dt>${esc(t('engines.custom_preview_result_format'))}</dt><dd>${esc(formatLabel(r.format))}</dd>
      <dt>${esc(t('engines.custom_preview_declared'))}</dt><dd>${esc(declared)}</dd>
      <dt>${esc(t('engines.custom_preview_support'))}</dt><dd>${esc(support)}</dd>
      <dt>${esc(t('engines.custom_preview_slots'))}</dt><dd>${slotHtml}</dd>
      <dt>${esc(t('engines.custom_preview_fixed_args'))}</dt><dd class="tabular">${esc(fixed)}</dd>
    </dl>
    <p class="t-meta">${esc(t('engines.custom_preview_readonly_note'))}</p>
  </div></div>`;
}

function stageItemHtml(entry) {
  const r = entry.summary;
  const declared = r.declared
    ? t('engines.custom_preview_declared_yes')
    : t('engines.custom_preview_declared_no');
  const support = r.unknown
    ? t('engines.custom_preview_support_unknown')
    : t('engines.custom_preview_support_other');
  const slotHtml = r.slots.length
    ? r.slots.map((slot) => `<code>${esc(slot)}</code>`).join(' ')
    : esc(t('engines.custom_preview_slots_none'));
  const fixed = Number.isInteger(r.fixed_args) && r.fixed_args >= 0 ? r.fixed_args : 0;
  return `<div class="row" data-stage-id="${entry.id}">
    <div class="grow">
      <p class="t-item">${esc(t('engines.custom_stage_entry', { n: entry.id }))}</p>
      <p class="t-meta">${esc(formatLabel(r.format))} · ${esc(declared)} · ${esc(support)}</p>
      <p class="t-meta">${esc(t('engines.custom_preview_slots'))}: ${slotHtml} · ${esc(t('engines.custom_preview_fixed_args'))}: <span class="tabular">${esc(fixed)}</span></p>
    </div>
    <div class="chips">
      <button class="btn btn-outline sm" type="button" data-action="custom-engine-stage-open" data-stage-id="${entry.id}">${ico('search', true)}${esc(t('engines.custom_stage_open'))}</button>
      <button class="btn btn-ghost sm" type="button" data-action="custom-engine-stage-remove" data-stage-id="${entry.id}">${ico('close', true)}${esc(t('engines.custom_stage_remove'))}</button>
    </div>
  </div>`;
}

/** Safe list for the Engines page: only counts and static declaration facts, never raw descriptions or values. */
export function stageContent() {
  const rows = staged.map(stageItemHtml).join('');
  return `<header><h2 class="t-card" id="h-engstaged">${esc(t('engines.custom_stage_title'))}</h2><span class="t-meta">${esc(t('engines.custom_stage_count', { n: staged.length, max: MAX_STAGED_ENTRIES }))}</span></header>
  <p class="t-meta">${esc(t('engines.custom_stage_note'))}</p>
  ${staged.length ? `<div class="engine-list">${rows}</div>` : `<p class="t-meta">${esc(t('engines.custom_stage_empty'))}</p>`}
  <div class="chips"><button class="btn btn-ghost sm" type="button" data-action="custom-engine-stage-clear" ${staged.length ? '' : 'aria-disabled="true"'}>${ico('close', true)}${esc(t('engines.custom_stage_clear'))}</button></div>`;
}

function paintStage() {
  const panel = $('#custom-engine-stage');
  if (panel) panel.innerHTML = stageContent();
}

function html() {
  const options = FORMATS.map((format) =>
    `<option value="${format}"${state.format === format ? ' selected' : ''}>${esc(formatLabel(format))}</option>`).join('');
  const role = state.error ? 'alert' : 'status';
  const live = state.error ? 'assertive' : 'polite';
  return `<div class="in">
    <p class="t-eyebrow">${esc(t('engines.custom_preview_eyebrow'))}</p>
    <h2 class="t-section" id="dce-t">${esc(t('engines.custom_preview_title'))}</h2>
    <p class="t-meta">${esc(t('engines.custom_preview_intro'))}</p>
    <details>
      <summary class="t-meta">${esc(t('engines.custom_binding_note_title'))}</summary>
      <p class="t-meta">${esc(t('engines.custom_binding_note_body'))}</p>
    </details>
    <div class="field">
      <label for="custom-engine-description">${esc(t('engines.custom_preview_description_label'))}</label>
      <textarea class="input mono" id="custom-engine-description" rows="10" spellcheck="false" autocomplete="off" aria-describedby="custom-engine-hint">${esc(state.description)}</textarea>
      <div class="chips">
        <input type="file" id="custom-engine-file" hidden accept=".json,application/json">
        <button class="btn btn-outline sm" type="button" data-action="custom-engine-pick">${ico('folder', true)}${esc(t('engines.custom_preview_choose_file'))}</button>
      </div>
      <p class="t-meta" id="custom-engine-hint">${esc(t('engines.custom_preview_description_hint'))}</p>
      <p class="t-meta">${esc(t('engines.custom_preview_file_hint'))}</p>
    </div>
    <div class="field">
      <label for="custom-engine-format">${esc(t('engines.custom_preview_format_label'))}</label>
      <select class="input" id="custom-engine-format">${options}</select>
    </div>
    <div id="custom-engine-result" role="${role}" aria-live="${live}">${resultHtml()}</div>
    <p class="t-meta">${esc(t('engines.custom_preview_stage_note'))}</p>
    <div class="t-meta" id="custom-engine-stage-notice" role="status" aria-live="polite">${esc(state.notice || '')}</div>
    <div class="foot">
      <button class="btn btn-ghost" type="button" data-action="custom-engine-cancel">${esc(t('common.cancel'))}</button>
      <button class="btn btn-outline" type="button" id="custom-engine-stage-go" data-action="custom-engine-stage" ${canStage(state) ? '' : 'aria-disabled="true"'}>${ico('success', true)}${esc(t('engines.custom_preview_stage'))}</button>
      <button class="btn btn-primary" type="button" id="custom-engine-go" data-action="custom-engine-preview" ${state.busy || state.reading ? 'aria-disabled="true"' : ''}>${ico('search', true)}${esc(t('engines.custom_preview_check'))}</button>
    </div>
  </div>`;
}

function setDisabled(el, disabled) {
  if (!el) return;
  if (disabled) el.setAttribute('aria-disabled', 'true');
  else if (el.removeAttribute) el.removeAttribute('aria-disabled');
  else el.setAttribute('aria-disabled', 'false');
}

function patch() {
  if (!state) return;
  const result = $('#custom-engine-result');
  if (result) {
    result.innerHTML = resultHtml();
    result.setAttribute('role', state.error ? 'alert' : 'status');
    result.setAttribute('aria-live', state.error ? 'assertive' : 'polite');
  }
  setDisabled($('#custom-engine-go'), state.busy || state.reading);
  setDisabled($('#custom-engine-stage-go'), !canStage(state));
  const notice = $('#custom-engine-stage-notice');
  if (notice) notice.innerHTML = state.notice ? esc(state.notice) : '';
}

function draw() {
  const dlg = $('#dlg-custom-engine');
  if (!dlg || !state) return;
  dlg.innerHTML = html();
  applyVars(dlg);
  openDlg(dlg);
  $('#custom-engine-description')?.focus();
}

function newState(description = '', format = 'gguf', stagedId = null) {
  return {
    description, format, result: null, previewed: null, error: '', notice: '',
    busy: false, reading: false, revision: 0, stagedId,
  };
}

/** Clear a shown result and any in-flight result or file read, without touching the input. */
function invalidate() {
  if (!state) return;
  state.revision++;
  state.result = null;
  state.previewed = null;
  state.error = '';
  state.notice = '';
  state.busy = false;
  state.reading = false;
  state.stagedId = null;
}

function syncDescription(text) {
  const box = $('#custom-engine-description');
  if (box) box.value = text;
}

export function openPreview() {
  state = newState();
  draw();
  syncDescription('');
  const result = $('#custom-engine-result');
  if (result) result.innerHTML = '';
  patch();
}

export async function preview() {
  const current = state;
  if (!current || current.busy || current.reading) return;
  const description = current.description;
  const format = current.format;
  current.notice = '';
  current.previewed = null;
  if (!description.trim()) {
    current.error = t('engines.custom_preview_missing');
    current.result = null;
    patch();
    return;
  }
  if (byteLength(description) > MAX_DESCRIPTION_BYTES) {
    current.error = t('engines.custom_preview_too_large');
    current.result = null;
    patch();
    return;
  }
  if (!FORMATS.includes(format)) {
    current.error = t('engines.custom_preview_invalid_format');
    current.result = null;
    patch();
    return;
  }
  const rev = ++current.revision;
  current.busy = true;
  current.result = null;
  current.error = '';
  patch();
  try {
    const result = await api.enginePreviewDescription(description, format);
    if (state !== current || rev !== current.revision) return;
    current.busy = false;
    current.result = result && typeof result === 'object' ? result : null;
    if (!current.result) {
      current.error = t('engines.custom_preview_invalid');
      current.previewed = null;
    } else {
      current.previewed = { description, format };
      if (current.stagedId != null) {
        const entry = staged.find((item) => item.id === current.stagedId);
        if (entry && entry.description === description && entry.format === format) {
          entry.summary = safeSummary(current.result, format);
          paintStage();
        }
      }
    }
  } catch (err) {
    if (state !== current || rev !== current.revision) return;
    current.busy = false;
    current.result = null;
    current.previewed = null;
    current.error = errorText(err);
  }
  patch();
}

export function onInput(e) {
  const el = e?.target;
  if (!state || !el || el.id !== 'custom-engine-description') return;
  const value = typeof el.value === 'string' ? el.value : '';
  if (value === state.description) return;
  state.description = value;
  invalidate();
  patch();
}

async function chooseFile(file) {
  const current = state;
  if (!current) return;
  const rev = ++current.revision;
  current.description = '';
  current.result = null;
  current.previewed = null;
  current.stagedId = null;
  current.notice = '';
  current.error = '';
  current.busy = false;
  current.reading = true;
  syncDescription('');
  patch();
  let bytes;
  try {
    if (!file || typeof file.slice !== 'function') throw new Error('unreadable');
    const buffer = await file.slice(0, MAX_DESCRIPTION_BYTES + 1).arrayBuffer();
    bytes = new Uint8Array(buffer);
  } catch {
    if (state !== current || rev !== current.revision) return;
    current.reading = false;
    current.error = t('engines.custom_preview_file_read_failed');
    patch();
    return;
  }
  if (state !== current || rev !== current.revision) return;
  if (bytes.length > MAX_DESCRIPTION_BYTES) {
    current.reading = false;
    current.error = t('engines.custom_preview_file_too_large');
    patch();
    return;
  }
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    if (state !== current || rev !== current.revision) return;
    current.reading = false;
    current.error = t('engines.custom_preview_file_invalid_utf8');
    patch();
    return;
  }
  if (state !== current || rev !== current.revision) return;
  current.description = text;
  current.reading = false;
  current.result = null;
  current.previewed = null;
  current.stagedId = null;
  current.notice = '';
  current.error = '';
  current.revision++;
  syncDescription(text);
  patch();
  $('#custom-engine-description')?.focus();
}

export function onChange(e) {
  const el = e?.target;
  if (!state || !el) return;
  if (el.id === 'custom-engine-file') {
    const file = el.files && el.files[0] ? el.files[0] : null;
    // Clear the picker value so choosing the same file again still fires change.
    if (typeof el.value === 'string') {
      try { el.value = ''; } catch { /* ignore */ }
    }
    if (file) void chooseFile(file);
    return;
  }
  if (el.id !== 'custom-engine-format') return;
  const value = typeof el.value === 'string' ? el.value : '';
  if (!FORMATS.includes(value) || value === state.format) return;
  state.format = value;
  invalidate();
  patch();
}

function stageCurrent() {
  const current = state;
  if (!canStage(current)) return;
  const snapshot = current.previewed;
  if (!snapshot || current.description !== snapshot.description || current.format !== snapshot.format) return;
  const bytes = byteLength(snapshot.description);
  const total = staged.reduce((sum, entry) => sum + entry.bytes, 0) + bytes;
  if (staged.length >= MAX_STAGED_ENTRIES || total > MAX_STAGED_BYTES) {
    current.notice = t('engines.custom_stage_full', { max: MAX_STAGED_ENTRIES });
    patch();
    return;
  }
  const id = nextStagedId++;
  staged.push({
    id,
    description: snapshot.description,
    format: snapshot.format,
    bytes,
    summary: safeSummary(current.result, snapshot.format),
  });
  current.stagedId = id;
  current.notice = t('engines.custom_stage_saved');
  paintStage();
  patch();
}

async function openStaged(entry) {
  state = newState(entry.description, entry.format, entry.id);
  draw();
  syncDescription(entry.description);
  const result = $('#custom-engine-result');
  if (result) result.innerHTML = '';
  patch();
  await preview();
}

function removeStaged(id) {
  const index = staged.findIndex((entry) => entry.id === id);
  if (index < 0) return;
  const [removed] = staged.splice(index, 1);
  if (state && state.stagedId === removed.id) invalidate();
  paintStage();
  patch();
}

function clearStaged() {
  if (!staged.length) return;
  staged = [];
  if (state && state.stagedId != null) invalidate();
  paintStage();
  patch();
}

function cancel() {
  if (state) {
    state.revision++;
    state.result = null;
    state.previewed = null;
    state.notice = '';
    state.stagedId = null;
    state = null;
  }
  const result = $('#custom-engine-result');
  if (result) result.innerHTML = '';
  const notice = $('#custom-engine-stage-notice');
  if (notice) notice.innerHTML = '';
  const dlg = $('#dlg-custom-engine');
  if (dlg) closeDlg(dlg);
}

if (typeof document !== 'undefined') {
  document.addEventListener('close', (e) => {
    if (e?.target?.id !== 'dlg-custom-engine' || !state) return;
    state.revision++;
    state.result = null;
    state.previewed = null;
    state.notice = '';
    state.stagedId = null;
    state = null;
    const result = $('#custom-engine-result');
    if (result) result.innerHTML = '';
    const notice = $('#custom-engine-stage-notice');
    if (notice) notice.innerHTML = '';
  });
}

export const actions = {
  'custom-engine-open'() { openPreview(); },
  'custom-engine-pick'() { const input = $('#custom-engine-file'); if (input) input.click(); },
  async 'custom-engine-preview'() { await preview(); },
  'custom-engine-cancel'() { cancel(); },
  'custom-engine-stage'() { stageCurrent(); },
  async 'custom-engine-stage-open'(b) {
    const id = Number(b?.dataset?.stageId);
    const entry = staged.find((item) => item.id === id);
    if (!entry) return;
    await openStaged(entry);
  },
  'custom-engine-stage-remove'(b) {
    const id = Number(b?.dataset?.stageId);
    removeStaged(id);
  },
  'custom-engine-stage-clear'() { clearStaged(); },
};
