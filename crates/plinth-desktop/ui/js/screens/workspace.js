// Studio: the current model and engine, start/stop, API address, memory, savings, things that need attention.
import { $, esc, ico, toast, bad, go, fmtGb, gb, redrawKeepFocus, hint, isPlainSlow, ENGINE_NAME, errorBlock, applyVars, fmtTps, setVar } from '../util.js';
import { S, selectedCard, librarySelection, fileOf, setCurrent, notify, currentSavePending, currentSavingMessage, sameSelection, buildKeyOf } from '../store.js';
import { legacyBanner } from './settings.js';
import { api } from '../api.js';
import { H, ensureModels, ensureRunning, ensureBench, rowOf, idOf, visionBadge, autoBadge, benchPanel, patchBench, loadInfo, liveTps, isLiveTps, defaultProfileFor, optionsText, engineName, buildText } from '../hub.js';
import { studioMotion, tweenText } from '../motion.js';
import { beforeLaunch, launchAdvice, launchIssue, launchNotice } from '../launchcheck.js';
import { t, th, ta, raw, msgText } from '../i18n.js';

import { runActive } from '../downloadbadge.js';
import { phaseOf } from '../downloadphase.js';
import { phaseText } from './downloads.js';

const el = () => $('[data-view=workspace]');
let lastHead = '', lastState = '';
let retrying = null;

const stopRetry = (i) => i.state === 'error' && i.message?.code === 'stop_failed' && i.stop_retry;

const haveFiles = (cur) => !!librarySelection(cur);

function head() {
  const i = S.instance, cur = S.current, c = selectedCard(cur);
  const eng = ENGINE_NAME[i.state !== 'stopped' ? i.engine : cur?.engine] || '';
  const retry = stopRetry(i);
  if (retry) return { state: 'error', eyebrow: t('studio.error', { eng }), title: t('studio.stop_failed'), main: ['stop', t('studio.retry_stop')], err: true, retry };
  if (i.state === 'running' && S.gateway?.listening === false) return { state: 'running', eyebrow: t('app.service_not_connected'), title: i.name || i.repo, main: ['settings', t('studio.open_settings')], to: 'settings' };
  if (i.state === 'running') return { state: 'running', eyebrow: t('studio.running', { eng }), title: i.name || i.repo, main: ['chat', t('studio.chat_now')], to: 'chat' };
  if (i.state === 'starting') return { state: 'starting', eyebrow: t('studio.starting', { eng }), title: i.name || i.repo, main: ['download', t('studio.view_downloads')], busy: true, to: 'downloads' };
  if (i.state === 'stopping') return { state: 'stopping', eyebrow: t('studio.stopping', { eng }), title: t('common.stopping'), main: ['loader', t('studio.stopping_2')], busy: true };
  const stage = ['convert', 'launch'].find(k => S.run?.steps?.[k]?.state === 'running');
  if (stage && !S.run.finished && !S.run.error && !S.run.cancelled) return { state: 'transfer', eyebrow: t('prepare.step.' + stage), title: S.run.plan?.name || S.run.plan?.repo, main: ['prepare', t('common.go_to_prepare')], to: 'prepare' };
  if (runActive(S.run)) return { state: 'transfer', eyebrow: phaseText(phaseOf(S.run)), title: S.run.plan?.name || S.run.plan?.repo || t('common.downloads'), main: ['download', t('studio.view_downloads')], to: 'downloads' };
  if (i.state === 'error' && cur && (!i.repo || (i.repo === cur.repo && i.file === cur.file))) return { state: 'error', eyebrow: t('studio.error', { eng }), title: t('studio.didnt_start'), main: ['restart', t('studio.try_again')], err: true };
  if (cur && S.run?.error && S.run.plan?.repo === cur.repo && S.run.plan.file === cur.file && !haveFiles(cur)) {
    const failed = ['launch', 'convert'].includes(S.run.error.step) ? 'downloads.outcome_startup_failed'
      : S.run.steps?.download?.phase === 'verifying' ? 'downloads.verify_failed' : 'downloads.outcome_failed';
    return { state: 'transfer', eyebrow: t(failed), title: S.run.plan.name || cur.repo, main: ['download', t('studio.view_downloads')], to: 'downloads' };
  }
  if (!cur) return { state: 'empty', title: t('studio.first_chat'), eyebrow: S.library.length ? t('assets.model_library') : t('studio.no_model_yet'), main: S.library.length ? ['assets', t('studio.see_downloaded')] : ['discover', t('studio.find_fit')], to: S.library.length ? 'models/downloaded' : 'models/find' };
  if (S.gateway?.listening === false && haveFiles(cur)) return { state: 'stopped', eyebrow: t('app.service_not_connected'), title: c?.name || cur.repo, main: ['settings', t('studio.open_settings')], to: 'settings' };
  if (!haveFiles(cur)) return { state: 'stopped', eyebrow: t('studio.not_downloaded', { eng }), title: c?.name || cur.repo, main: ['prepare', t('common.prepare_and_start')] };
  return { state: 'stopped', eyebrow: t('studio.ready', { eng }), title: c?.name || cur.repo, main: ['start', t('studio.start_model')] };
}

