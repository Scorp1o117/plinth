// The network check (0.1.8 network UX): one report, drawn on the first-run wizard and in Settings › Network.
//
// The backend probes every source Plinth would use and answers rows plus a suggestion (`real/netdiag.rs`,
// `plinth_runtime::netdiag`). This module words the rows in the interface language, never the other way round: a state
// is a word from the report, and every sentence comes from the catalog. Applying a suggestion is a `settings_set`
// patch the person asked for; nothing here writes a setting on its own.
import { esc, ico } from './util.js';
import { S } from './store.js';
import { api } from './api.js';
import { t, th, raw, fmtDateTime } from './i18n.js';

/** The last report, the run in flight, and whether the suggestion was put aside. Shared by both screens. */
export const NET = { report: null, busy: false, error: null, source: '', kept: false, at: 0 };

const GROUP_ORDER = ['model', 'engine', 'update'];
const GROUP_ICON = { model: 'globe', engine: 'engine-llama', update: 'download' };
const STATE_STYLE = {
  ok: ['sage', 'check'],
  needs_token: ['mist', 'key'],
  throttled: ['sand', 'clock'],
  wrong_address: ['sand', 'warning'],
  server_error: ['sand', 'warning'],
  blocked: ['rose', 'error'],
  skipped: ['mist', 'minus'],
};

/** Run the probes. The caller re-renders itself when the promise settles; this only holds the state. */
export async function diagnose(opts = {}) {
  NET.busy = true;
  NET.error = null;
  try {
    const r = await api.networkDiagnose({ timeout_ms: opts.timeout_ms ?? 4000, ...(opts.groups ? { groups: opts.groups } : {}) });
    NET.report = r.report;
    NET.source = r.network_source || NET.source;
    NET.at = r.report?.checked_at_ms || Date.now();
    NET.kept = false;
    return NET.report;
  } catch (e) {
    NET.report = null;
    NET.error = e.message || String(e);
    return null;
  } finally {
    NET.busy = false;
  }
}

/** The order the report suggests, or null. */
export const suggestion = () => (NET.report?.recommendation?.changed && !NET.kept ? NET.report.recommendation : null);

/**
 * After "use this order" the suggestion is the current order, so it is no longer a suggestion: the rows stay as the
 * evidence of why it was made, the block becomes "the current order works".
 */
export function markApplied() {
  if (NET.report?.recommendation) NET.report.recommendation.changed = false;
  NET.kept = false;
}

/**
 * The settings patch that carries a suggestion: exactly the four lists and the provenance word, the same object
 * `Recommendation::patch` builds in Rust. Nothing else of the report is stored.
 */
export const patchOf = (rec) => ({
  source_order: rec.source_order,
  endpoints: rec.endpoints,
  modelscope_endpoints: rec.modelscope_endpoints,
  github_mirrors: rec.github_mirrors,
  network_source: 'detected',
});

