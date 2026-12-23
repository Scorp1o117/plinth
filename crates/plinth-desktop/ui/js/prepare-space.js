// The backend decides shortages with integer bytes. Rounded display values never gate a run.
import { esc, ico } from './util.js';
import { fmtBytes } from './downloadphase.js';
import { t, raw } from './i18n.js';

const size = n => n == null ? t('common.unknown') : n < 1000 ? t('prepare_space.bytes', { n: raw(n) }) : fmtBytes(n);
const freeLabel = v => t('prepare_space.free', { drive: v.label });
const need = (space, v) => space.unknown_size
  ? (v.peak ? t('prepare_space.atleast', { size: size(v.peak) }) : t('common.unknown'))
  : (v.estimated ? '≈ ' : '') + size(v.peak);

function spaceNotice(s) {
  if (!s) return '';
  const warnings = [];
  if (s.cross_volume) warnings.push(t('prepare_space.cross'));
  if (s.cache_uncertain) warnings.push(t('prepare_space.cache_missing'));
  if (s.unknown_size || s.volumes.some(v => v.free == null)) warnings.push(t('prepare_space.unknown'));
  if (s.volumes.some(v => v.estimated && v.peak > v.free && v.minimum <= v.free)) warnings.push(t('prepare_space.warning'));
  return warnings.join(' ');
}

function stats(s, v, first) {
  const stat = (k, val) => `<div class="stat"><span class="t-meta">${esc(k)}</span><b>${esc(val)}</b></div>`;
  return `<div class="stat-grid">
    ${stat(t('prepare_space.additional'), need(s, v))}
    ${stat(freeLabel(v), size(v.free))}
    ${first ? stat(t('prepare_space.reuse'), size(s.reuse + s.resumed)) : ''}
  </div>`;
}

function details(s, v) {
  const row = (k, n) => `<div class="split t-meta"><span>${esc(k)}</span><span>${size(n)}</span></div>`;
  return `<p class="t-item">${esc(v.label)} · ${need(s, v)}${v.estimated ? ' · ' + t('prepare_space.estimate') : ''}</p>
    ${row(t('prepare_space.files'), v.temp)}
    ${row(t('prepare_space.cache'), v.cache_copy)}
    ${row(t('prepare_space.model'), v.model_copy)}
    ${v.extra ? row(t('prepare_space.extra'), v.extra) : ''}
    ${v.reserve ? row(t('prepare_space.reserve'), v.reserve) : ''}`;
}

export function spacePanel(plan) {
  const s = plan?.space;
  if (!s?.volumes?.length) return '';
  const note = spaceNotice(s);
  const native = plan.native_download;
  const extra = (native?.engine_bytes || 0) + (native?.start_confirm?.write_bytes || 0);
  const engineEstimate = plan.engine_install?.needed && plan.engine_install?.download_available !== false && (plan.engine_install?.size_mb || 0) > 0;
  return `<div class="prep-space" aria-live="polite">
    ${s.volumes.map((v, i) => stats(s, v, !i)).join('')}
    ${note ? `<div class="notice">${ico('warning')}<span><strong>${t('prepare_space.check')}</strong> · ${esc(note)}</span></div>` : ''}
    ${extra ? `<p class="t-meta">${t('prepare_space.start', { size: size(extra) })}</p>` : ''}
    ${engineEstimate ? `<p class="t-meta eng-unpacked-note">${esc(t('prepare.engine_install_unpacked_note'))}</p>` : ''}
    <div class="split">
      <details><summary class="t-meta">${t('prepare_space.summary')}</summary>
        ${s.volumes.map(v => details(s, v)).join('')}
        <p class="t-meta">${t('prepare_space.links')}</p>
      </details>
      <button class="btn btn-ghost sm" data-action="prep-space-recheck">${t('prepare_space.recheck')}</button>
    </div>
  </div>`;
}

// The general dialog normally subtracts all network bytes from a single disk.
// A preallocated part or several drives make that calculation misleading.
export function spaceRows(s) {
  return s.volumes.flatMap(v => [[t('prepare_space.additional'), need(s, v)], [freeLabel(v), size(v.free)]])
    .concat([[t('prepare_space.reuse'), size(s.reuse + s.resumed)]]);
}