function meta(h) {
  const i = S.instance, cur = S.current, c = selectedCard(cur), f = c && fileOf(c, cur.file);
  if (i.state === 'running') {
    const memory = i.vram_mb != null ? `<span>${ico('gpu', true)}${fmtGb(i.vram_mb / 1024)}</span>` : '';
    return memory + (i.port ? `<span>${ico('link', true)}:${esc(i.port)}</span>` : '');
  }
  if (f && h.state === 'stopped' && cur) return `${f.verdict?.vram_gb == null ? '' : `<span>${ico('gpu', true)}${th('studio.estimated_vram_gb', { vram_gb: raw(gb(f.verdict?.vram_gb)), estimate: raw(f.verdict.estimate === false ? t('studio.measured') : t('studio.estimate')) })}</span>`}${f.size_gb == null ? '' : `<span>${ico('disk', true)}${th('studio.file', { size_gb: raw(fmtGb(f.size_gb)) })}</span>`}<span>${esc(ENGINE_NAME[f.native_engine] || f.quant)}</span>`;
  return '';
}

/** "This model has a newer version on Hugging Face" for models Plinth downloaded. */
export function hfNotices() {
  const u = S.settings?.hf_updates || [];
  if (!u.length) return '';
  return `<section class="card" id="hf-updates" aria-labelledby="h-hfu"><header><h2 class="t-card" id="h-hfu">${t('studio.new_model_version')}</h2><span class="badge sand">${u.length}</span></header>
    <ul class="items">${u.map((x) => `<li>${ico('download', true)}<span class="grow"><span class="t-item">${esc(x.name)}</span><span class="t-meta">${th('studio.was_updated_on_hugging_face', { repo: x.repo, changed: raw(x.changed.length) })}</span></span><button class="btn btn-ghost sm" data-action="hf-dismiss" data-repo="${esc(x.repo)}">${t('studio.got_it')}</button></li>`).join('')}</ul></section>`;
}

/** The live strip on the slab: VRAM and decode speed, a link to the monitor page. Updated in place by updateStrip(). */
function stripNumbers() {
  const m = S.mon.model, g = S.mon.sample?.gpus?.[0];
  const generating = m?.state === 'generating';
  const sp = liveTps(m);
  return {
    generating,
    vram: g?.vram_used_mib != null ? `${(g.vram_used_mib / 1024).toFixed(1)} GB` : '—',
    tps: sp != null ? `${fmtTps(sp)} tok/s` : '—',
    label: generating ? (isLiveTps(m) ? t('studio.generating_live_speed') : t('common.generating')) : sp != null ? t('common.latest') : t('studio.idle'),
  };
}

/** Tags under the model name: how it was loaded, that it can see pictures, which saved profile it uses. */
function slabTags() {
  const i = S.instance, cur = S.current, up = i.state !== 'stopped';
  const repo = up ? i.repo : cur?.repo, file = up ? i.file : cur?.file;
  if (!repo) return '';
  const row = rowOf(up ? (i.library_id || idOf(repo, file)) : (cur?.library_id || idOf(repo, file))), tags = [];
  if (up && i.origin === 'auto') tags.push(autoBadge());
  if (row?.vision) tags.push(visionBadge(row));
  if (i.state === 'running' && i.profile) tags.push(`<span class="badge mist plain">${ico('save', true)}${th('studio.profile', { profile: i.profile })}</span>`);
  return tags.length ? `<div class="slab-tags" id="slab-tags">${tags.join('')}</div>` : '';
}

