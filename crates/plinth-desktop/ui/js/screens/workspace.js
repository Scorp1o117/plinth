// Studio: the current model and engine, start/stop, API address, memory, savings, things that need attention.
import { $, esc, ico, toast, bad, go, fmtGb, gb, ringHtml, legendHtml, verdictBadge, hint, ENGINE_NAME, errorBlock, applyVars, fmtTps, setVar } from '../util.js';
import { S, selectedCard, librarySelection, fileOf, setCurrent, notify } from '../store.js';
import { legacyBanner } from './settings.js';
import { api } from '../api.js';
import { H, ensureModels, ensureRunning, ensureBench, rowOf, idOf, visionBadge, autoBadge, benchPanel, patchBench, loadInfo, liveTps, isLiveTps, fitNow, defaultProfileFor, extraRows, optionsText, engineName, buildText } from '../hub.js';
import { tweenText } from '../motion.js';
import { beforeLaunch, launchIssue, launchNotice } from '../launchcheck.js';
import { t, th, ta, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=workspace]');
let lastHead = '', lastState = '';

const haveFiles = (cur) => !!librarySelection(cur);

function head() {
  const i = S.instance, cur = S.current, c = selectedCard(cur);
  const eng = ENGINE_NAME[i.state !== 'stopped' ? i.engine : cur?.engine] || '';
  if (i.state === 'running') return { state: 'running', eyebrow: t('studio.running', { eng }), title: t('studio.running_api_ready'), main: ['stop', t('common.stop')], second: true };
  if (i.state === 'starting') return { state: 'starting', eyebrow: t('studio.starting', { eng }), title: t('studio.starting_2'), main: ['loader', t('studio.starting_3')], busy: true };
  if (i.state === 'stopping') return { state: 'stopping', eyebrow: t('studio.stopping', { eng }), title: t('common.stopping'), main: ['loader', t('studio.stopping_2')], busy: true };
  if (i.state === 'error') return { state: 'error', eyebrow: t('studio.error', { eng }), title: t('studio.didnt_start'), main: ['restart', t('studio.try_again')], err: true };
  if (!cur || !c) return { state: 'stopped', eyebrow: t('studio.no_model_yet'), title: t('common.pick_a_model_first'), main: ['discover', t('common.choose_a_model')] };
  if (!haveFiles(cur)) return { state: 'stopped', eyebrow: t('studio.not_downloaded', { eng }), title: t('studio.not_downloaded_yet'), main: ['prepare', t('common.prepare_and_start')] };
  return { state: 'stopped', eyebrow: t('studio.ready', { eng }), title: t('studio.ready_2'), main: ['start', t('common.start')] };
}

