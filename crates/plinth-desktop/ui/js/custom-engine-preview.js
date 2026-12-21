// Read-only preview of a pasted custom engine PEC description, opened from the Engines page.
// This module owns only the dialog state and display; the backend command wraps the existing
// inert contract::custom Description::import/preview. It never installs, persists, authorizes,
// executes, opens a referenced file or uses the network.
import { $, esc, ico, openDlg, closeDlg, applyVars } from './util.js';
import { api } from './api.js';
import { t } from './i18n.js';

export const MAX_DESCRIPTION_BYTES = 16 * 1024;
const FORMATS = ['gguf', 'strata_pack', 'basalt_pack', 'sherpa_onnx'];
const SLOTS = ['model', 'port', 'loopback', 'context', 'gpu_layers'];
let state = null;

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

function html() {
  const options = FORMATS.map((format) =>
    `<option value="${format}"${state.format === format ? ' selected' : ''}>${esc(formatLabel(format))}</option>`).join('');
  const role = state.error ? 'alert' : 'status';
  const live = state.error ? 'assertive' : 'polite';
  return `<div class="in">
    <p class="t-eyebrow">${esc(t('engines.custom_preview_eyebrow'))}</p>
    <h2 class="t-section" id="dce-t">${esc(t('engines.custom_preview_title'))}</h2>
    <p class="t-meta">${esc(t('engines.custom_preview_intro'))}</p>
    <div class="field">
      <label for="custom-engine-description">${esc(t('engines.custom_preview_description_label'))}</label>
      <textarea class="input mono" id="custom-engine-description" rows="10" spellcheck="false" autocomplete="off" aria-describedby="custom-engine-hint">${esc(state.description)}</textarea>
      <p class="t-meta" id="custom-engine-hint">${esc(t('engines.custom_preview_description_hint'))}</p>
    </div>
    <div class="field">
      <label for="custom-engine-format">${esc(t('engines.custom_preview_format_label'))}</label>
      <select class="input" id="custom-engine-format">${options}</select>
    </div>
    <div id="custom-engine-result" role="${role}" aria-live="${live}">${resultHtml()}</div>
    <div class="foot">
      <button class="btn btn-ghost" type="button" data-action="custom-engine-cancel">${esc(t('common.cancel'))}</button>
      <button class="btn btn-primary" type="button" id="custom-engine-go" data-action="custom-engine-preview" ${state.busy ? 'aria-disabled="true"' : ''}>${ico('search', true)}${esc(t('engines.custom_preview_check'))}</button>
    </div>
  </div>`;
}

function patch() {
  if (!state) return;
  const result = $('#custom-engine-result');
  if (result) {
    result.innerHTML = resultHtml();
    result.setAttribute('role', state.error ? 'alert' : 'status');
    result.setAttribute('aria-live', state.error ? 'assertive' : 'polite');
  }
  const go = $('#custom-engine-go');
  if (go) {
    if (state.busy) go.setAttribute('aria-disabled', 'true');
    else if (go.removeAttribute) go.removeAttribute('aria-disabled');
    else go.setAttribute('aria-disabled', 'false');
  }
}

function draw() {
  const dlg = $('#dlg-custom-engine');
  if (!dlg || !state) return;
  dlg.innerHTML = html();
  applyVars(dlg);
  openDlg(dlg);
  $('#custom-engine-description')?.focus();
}

/** Clear a shown result and any in-flight result, without touching the input. */
function invalidate() {
  if (!state) return;
  state.revision++;
  state.result = null;
  state.error = '';
  state.busy = false;
}

export function openPreview() {
  state = { description: '', format: 'gguf', result: null, error: '', busy: false, revision: 0 };
  draw();
  const result = $('#custom-engine-result');
  if (result) result.innerHTML = '';
}

export async function preview() {
  const current = state;
  if (!current || current.busy) return;
  if (!current.description.trim()) {
    current.error = t('engines.custom_preview_missing');
    current.result = null;
    patch();
    return;
  }
  if (new TextEncoder().encode(current.description).length > MAX_DESCRIPTION_BYTES) {
    current.error = t('engines.custom_preview_too_large');
    current.result = null;
    patch();
    return;
  }
  if (!FORMATS.includes(current.format)) {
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
    const result = await api.enginePreviewDescription(current.description, current.format);
    if (state !== current || rev !== current.revision) return;
    current.busy = false;
    current.result = result && typeof result === 'object' ? result : null;
    if (!current.result) current.error = t('engines.custom_preview_invalid');
  } catch (err) {
    if (state !== current || rev !== current.revision) return;
    current.busy = false;
    current.result = null;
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

export function onChange(e) {
  const el = e?.target;
  if (!state || !el || el.id !== 'custom-engine-format') return;
  const value = typeof el.value === 'string' ? el.value : '';
  if (!FORMATS.includes(value) || value === state.format) return;
  state.format = value;
  invalidate();
  patch();
}

function cancel() {
  if (state) {
    state.revision++;
    state = null;
  }
  const result = $('#custom-engine-result');
  if (result) result.innerHTML = '';
  const dlg = $('#dlg-custom-engine');
  if (dlg) closeDlg(dlg);
}

if (typeof document !== 'undefined') {
  document.addEventListener('close', (e) => {
    if (e?.target?.id !== 'dlg-custom-engine' || !state) return;
    state.revision++;
    state = null;
    const result = $('#custom-engine-result');
    if (result) result.innerHTML = '';
  });
}

export const actions = {
  'custom-engine-open'() { openPreview(); },
  async 'custom-engine-preview'() { await preview(); },
  'custom-engine-cancel'() { cancel(); },
};