/** The loading bar on the slab: real progress from the engine monitor, labelled as an estimate when it is one. */
function slabLoad() {
  if (S.instance.state !== 'starting') return '';
  const li = loadInfo(S.mon.model?.state === 'loading' ? S.mon.model : null);
  return `<div class="slab-load" id="slab-load"><div class="bar${li.pct == null ? ' indet' : ''}" id="sl-load-bar" data-p="${(li.pct ?? 0.4).toFixed(3)}" role="progressbar" aria-label="${ta('common.load_progress')}" ${li.pct == null ? '' : `aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(li.pct * 100)}"`}><i></i></div><span class="t-meta" id="sl-load-text">${esc(li.text)}</span></div>`;
}
function stripHtml() {
  const n = stripNumbers();
  return `<a class="slab-live" id="slab-live" href="#/monitor" data-g="${n.generating}" aria-label="${ta('studio.see_the_monitor_page_vram')}">
    <span class="strip-plate" aria-hidden="true"></span>
    <span class="sl-dot" aria-hidden="true"></span>
    <span class="sl-k" id="sl-label">${n.label}</span>
    <span class="sl-i">${ico('gpu', true)}${th('studio.gpu_in_use', { vram: raw(n.vram) })}</span>
    <span class="sl-i">${ico('gauge', true)}${th('studio.generation', { tps: raw(n.tps) })}</span>
    <span class="sl-go">${t('common.monitor')}${ico('chevron-right', true)}</span>
  </a>`;
}
const setText = (id, t) => { const e = document.getElementById(id); if (e && e.textContent !== t) e.textContent = t; };
/** Called on every sample while this page is open: change text only, no re-render. */
export function updateStrip() {
  const a = document.getElementById('slab-live');
  if (!a || document.hidden) return;
  const n = stripNumbers();
  if (a.dataset.g !== String(n.generating)) a.dataset.g = String(n.generating);
  setText('sl-label', n.label); tweenText(document.getElementById('sl-vram'), n.vram); tweenText(document.getElementById('sl-tps'), n.tps);
  const bar = document.getElementById('sl-load-bar');
  if (bar) {
    const li = loadInfo(S.mon.model?.state === 'loading' ? S.mon.model : null);
    bar.classList.toggle('indet', li.pct == null);
    setVar(bar, '--p', (li.pct ?? 0.4).toFixed(3));
    if (li.pct == null) { bar.removeAttribute('aria-valuenow'); } else { bar.setAttribute('aria-valuenow', String(Math.round(li.pct * 100))); }
    setText('sl-load-text', li.text);
  }
}

/** Anything else that changed: the speed-test panel patches itself, other notices redraw the page. */
export function update(what) {
  if (what === 'bench') {
    const p = document.getElementById('ws-bench');
    // A running benchmark's tick moves only its bar (issue #70); a start/finish redraws the panel once.
    if (p && patchBench(document, 'ws-bench')) return;
    if (p) { p.outerHTML = benchPanel('ws-bench'); applyVars(el()); }
    return;
  }
  render();
}