function meta(h) {
  const i = S.instance, cur = S.current, c = selectedCard(cur), f = c && fileOf(c, cur.file);
  const vram = S.hw?.gpus?.[0]?.vram_gb ?? 16;
  if (i.state === 'running') return `<span>${ico('gpu', true)}${th('studio.vram_gb', { vram_mb: raw(gb(i.vram_mb / 1024, 2)), vram: raw(vram) })}</span><span>${ico('link', true)}${th('studio.port', { port: raw(i.port) })}</span><span>${ico('terminal', true)}PID <b>${i.pid}</b></span>`;
  if (f && h.state === 'stopped' && cur) return `${f.verdict.vram_gb == null ? '' : `<span>${ico('gpu', true)}${th('studio.estimated_vram_gb', { vram_gb: raw(gb(f.verdict.vram_gb)), estimate: raw(f.verdict.estimate ? t('studio.estimate') : t('studio.measured')) })}</span>`}${f.size_gb == null ? '' : `<span>${ico('disk', true)}${th('studio.file', { size_gb: raw(fmtGb(f.size_gb)) })}</span>`}<span>${esc(ENGINE_NAME[f.native_engine] || f.quant)}</span>`;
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
  const name = i.state !== 'stopped' ? i.name : c?.name;
  const vram = S.hw?.gpus?.[0]?.vram_gb ?? 16, ram = S.hw?.ram?.total_gb ?? 32;
  const on = i.state === 'running';
  const url = S.gateway?.base_url || 'http://127.0.0.1:17870/v1';
  const verdict = f?.verdict;
  const saved = S.savedGb || 0;
  // Video memory split: weights and chat cache as before, plus what the projector, draft model and MTP blocks add (from the engine's own resource check).
  ensureModels(); ensureRunning(); ensureBench();
  // A running model's card asks with the tuning it was started with, so the estimate is of that launch. The engine options are
  // flat on the running options (LaunchOptions flattens Tuning): only the ones it was started with are there, and an absent one
  // stays out of the request so the profile's value is used.
  const ro = H.running?.options || {};
  const tuned = { cache_type: ro.cache_type, flash_attn: ro.flash_attn, batch: ro.batch, threads: ro.threads, parallel: ro.parallel, ram_keep_gib: ro.ram_keep_gib, vram_reserve_mib: ro.vram_reserve_mib, pool_workers: ro.pool_workers, prefill: ro.prefill, conversation_cache_mib: ro.conversation_cache_mib, projector_on_cpu: ro.projector_on_cpu };
  const rep = on ? fitNow(idOf(i.repo, i.file), { engine: i.engine, preset: H.running?.preset || undefined, context: ro.context || undefined, tuning: tuned }) : null;
  const exRows = on ? extraRows(rep) : [];
  const exGb = exRows.reduce((a, r) => a + Number(r[2]), 0);
  const usedGb = i.vram_mb / 1024, wGb = Math.max(0, usedGb * 0.85 - exGb);
  const vramSegs = on ? [['r1', wGb], ['r2', usedGb * 0.15], ...(exGb ? [['r4', exGb]] : [])] : [['r3', 0.9]];
  const vramRows = on ? [['c1', t('common.model_weights'), gb(wGb, 2)], ['c2', t('common.chat_cache'), gb(usedGb * 0.15, 2)], ...exRows, ['c3', t('studio.reserved_by_the_system'), '0.90']] : [['c1', t('common.model_weights'), '0.00'], ['c2', t('common.chat_cache'), '0.00'], ['c3', t('studio.reserved_by_the_system'), '0.90']];
  const attention = [];
  const local = haveFiles(cur);
  const check = h.err ? i.message || { code: 'start_failed' } : h.state === 'stopped' && local
    ? beforeLaunch(S.gateway, S.engines.find((e) => e.id === cur.engine), verdict) : null;
  if (check) {
    if (!h.err) {
      h.eyebrow = ENGINE_NAME[cur.engine] || cur.engine;
      h.title = t('launchCheck.before');
    }
    const { reason, label, action } = launchIssue(check);
    attention.push({ what: t(h.err ? 'studio.the_engine_didnt_start' : 'launchCheck.before'), why: reason, next: [{ label, action }] });
  }
  // A failed start offers the next engine of the order ([`plinth_engines::recommend`], one button, never automatic): the Studio shows
  // it before the logs line, so the way forward is the first thing seen.
  if (i.state === 'error' && i.fallback) attention.push({ what: th('studio.try_engine_offer', { engine: i.fallback.name }), why: msgText(i.fallback.reason), next: [{ label: t('studio.try_engine', { engine: i.fallback.name }), action: 'start-fallback' }] });
  if (S.gateway && !S.gateway.listening && (!check || check.code !== S.gateway.error?.code)) attention.push({ what: t('studio.the_unified_api_isnt_open'), why: msgText(S.gateway.error) || t('studio.the_port_may_be_in'), next: [{ label: t('studio.open_settings'), action: 'open-settings' }] });
  if (verdict?.level === 'slow' && cur && !on) attention.push({ what: t('studio.this_combination_will_be_slower'), why: msgText(verdict.reason), next: [{ label: t('studio.see_smaller_versions'), action: 'choose-file' }] });
  if (cur && !local && !on && !h.err) attention.push({ what: t('studio.the_model_file_isnt_downloaded'), why: t('studio.click_prepare_and_start_and'), next: [{ label: t('common.go_to_prepare'), action: 'choose-location' }] });
  const paint = () => {
  el().innerHTML = `
  ${legacyBanner()}${hfNotices()}
  <div class="page-head">
    <div><p class="t-eyebrow">${esc(cur?.repo || t('studio.no_model_chosen'))}</p><h1 class="t-display" id="h-workspace" tabindex="-1">${t('common.studio')}</h1></div>
    <div class="chips"><span class="chip">${ico('lock', true)}${t('common.this_pc')}</span><span class="chip">${ico('cache', true)}${t('studio.one_instance_at_a_time')}</span>${c ? `<span class="chip">${esc(t(`task.${c.task}`))}</span>` : ''}${c?.verified ? `<span class="chip line">${ico('verify', true)}${t('common.verified')}</span>` : c ? `<span class="chip line">${ico('flask', true)}${t('common.not_verified')}</span>` : ''}</div>
  </div>
  <div class="stack">
    <section class="slab" id="slab" data-state="${h.state}" aria-label="${ta('studio.current_model_and_engine')}">
      <svg class="emblem" viewBox="88 88 336 336" aria-hidden="true"><path class="e1" fill-rule="evenodd" d="M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z"/><rect class="e2" x="112" y="360" width="288" height="56" rx="16"/></svg>
      <p class="t-eyebrow">${esc(h.eyebrow)}</p>
      <h2 id="slab-title">${esc(h.title)}</h2>
      ${name ? `<p class="t-meta slab-model">${esc(name)}${cur && !on && f ? ` · ${esc(f.quant)}` : ''}</p>` : ''}
      <div class="meta">${meta(h)}</div>
      ${slabTags()}
      ${on ? stripHtml() : ''}
      ${slabLoad()}
      ${check ? launchNotice(check, { preview: !h.err }) : ''}
      <div class="acts">
        <button class="btn btn-slab" id="slab-main" data-action="ws-main" ${h.busy ? 'aria-disabled="true"' : ''}>${ico(h.main[0], true).replace('class="icon', h.busy ? 'class="icon spin' : 'class="icon')}<span>${esc(h.main[1])}</span></button>
        ${on ? `<button class="btn btn-slab-ghost btn" data-action="goto" data-to="chat">${ico('chat', true)}${t('common.go_to_chat')}</button>` : cur ? `<button class="btn btn-slab-ghost btn" data-action="choose-file">${ico('discover', true)}${t('studio.choose_another_model')}</button>` : ''}
      </div>
      ${saved > 0 ? `<p class="proof">${ico('dedup', true)}${t('studio.reusing_existing_files_saves', { saved: fmtGb(saved) })}</p>` : ''}
    </section>
  </div>
  <div class="api-pill">
    ${ico('api')}
    <div class="grow"><span class="t-meta">${t('studio.unified_api_this_pc_only')} ${hint('api')}</span><code id="api-url">${esc(url)}</code></div>
    <button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(url)}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button>
  </div>
  <div class="grid g-3">
    <section class="card" aria-labelledby="h-vram">
      <header><h2 class="t-card" id="h-vram">${t('studio.vram')}</h2><span class="chip">${ico('gpu', true)}${esc((S.hw?.gpus?.[0]?.name || 'GPU').replace('NVIDIA GeForce ', ''))}</span></header>
      <div class="ring-wrap"><div class="ring">${ringHtml(vramSegs, vram, 'GB')}</div><ul class="legend">${legendHtml(vramRows)}</ul></div>
      <p class="t-meta pin-end">${hint('vram')}</p>
    </section>
    <section class="card" aria-labelledby="h-ram">
      <header><h2 class="t-card" id="h-ram">${t('common.memory')}</h2><span class="chip">${ico('ram', true)}${ram} GB</span></header>
      <div class="ring-wrap"><div class="ring">${ringHtml(on ? [['r1', i.ram_mb / 1024], ['r3', 5]] : [['r3', 5]], ram, 'GB')}</div><ul class="legend">${legendHtml(on ? [['c1', t('studio.part_kept_in_memory'), gb(i.ram_mb / 1024, 2)], ['c3', t('studio.system_and_other_programs'), '5.00']] : [['c1', t('studio.part_kept_in_memory'), '0.00'], ['c3', t('studio.system_and_other_programs'), '5.00']])}</ul></div>
      <p class="t-meta pin-end">${hint('ram')}</p>
    </section>
    <section class="card" aria-labelledby="h-dedup">
      <header><h2 class="t-card" id="h-dedup">${t('studio.saved_by_deduplication')}</h2><span class="badge sage">${t('common.reuse')}</span></header>
      <div class="stack-sm"><p class="t-num">${fmtGb(saved)}</p><p class="t-meta">${t('studio.identical_files_are_stored_once')}${hint('hash', t('common.what_is_a_fingerprint'))}</p></div>
      <div class="stack-sm pin-end"><div class="bar" data-p="${S.library.length ? 1 : 0}"><i></i></div><div class="split t-meta">${S.libraryIndexing
        ? `<span>${t('assets.indexing_the_library')}</span>`
        : `<span>${t('studio.other_in_the_library', { library: S.library.length })}</span><span>${t('studio.total')} ${fmtGb(S.library.reduce((a, l) => a + l.size_gb, 0))}</span>`}</div></div>
    </section>
  </div>
  ${benchRow()}
  <div class="grid g-8-4">
    <section class="card" aria-labelledby="h-model">
      <header><h2 class="t-card" id="h-model">${t('common.models')}</h2><span class="chips">${c ? `<button class="btn btn-ghost sm" data-action="goto" data-to="prepare/config">${ico('tuning', true)}${t('assets.launch_params')}</button>` : ''}${on ? `<button class="btn btn-outline sm" data-action="goto" data-to="models/downloaded">${ico('refresh', true)}${t('studio.switch_model')}</button>` : ''}<button class="btn btn-ghost sm" data-action="goto" data-to="models/downloaded">${ico('folder', true)}${t('studio.see_downloaded')}</button></span></header>
      ${c ? `<dl class="stat-grid">
        <div class="stat"><span class="t-meta">${t('common.models')}</span><b>${esc(c.name)}</b></div>
        <div class="stat"><span class="t-meta">${th('studio.file_quantization', { quant: raw(hint('quant', '?')) })}</span><b>${esc(f?.quant || '')} · ${fmtGb(f?.size_gb || 0)}</b></div>
        <div class="stat"><span class="t-meta">${t('studio.verdict')}</span><b>${verdict ? verdictBadge(verdict) : ''}</b></div>
        <div class="stat"><span class="t-meta">${t('studio.this_pcs_hardware')}</span><b>${esc((S.hw?.gpus?.[0]?.name || '').replace('NVIDIA GeForce ', ''))} ${th('studio.gb_vram_gb_memory', { vram: raw(vram), ram: raw(ram) })}</div>
      </dl>` : `<p class="t-meta">${t('studio.no_model_chosen_yet_search')}</p><div><button class="btn btn-primary sm" data-action="goto" data-to="models/find">${ico('discover', true)}${t('common.choose_a_model')}</button></div>`}
    </section>
    <section class="card" aria-labelledby="h-attn">
      <header><h2 class="t-card" id="h-attn">${t('studio.needs_attention')}</h2><span class="badge mist">${attention.length}</span></header>
      <div id="alerts">${attention.length ? attention.map((a) => `<div class="alert-row">${errorBlock(a)}</div>`).join('') : `<p class="t-meta">${ico('success', true)} ${t('studio.all_good')}</p>`}</div>
    </section>
  </div>`;
  };
  paint();
  applyVars(el());
  if (lastHead !== h.title) { const box = $('#slab-title'); box.classList.add('swap'); lastHead = h.title; }
  if (lastState && lastState !== h.state) { const em = $('#slab .emblem'); em.classList.add('bump'); }
  lastState = h.state;
}

export const actions = {
  async 'hf-dismiss'(b) { try { await api.hfDismiss(b.dataset.repo); S.settings = await api.settings(); notify('refresh'); } catch (e) { toast(e.message, 'error'); } },
  async 'ws-main'(btn) {
    const i = S.instance, cur = S.current;
    if (i.state === 'running') { api.stop(); return; }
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