const orderWord = (o) => t(`netdiag.order.${o || 'huggingface_only'}`);
const hostOf = (u) => String(u || '').replace(/^https?:\/\//, '').replace(/\/+$/, '');
const listText = (list) => (list || []).map(hostOf).join(' · ');

function stateLine(p, timeoutMs) {
  const secs = Math.max(1, Math.round((timeoutMs || 4000) / 1000));
  const hint = t(`netdiag.hint.${p.state}`, { ms: p.elapsed_ms ?? 0, secs, status: p.http_status ?? '' });
  return esc(hint);
}

/** One row: the source, what answered, how long it took, and what to do about it. */
function row(p, timeoutMs) {
  const [tone, icon] = STATE_STYLE[p.state] || STATE_STYLE.skipped;
  const ms = p.state === 'ok' && p.elapsed_ms ? ` <span class="t-meta mono">${esc(t('netdiag.ms', { ms: p.elapsed_ms }))}</span>` : '';
  const status = p.http_status ? ` <span class="t-meta mono">HTTP ${p.http_status}</span>` : '';
  return `<li data-source="${esc(p.name)}" data-state="${esc(p.state)}">
    <span class="grow"><span class="t-item">${esc(p.name)}${ms}${status}</span>
      <span class="t-meta mono" title="${esc(p.url)}">${esc(p.url)}</span>
      <span class="t-meta">${stateLine(p, timeoutMs)}</span></span>
    <span class="badge ${tone} plain">${ico(icon, true)}${esc(t(`netdiag.state.${p.state}`))}</span></li>`;
}

/** Every checked source, grouped. `only` limits it to the groups a caller cares about. */
export function sourcesHtml(report, only = GROUP_ORDER) {
  if (!report) return '';
  return GROUP_ORDER.filter((g) => only.includes(g))
    .map((g) => {
      const rows = (report.probes || []).filter((p) => p.group === g);
      if (!rows.length) return '';
      return `<div class="stack-sm" data-group="${g}">
        <p class="t-eyebrow">${ico(GROUP_ICON[g] || 'globe', true)} ${t(`netdiag.group.${g}`)}</p>
        <ul class="items">${rows.map((p) => row(p, report.timeout_ms)).join('')}</ul></div>`;
    })
    .join('');
}

/**
 * What the check makes of the sources, in one or two sentences: which kind answers, and what that means for the person.
 * Shown under the first-run line and at the top of the Settings card.
 */
export function summaryLines(report) {
  if (!report) return [];
  const r = report.recommendation;
  const out = [];
  if (r.offline) {
    out.push(t('netdiag.summary.offline'));
    return out;
  } else {
    if (r.models_ok) out.push(t('netdiag.summary.models_ok', { list: listText(report.probes.filter((p) => p.group === 'model' && (p.state === 'ok' || p.state === 'needs_token')).map((p) => p.name)) }));
    else out.push(t('netdiag.summary.models_blocked'));
    const probes = report.probes || [];
    const engineDirectBlocked = ['github.com', 'api.github.com'].some((n) => probes.some((p) => p.group === 'engine' && p.name === n && p.state === 'blocked'));
    const mirrorOk = probes.some((p) => p.group === 'engine' && !['github.com', 'api.github.com'].includes(p.name) && p.state === 'ok');
    if (!r.engines_ok) out.push(t(r.github_api_ok ? 'netdiag.summary.engine_checksum_only' : 'netdiag.summary.engine_blocked'));
    else if (engineDirectBlocked && mirrorOk) out.push(t('netdiag.summary.engine_via_mirror'));
    if (!r.update_ok) out.push(t('netdiag.summary.update_blocked'));
    if (r.models_ok && r.engines_ok && r.update_ok) out.push(t('netdiag.summary.all_ok'));
  }
  return out;
}

/** The suggestion: the order the report would use, what it changes, and the two explicit buttons. */
export function suggestionHtml(report) {
  if (!report) return '';
  const r = report.recommendation;
  const suggest = suggestion();
  if (!suggest) {
    if (NET.kept) return `<p class="t-meta" id="netdiag-order-now">${ico('check', true)} ${t('netdiag.suggest.kept')}</p>`;
    return r.offline
      ? `<p class="t-meta" id="netdiag-order-now">${ico('info', true)} ${t('netdiag.suggest.offline')}</p>`
      : `<p class="t-meta" id="netdiag-order-now">${ico('check', true)} ${t('netdiag.suggest.none')}</p>`;
  }
  const now = `${t('netdiag.suggest.now')}: ${esc(orderWord(S.settings?.source_order))}`;
  return `<div class="notice ok-note" id="netdiag-suggest">
    <div class="grow"><p class="t-item">${t('netdiag.suggest.title')}</p>
      <p class="t-meta">${now} → <b>${esc(orderWord(suggest.source_order))}</b></p>
      <p class="t-meta">${th('netdiag.suggest.model_bases', { list: raw(listText(suggest.endpoints)) })}</p>
      ${suggest.modelscope_endpoints?.length ? `<p class="t-meta">${th('netdiag.suggest.modelscope_bases', { list: raw(listText(suggest.modelscope_endpoints)) })}</p>` : ''}
      <p class="t-meta">${th('netdiag.suggest.mirrors', { list: raw(listText(suggest.github_mirrors) || t('netdiag.suggest.no_mirror')) })}</p>
      <p class="t-meta">${t('netdiag.suggest.why')}</p>
      <div class="chips">
        <button class="btn btn-primary sm" data-action="netdiag-apply">${ico('check', true)}${t('netdiag.suggest.apply')}</button>
        <button class="btn btn-outline sm" data-action="netdiag-keep">${t('netdiag.suggest.keep')}</button>
      </div></div></div>`;
}

/**
 * The ways that still work when a source is gone: a local file for a model, a copied address for any tool, an engine
 * build the person obtained elsewhere, and a manual install of Plinth itself. Never a dead end.
 */
export function nextHtml(report) {
  const r = report?.recommendation;
  if (!r?.next?.length) return '';
  const label = { import_model: t('netdiag.next.import_model'), copy_link: t('netdiag.next.copy_link'), engine_import: t('netdiag.next.engine_import'), manual_update: t('netdiag.next.manual_update') };
  const icon = { import_model: 'folder', copy_link: 'copy', engine_import: 'engine-llama', manual_update: 'download' };
  return `<div class="stack-sm" id="netdiag-next">
    <p class="t-item">${ico('info', true)} ${t('netdiag.next.title')}</p>
    <p class="t-meta">${t('netdiag.next.hint')}</p>
    <div class="chips">${r.next.map((a) => `<button class="btn btn-outline sm" data-action="netdiag-next" data-next="${esc(a)}">${ico(icon[a] || 'link', true)}${esc(label[a] || a)}</button>`).join('')}</div></div>`;
}

/** The addresses the copy button puts on the clipboard: every official source of the three journeys. */
export function linkText(report) {
  const repo = 'Scorp1o117/plinth';
  const manifest = (S.settings?.update_endpoint || '').trim() || `https://github.com/${repo}/releases/latest/download/latest.json`;
  const lines = [
    t('netdiag.copy.head', { version: S.settings?.version || '' }),
    `${t('netdiag.copy.manifest')}: ${manifest}`,
    `${t('netdiag.copy.site')}: https://plinth.sc117.org/`,
    `Hugging Face: ${(S.settings?.endpoints || []).join(' , ') || 'https://huggingface.co'}`,
    `ModelScope: ${(S.settings?.modelscope_endpoints || []).join(' , ') || 'https://modelscope.cn'}`,
    `${t('netdiag.copy.engines')}: https://github.com/${repo}/releases`,
    report?.recommendation?.next?.length ? `${t('netdiag.copy.checked')}: ${fmtDateTime(report.checked_at_ms)}` : '',
  ].filter(Boolean);
  return lines.join('\n');
}

/** What the first-run wizard keeps in `desktop-ui.json`, so a later start does not probe again by itself. */
export function remember(report) {
  const r = report?.recommendation;
  if (!r) return Promise.resolve();
  return api
      .setSettings({ network_first_run: { checked_at: report.checked_at_ms, models_ok: r.models_ok, engines_ok: r.engines_ok, update_ok: r.update_ok, offline: r.offline, suggested: r.source_order, changed: r.changed } })
      .then((s) => { S.settings = s; })
      .catch(() => {});
}

/** True when this PC has never been checked (the wizard runs the check once, quietly, on the first page). */
export const firstRunPending = () => !S.settings?.network_first_run?.checked_at;

/** The three words the settings store keeps for where the order came from. The store is the truth; the last report is
 *  only the word to show before a settings read has answered. */
export const sourceWord = () => S.settings?.network_source || NET.source || 'default';

/** One line for the wizard: short enough for the welcome page, complete enough to be useful. */
export function shortLine(report) {
  if (!report) return '';
  const r = report.recommendation;
  if (r.offline) return t('netdiag.first.offline');
  if (!r.models_ok) return t('netdiag.first.models_blocked');
  if (!r.engines_ok || !r.update_ok) return t('netdiag.first.partly_blocked');
  return t('netdiag.first.ok');
}