/** What is running, as the engine reports it (GET /running): engine, build, options, who loaded it. */
function runCard() {
  const r = H.running, i = S.instance;
  const origin = (r?.origin || i.origin) === 'auto' ? autoBadge() : t('studio.started_manually');
  const st = (k, v) => `<div class="stat"><span class="t-meta">${k}</span><b>${v}</b></div>`;
  const body = r
    ? `<dl class="stat-grid">${st(t('common.engine'), esc(engineName(r.engine)))}${st(t('common.build'), esc(buildText(r.build && typeof r.build === 'object' ? r.build : { version: r.build })))}${st(t('common.start_options'), esc(optionsText(r.options, r.preset)))}${st(t('studio.saved_profiles'), esc(i.profile || t('studio.none_used')))}</dl>`
    : `<p class="t-meta">${H.error ? esc(H.error) : t('common.reading')}</p>`;
  return `<section class="card" aria-labelledby="h-run"><header><h2 class="t-card" id="h-run">${t('studio.current_run_profile')}</h2>${origin}</header>${body}<p class="t-meta pin-end">${t('studio.run_it_again_with_a')}</p></section>`;
}
function benchRow() {
  if (S.instance.state !== 'running') return '';
  return `<div class="grid g-8-4" id="ws-bench-row">
    <section class="card" aria-labelledby="h-bench"><header><h2 class="t-card" id="h-bench">${t('common.benchmark')}</h2><span class="badge mist">${esc(S.instance.name || '')}</span></header>${benchPanel('ws-bench')}</section>
    ${runCard()}
  </div>`;
}

// Only retain sessions actually observed in this window. A library listing has no usage order.
const recent = [];
function rememberRun(i) {
  const key = JSON.stringify([i.repo, i.file, i.engine]);
  const at = recent.findIndex(row => row.key === key);
  if (at >= 0) recent.splice(at, 1);
  recent.unshift({ key, name: i.name || i.repo, file: i.file, repo: i.repo });
  recent.length = Math.min(recent.length, 3);
}

function nextSteps(h, url) {
  const steps = [];
  const link = (to, label) => `<button class="btn btn-ghost sm" data-action="goto" data-to="${to}">${label}</button>`;
  if (h.to === 'chat') {
    steps.push([t('studio.ask'), t('studio.ask_hint'), link('chat', t('common.chat'))]);
    if (url) steps.push([t('studio.connect'), t('studio.connect_hint'), `<button class="btn btn-ghost sm" data-action="copy" data-copy="${esc(url)}">${t('common.copy_address')}</button>`]);
  } else if (h.state === 'transfer' || h.busy) {
    steps.push([t('studio.view_downloads'), t('downloads.active_hint'), link('downloads', t('common.downloads'))]);
  } else if (h.err || h.to === 'settings') {
    steps.push([t('studio.view_logs'), t('studio.review_hint'), link('monitor/logs', t('studio.view_logs'))]);
  } else if (h.state === 'empty') {
    steps.push([t('studio.find_fit'), t('studio.find_hint'), link('models/find', t('nav.find_models'))]);
  } else {
    steps.push([t('assets.launch_params'), t('studio.params_hint'), link('prepare/config', t('assets.launch_params'))]);
  }
  if (h.to !== 'chat') steps.push([t('common.models'), t('studio.local_hint'), link('models/downloaded', t('studio.see_downloaded'))]);
  steps.push([t('studio.monitor'), t('studio.monitor_hint'), link('monitor', t('common.monitor'))]);
  return `<section class="card next-card"><h2 class="t-card">${t('studio.next')}</h2>
    ${steps.map(([name, note, action], n) => `<div class="next-step"><b>${n + 1}</b><div><strong>${name}</strong><p class="t-meta">${note}</p></div>${action}</div>`).join('')}
  </section>`;
}

