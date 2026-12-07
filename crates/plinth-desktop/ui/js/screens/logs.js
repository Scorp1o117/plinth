// Logs: what the app did, in order, and the state of the unified API. Settings live in settings.js.
import { $, esc, ico, toast, tabBar, fmtTime, copyButton } from '../util.js';
import { S } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, lz } from '../i18n.js';

const el = () => $('[data-view=logs]');
const L = { level: 'all' };
const LEVEL = { info: lz('logs.info'), warn: lz('logs.warning'), error: lz('common.error') };

function lines() {
  return S.logs.filter((l) => L.level === 'all' || l.level === L.level).slice(-200);
}
const lineHtml = (l) => `<p class="ll ${l.level}"><span class="t">${fmtTime(l.ts_ms)}</span><span class="lv">${LEVEL[l.level]}</span><span class="src">${esc(l.source)}</span><span class="tx">${esc(l.text)}</span></p>`;

export function render() {
  const s = S.settings || {}, g = S.gateway;
  const demo = s.mock_fail || '';
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">Logs</p><h1 class="t-display" id="h-logs" tabindex="-1">${t('common.monitor')}</h1></div>
    <p class="t-meta">${t('logs.look_here_first_when_something')}</p>
  </div>
  ${tabBar('monitor')}
  <div class="grid g-8-4">
    <section class="card" aria-labelledby="h-log">
      <header><h2 class="t-card" id="h-log">${t('logs.activity_log')}</h2><div class="tabs" role="tablist" aria-label="${ta('logs.filter_by_type')}">${[['all', t('logs.all')], ['info', t('logs.info')], ['warn', t('logs.warning')], ['error', t('common.error')]].map(([k, l]) => `<button class="tab" role="tab" aria-selected="${L.level === k}" data-action="log-level" data-level="${k}">${l}</button>`).join('')}</div></header>
      <div class="log" id="log-box" role="log" aria-label="${ta('logs.activity_log')}" tabindex="0">${lines().map(lineHtml).join('') || t('logs.no_entries_yet')}</div>
      <div class="chips"><button class="btn btn-pebble sm" data-action="log-copy">${ico('copy', true)}<span>${t('logs.copy_all')}</span></button><button class="btn btn-ghost sm" data-action="log-refresh">${ico('refresh', true)}${t('common.refresh')}</button></div>
    </section>
    <section class="card" aria-labelledby="h-gw">
      <header><h2 class="t-card" id="h-gw">${t('logs.unified_api')}</h2><span class="badge ${g?.listening ? 'sage' : 'mist'}">${g?.listening ? t('logs.on') : t('logs.off')}</span></header>
      <dl class="kv"><dt>${t('logs.address')}</dt><dd class="mono">${esc(g?.base_url || '')}</dd><dt>${t('common.requests_handled')}</dt><dd>${g?.requests ?? 0}</dd><dt>${t('logs.current_model')}</dt><dd>${esc(g?.active_model || t('common.none'))}</dd></dl>
      ${g?.error ? `<div class="notice">${ico('warning')}<span>${th('logs.try_another_port', { error: g.error })}</span></div>` : ''}
    </section>
  </div>
  ${S.gateway?.mock ? `<section class="card" aria-labelledby="h-dev">
    <header><h2 class="t-card" id="h-dev">${t('logs.demo_switches')}</h2><span class="badge lavender">${t('logs.demo_backend_only')}</span></header>
    <p class="t-meta">${t('logs.make_the_demo_backend_fail')}</p>
    <div class="seg" role="radiogroup" aria-label="${ta('logs.simulate_a_failure')}">${[['', t('logs.no_simulation')], ['download', t('logs.mirror_failed_switching_source')], ['download_all', t('logs.all_downloads_failed')], ['space', t('logs.not_enough_disk_space')], ['start', t('logs.failed_to_start')]].map(([k, l]) => `<label><input type="radio" name="mockfail" value="${k}" ${demo === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div>
  </section>` : ''}`;
  const b = $('#log-box'); if (b) b.scrollTop = b.scrollHeight;
}

export function update(what) {
  if (what !== 'log') return;
  const b = $('#log-box'); if (!b) return;
  const l = S.logs[S.logs.length - 1];
  if (L.level !== 'all' && l.level !== L.level) return;
  b.insertAdjacentHTML('beforeend', lineHtml(l).replace('class="ll', 'class="ll new'));
  b.scrollTop = b.scrollHeight;
}

export const actions = {
  'log-level'(b) { L.level = b.dataset.level; render(); },
  'log-copy'(b) { copyButton(b, lines().map((l) => `${fmtTime(l.ts_ms)} [${l.level}] ${l.source}: ${l.text}`).join('\n')); },
  async 'log-refresh'() { S.logs = await api.logs(300); render(); toast(t('logs.log_refreshed'), 'refresh'); },
};

export async function onChange(e) {
  const box = e.target;
  if (box.name === 'mockfail') { S.settings = await api.setSettings({ mock_fail: box.value }); toast(box.value ? t('logs.a_simulated_failure_will_appear') : t('logs.simulated_failures_turned_off'), 'info'); }
}