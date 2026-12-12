// Studio: the current model and engine, start/stop, API address, memory, savings, things that need attention.
import { $, esc, ico, toast, bad, go, fmtGb, gb, redrawKeepFocus, hint, ENGINE_NAME, errorBlock, applyVars, fmtTps, setVar } from '../util.js';
import { S, selectedCard, librarySelection, fileOf, setCurrent, notify } from '../store.js';
import { legacyBanner } from './settings.js';
import { api } from '../api.js';
import { H, ensureModels, ensureRunning, ensureBench, rowOf, idOf, visionBadge, autoBadge, benchPanel, patchBench, loadInfo, liveTps, isLiveTps, defaultProfileFor, optionsText, engineName, buildText } from '../hub.js';
import { tweenText } from '../motion.js';
import { t, th, ta, raw, msgText } from '../i18n.js';

import { runActive } from '../downloadbadge.js';
import { phaseOf } from '../downloadphase.js';
import { phaseText } from './downloads.js';

const el = () => $('[data-view=workspace]');
let lastHead = '', lastState = '';

const haveFiles = (cur) => !!librarySelection(cur);

function head() {
  const i = S.instance, cur = S.current, c = selectedCard(cur);
  const eng = ENGINE_NAME[i.state !== 'stopped' ? i.engine : cur?.engine] || '';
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
  const row = rowOf(idOf(repo, file)), tags = [];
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

export function render() {
  const h = head(), i = S.instance, cur = S.current, c = selectedCard(cur), f = c && fileOf(c, cur.file);
  const on = i.state === 'running', transfer = h.state === 'transfer';
  const file = transfer ? S.run.plan?.file : i.state !== 'stopped' && (on || h.busy || h.err) ? i.file : cur?.file;
  const gpu = S.hw?.gpus?.[0], ram = S.hw?.ram?.total_gb;
  const url = S.gateway?.listening && S.gateway.base_url;
  const verdict = f?.verdict;
  const saved = S.savedGb || 0;
  ensureModels(); ensureRunning(); ensureBench();
  const attention = [];
  if (h.err) attention.push({ what: t('studio.the_engine_didnt_start'), why: msgText(i.message), next: [{ label: t('studio.view_logs'), action: 'open-logs' }] });
  // A failed start offers the next engine of the order ([`plinth_engines::recommend`], one button, never automatic): the Studio shows
  // it before the logs line, so the way forward is the first thing seen.
  if (h.err && i.fallback && i.engine === cur?.engine) attention.push({ what: th('studio.try_engine_offer', { engine: i.fallback.name }), why: msgText(i.fallback.reason), next: [{ label: t('studio.try_engine', { engine: i.fallback.name }), action: 'start-fallback' }] });
  if (S.gateway?.listening === false && h.state !== 'empty') attention.push({ what: t('studio.the_unified_api_isnt_open'), why: msgText(S.gateway.error) || t('studio.the_port_may_be_in'), next: [{ label: t('studio.open_settings'), action: 'open-settings' }] });
  if (verdict?.level === 'slow' && cur && h.state === 'stopped') attention.push({ what: t('studio.this_combination_will_be_slower'), why: msgText(verdict.reason), next: [{ label: t('studio.see_smaller_versions'), action: 'choose-file' }] });
  const paint = () => {
  el().innerHTML = `
  ${legacyBanner()}
  <div class="page-head">
    <h1 class="t-display" id="h-workspace" tabindex="-1">${t('common.studio')}</h1>
    <button id="ws-manage" class="btn btn-ghost sm" data-action="goto" data-to="instances">${ico('tuning', true)}${t('common.instances')}</button>
  </div>
  <div class="studio-grid">
    <section class="slab" id="slab" data-state="${h.state}" aria-label="${ta('studio.current_model_and_engine')}">
      <svg class="emblem" viewBox="88 88 336 336" aria-hidden="true"><path class="e1" fill-rule="evenodd" d="M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z"/><rect class="e2" x="112" y="360" width="288" height="56" rx="16"/></svg>
      <p class="slab-model" role="status">${esc(h.eyebrow)}</p>
      <h2 id="slab-title">${esc(h.title)}</h2>
      ${file ? `<p class="t-meta slab-model">${esc(file)}</p>` : ''}
      ${transfer || !cur && !on ? '' : `<div class="meta">${meta(h)}</div>${slabTags()}`}
      ${on ? stripHtml() : ''}
      ${slabLoad()}
      <div class="acts">
        <button class="btn btn-slab" id="slab-main" data-action="ws-main" ${h.busy && !h.to ? 'aria-disabled="true"' : ''}>${ico(h.main[0], true)}<span>${esc(h.main[1])}</span></button>
        ${h.state === 'empty' ? `<button id="ws-import" class="btn btn-slab-ghost" data-action="import-open">${ico('folder', true)}${t('studio.import_local')}</button>` : ''}
        ${!transfer && !h.busy && cur && (!on || (cur.repo === i.repo && cur.file === i.file)) ? `<button id="ws-params" class="btn btn-slab-ghost" data-action="goto" data-to="prepare/config">${ico('tuning', true)}${t('assets.launch_params')}</button>` : ''}
        ${on ? `<button id="ws-stop" class="btn btn-slab-ghost" data-action="asset-stop">${ico('stop', true)}${t('common.stop')}</button>` : ''}
        ${transfer && h.to === 'prepare' ? `<button id="ws-downloads" class="btn btn-slab-ghost" data-action="goto" data-to="downloads">${t('studio.view_downloads')}</button>` : ''}
      </div>
    </section>
    <section class="card studio-side">
      <h2 class="t-card">${t('studio.this_pcs_hardware')}</h2>
      <div class="studio-fact">${ico('gpu')}<div>${esc(gpu?.name || '—')}<p class="t-meta">${t('studio.vram')} · ${gpu?.vram_gb != null ? fmtGb(gpu.vram_gb) : '—'}</p></div></div>
      <div class="studio-fact">${ico('ram')}<div>${t('common.memory')}<p class="t-meta">${ram != null ? fmtGb(ram) : '—'}</p></div></div>
      <div class="studio-fact">${ico('disk')}<div>${t('assets.model_library')}<p class="t-meta">${S.libraryIndexing ? t('assets.indexing_the_library') : th('assets.library_count', { n: raw(S.library.length) })}</p></div></div>
      ${saved > 0 ? `<p class="t-meta">${t('studio.reusing_existing_files_saves', { saved: fmtGb(saved) })}</p>` : ''}
      <button class="btn btn-pebble pin-end" id="ws-library" data-action="choose-file">${ico('assets', true)}${t('common.models')}</button>
    </section>
  </div>
  <div id="alerts">${attention.map((a) => `<div class="alert-row">${errorBlock(a)}</div>`).join('')}</div>
  ${url ? `<div class="api-pill">
    ${ico('api')}
    <div class="grow"><span class="t-meta">${t('studio.unified_api_this_pc_only')} ${hint('api')}</span><code id="api-url">${esc(url)}</code></div>
    <button id="ws-copy" class="btn btn-pebble sm" data-action="copy" data-copy="${esc(url)}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button>
  </div>` : ''}
  ${hfNotices()}
  ${benchRow()}`;
  };
  redrawKeepFocus(el(), paint);
  applyVars(el());
  if (lastHead !== h.title) { const box = $('#slab-title'); box.classList.add('swap'); lastHead = h.title; }
  if (lastState && lastState !== h.state) { const em = $('#slab .emblem'); em.classList.add('bump'); }
  lastState = h.state;
}

export const actions = {
  async 'hf-dismiss'(b) { try { await api.hfDismiss(b.dataset.repo); S.settings = await api.settings(); notify('refresh'); } catch (e) { toast(e.message, 'error'); } },
  async 'ws-main'(btn) {
    const i = S.instance, cur = S.current;
    const h = head();
    if (h.to) return go(h.to);
    if (i.state === 'starting' || i.state === 'stopping') return;
    if (!cur) return go('models/find');
    if (!haveFiles(cur)) return go('prepare');
    try { await api.start(cur.repo, cur.file, cur.engine, S.settings?.presets?.[cur.repo]?.[cur.file] ?? null, await defaultProfileFor(cur.repo, cur.file, cur.engine, cur.revision), cur.revision); } catch (e) { bad(btn, e.message); }
  },
  async 'start-fallback'(btn) {
    const i = S.instance, cur = S.current, next = i.fallback?.engine;
    if (!cur || !next) return;
    // The person picked the offer, so it becomes their choice for this model (remembered like any other engine pick).
    await setCurrent({ ...cur, engine: next });
    try { await api.start(cur.repo, cur.file, next, S.settings?.presets?.[cur.repo]?.[cur.file] ?? null, await defaultProfileFor(cur.repo, cur.file, next, cur.revision), cur.revision); } catch (e) { bad(btn, e.message); }
  },
};