export function render() {
  const h = head(), i = S.instance, cur = S.current, c = selectedCard(cur), f = c && fileOf(c, cur.file);
  const on = i.state === 'running', transfer = h.state === 'transfer';
  const file = transfer ? S.run.plan?.file : i.state !== 'stopped' && (on || h.busy || h.err) ? i.file : cur?.file;
  const gpus = S.hw?.gpus || [], ram = S.hw?.ram?.total_gb;
  if (on) rememberRun(i);
  const url = S.gateway?.listening && S.gateway.base_url;
  const verdict = f?.verdict;
  const saved = S.savedGb || 0;
  ensureModels(); ensureRunning(); ensureBench();
  const attention = [];
  const local = haveFiles(cur);
  const runtimeWarning = on && i.runtime_warning
    ? `<div class="notice caution studio-runtime-warning" role="status">${ico('warning')}<div class="grow"><p class="t-item">${esc(t('studio.runtime_notice'))}</p><p class="t-meta">${esc(msgText(i.runtime_warning))}</p></div></div>`
    : '';
  const check = h.err ? i.message || { code: 'start_failed' } : h.state === 'stopped' && local
    ? beforeLaunch(S.gateway, S.engines.find((e) => e.id === cur.engine), verdict) : null;
  // A finding with `severity: 'warn'` (a support list, an estimate, a free-RAM note) is advice beside Start: it never
  // paints the slab as failed and never stands in the attention list as something that stops the person. Only a real
  // block (or the start's own error) does that.
  const blocking = check?.severity === 'warn' ? null : check;
  const advice = check?.severity === 'warn' ? check : null;
  if (blocking && !h.retry) {
    if (!h.err) {
      h.eyebrow = ENGINE_NAME[cur.engine] || cur.engine;
      h.title = t('launchCheck.before');
    }
    const { reason, label, action } = launchIssue(blocking);
    attention.push({ what: t(h.err ? 'studio.the_engine_didnt_start' : 'launchCheck.before'), why: reason, next: [{ label, action }] });
  }
  // A failed start offers the next engine of the order ([`plinth_engines::recommend`], one button, never automatic): the Studio shows
  // it before the logs line, so the way forward is the first thing seen.
  if (h.err && !h.retry && i.fallback && i.engine === cur?.engine) attention.push({ what: th('studio.try_engine_offer', { engine: i.fallback.name }), why: msgText(i.fallback.reason), next: [{ label: t('studio.try_engine', { engine: i.fallback.name }), action: 'start-fallback' }] });
  if (S.gateway?.listening === false && h.state !== 'empty' && (!blocking || blocking.code !== S.gateway.error?.code)) attention.push({ what: t('studio.the_unified_api_isnt_open'), why: msgText(S.gateway.error) || t('studio.the_port_may_be_in'), next: [{ label: t('studio.open_settings'), action: 'open-settings' }] });
  // Only a plain "slower" verdict is worth a line here. A backend that labels a slow one (`level_label`: unverified,
  // e.g. the architecture list does not name it, there is no estimate, or it is an embedding model) has already said
  // what it means: repeating it as "this combination will be slower" would be a second, wrong sentence.
  if (isPlainSlow(verdict) && cur && h.state === 'stopped') attention.push({ what: t('studio.this_combination_will_be_slower'), why: msgText(verdict.reason), next: [{ label: t('studio.see_smaller_versions'), action: 'choose-file' }] });
  const expanded = el().querySelector('.studio-more')?.open;
  const paint = () => {
  el().innerHTML = `
  ${legacyBanner()}
  <div class="page-head">
    <div><div class="page-title-row"><h1 class="t-display" id="h-workspace" tabindex="-1">${t('common.studio')}</h1>
      ${on ? `<span class="badge sage plain">${t('downloads.server_running')}</span>` : ''}</div>
      <p class="t-meta">${t('studio.intro')}</p></div>
    <button id="ws-manage" class="btn btn-ghost sm" data-action="goto" data-to="instances">${ico('tuning', true)}${t('common.instances')}</button>
  </div>
  <div class="studio-grid">
    <section class="slab" id="slab" data-state="${h.state}" aria-label="${ta('studio.current_model_and_engine')}">
      <svg class="emblem" viewBox="88 88 336 336" aria-hidden="true"><path class="e1" fill-rule="evenodd" d="M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z"/><rect class="e2" x="112" y="360" width="288" height="56" rx="16"/></svg>
      <p class="slab-model slab-status" role="status"><span class="pill-plate" aria-hidden="true"></span><span class="dot" aria-hidden="true" data-s="${h.state}"></span>${esc(h.eyebrow)}</p>
      <h2 id="slab-title">${h.to === 'chat' ? t('studio.chat_ready') : esc(h.title)}</h2>
      ${h.to === 'chat' ? `<strong class="studio-model-name">${esc(h.title)}</strong>` : ''}
      ${file ? `<p class="t-meta slab-model">${esc(file)}</p>` : ''}
      ${transfer || !cur && !on ? '' : `<div class="meta">${meta(h)}</div>${slabTags()}`}
      ${on ? stripHtml() : ''}
      ${slabLoad()}
      ${runtimeWarning}
      ${h.retry ? `<p class="launch-check" role="alert">${esc(msgText(i.message))}</p>` : blocking ? launchNotice(blocking, { preview: !h.err }) : ''}
      ${advice ? launchAdvice(advice) : ''}
      <div class="acts">
        <button class="btn btn-slab" id="slab-main" ${h.retry ? `data-action="ws-retry-stop" data-retry="${esc(h.retry)}"` : 'data-action="ws-main"'} ${(h.busy && !h.to) || (h.retry && retrying === h.retry) ? 'aria-disabled="true"' : ''}>${ico(h.main[0], true)}<span>${esc(h.main[1])}</span></button>
        ${h.state === 'empty' ? `<button id="ws-import" class="btn btn-slab-ghost" data-action="import-open">${ico('folder', true)}${t('studio.import_local')}</button>` : ''}
        ${!transfer && !h.busy && cur && (!on || (cur.repo === i.repo && cur.file === i.file)) ? `<button id="ws-params" class="btn btn-slab-ghost" data-action="goto" data-to="prepare/config">${ico('tuning', true)}${t('assets.launch_params')}</button>` : ''}
        ${on ? `<button id="ws-stop" class="btn btn-slab-ghost" data-action="asset-stop">${ico('stop', true)}${t('common.stop')}</button>` : ''}
        ${transfer && h.to === 'prepare' ? `<button id="ws-downloads" class="btn btn-slab-ghost" data-action="goto" data-to="downloads">${t('studio.view_downloads')}</button>` : ''}
      </div>
    </section>
    ${nextSteps(h, url)}
  </div>
  ${url ? `<div class="api-pill">
    ${ico('api')}
    <div class="grow"><span class="t-meta">${t('studio.unified_api_this_pc_only')} ${hint('api')}</span><code id="api-url">${esc(url)}</code></div>
    <button id="ws-copy" class="btn btn-pebble sm" data-action="copy" data-copy="${esc(url)}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button>
  </div>` : ''}
  <div class="studio-overview">
    <section class="card"><h2 class="t-card">${t('studio.this_pcs_hardware')}</h2>
      ${gpus.map((g, n) => `<div class="studio-fact">${ico('gpu')}<div>GPU ${n} · ${esc(g.name || '—')}<p class="t-meta">${t('studio.vram')} · ${g.vram_gb != null ? fmtGb(g.vram_gb) : '—'}</p></div></div>`).join('')}
      <div class="studio-fact">${ico('ram')}${t('common.memory')} · ${ram != null ? fmtGb(ram) : '—'}</div>
    </section>
    <section class="card"><header><h2 class="t-card">${t('studio.recent')}</h2><button class="btn btn-ghost sm" id="ws-library" data-action="choose-file">${t('common.models')}</button></header>
      ${recent.length ? recent.map((r,n) => `<div class="studio-recent"><div><strong>${esc(r.name)}</strong><p class="t-meta">${esc(r.file)}</p></div>${on && !n ? `<span class="badge ink">${t('downloads.server_running')}</span>` : `<button class="btn btn-pebble sm" data-action="ws-recent" data-repo="${esc(r.repo)}" data-file="${esc(r.file)}">${t('downloads.open_model')}</button>`}</div>`).join('') : `<p class="t-meta">${t('studio.no_recent')}</p>`}
      ${saved > 0 ? `<p class="t-meta">${t('studio.reusing_existing_files_saves', { saved: fmtGb(saved) })}</p>` : ''}
    </section>
    <section class="card"><h2 class="t-card">${t('studio.needs_attention')}</h2>
      <div id="alerts">${attention.map((a) => `<div class="alert-row">${errorBlock(a)}</div>`).join('')}</div>
      ${runActive(S.run) ? `<button class="btn btn-pebble sm" data-action="goto" data-to="downloads">${esc(phaseText(phaseOf(S.run)))} · ${t('studio.view_downloads')}</button>` : !attention.length ? `<p class="t-meta">${t('studio.all_good')}</p>` : ''}
    </section>
  </div>
  ${hfNotices()}
  ${on ? `<details class="studio-more" ${expanded ? 'open' : ''}><summary>${t('common.benchmark')} · ${t('studio.current_run_profile')}</summary>${benchRow()}</details>` : ''}`;
  };
  const settle = studioMotion(el());
  redrawKeepFocus(el(), paint);
  applyVars(el());
  settle();
  if (lastHead !== h.title) { const box = $('#slab-title'); box.classList.add('swap'); lastHead = h.title; }
  if (lastState && lastState !== h.state) { const em = $('#slab .emblem'); em.classList.add('bump'); }
  lastState = h.state;
}

export const actions = {
  'ws-recent'(b) {
    const row = S.library.find(l => l.repo === b.dataset.repo && l.files.some(f => f.name === b.dataset.file));
    if (!row) { toast(t('studio.unavailable'), 'info'); return; }
    S.modelsFocus = row.id;
    go('models/downloaded');
  },
  async 'hf-dismiss'(b) { try { await api.hfDismiss(b.dataset.repo); S.settings = await api.settings(); notify('refresh'); } catch (e) { toast(e.message, 'error'); } },
  async 'ws-retry-stop'(btn) {
    const retry = btn.dataset.retry;
    if (!retry || retry !== stopRetry(S.instance) || retrying === retry) return;
    retrying = retry;
    btn.setAttribute('aria-disabled', 'true');
    try { await api.retryStop(retry); }
    catch (e) { toast(e.message, 'error'); }
    finally {
      if (retrying === retry) retrying = null;
      const current = el()?.querySelector('[data-action="ws-retry-stop"]');
      if (current?.dataset.retry === retry) current.removeAttribute('aria-disabled');
    }
  },
  async 'ws-main'(btn) {
    const i = S.instance, cur = S.current;
    const h = head();
    if (h.retry) return;
    if (h.to) return go(h.to);
    if (i.state === 'starting' || i.state === 'stopping') return;
    if (!cur) return go('models/find');
    if (!haveFiles(cur)) return go('prepare');
    // A Start cannot name a selection whose save has not answered: the page paints it, the backend has not saved it,
    // and a later refusal would leave the page and this request on different models. Starting the saved one instead
    // would run a model the page does not show, so the click is refused and worded.
    if (currentSavePending()) { toast(currentSavingMessage(), 'info'); return; }
    try {
      const preset = S.settings?.presets?.[cur.repo]?.[cur.file] ?? null;
      const profile = await defaultProfileFor(cur.repo, cur.file, cur.engine, cur.revision, cur.library_id || null);
      // The save can answer while the profile is read: a refusal restores the saved model, and this click must not
      // start either model by itself (the restored page and its message already say what happened).
      if (currentSavePending() || !sameSelection(S.current, cur)) return;
      await api.start(cur.repo, cur.file, cur.engine, preset, profile, cur.revision, cur.library_id || null, buildKeyOf(cur.build) || null);
    } catch (e) { bad(btn, e.message); }
  },
  async 'start-fallback'(btn) {
    const i = S.instance, cur = S.current, next = i.fallback?.engine;
    if (!cur || !next) return;
    // The person picked the offer, so it becomes their choice for this model (remembered like any other engine pick).
    // A selection still being saved is not one this click can build on: starting either model would be a guess.
    if (currentSavePending()) { toast(currentSavingMessage(), 'info'); return; }
    const saved = await setCurrent({ ...cur, engine: next });
    // A save that failed leaves the previous model on the page: starting the offered engine now would run something
    // the page does not show (and that a restart would not load). The refusal is already worded; nothing starts.
    if (!saved.ok) return;
    // A later click can replace this selection while its save is in flight; the offer must not start that other model.
    if (currentSavePending() || !sameSelection(S.current, saved.selection)) return;
    try { await api.start(cur.repo, cur.file, next, S.settings?.presets?.[cur.repo]?.[cur.file] ?? null, await defaultProfileFor(cur.repo, cur.file, next, cur.revision, cur.library_id || null), cur.revision, cur.library_id || null, buildKeyOf(saved.selection?.build) || null); } catch (e) { bad(btn, e.message); }
  },
};

