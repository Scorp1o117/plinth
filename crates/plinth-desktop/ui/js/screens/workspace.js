// Studio: the current model and engine, start/stop, API address, memory, savings, things that need attention.
import { $, esc, ico, toast, bad, go, tabBar, fmtGb, gb, ringHtml, legendHtml, verdictBadge, hint, ENGINE_NAME, ENGINE_BADGE, ENGINE_ICON, errorBlock, applyVars, patchBar, patchText, confirmBig, fmtTps, setVar, appControlNotice } from '../util.js';
import { S, selectedCard, librarySelection, fileOf, setCurrent, running, instanceBusy, notify, refresh } from '../store.js';
import { legacyBanner } from './settings.js';
import { engUpdNote, smokeHtml } from '../engupd.js';
import { foundTestView } from '../foundtest.js';
import { api } from '../api.js';
import { H, ensureModels, ensureRunning, ensureBench, rowOf, idOf, visionBadge, autoBadge, benchPanel, patchBench, loadInfo, liveTps, isLiveTps, fitNow, defaultProfileFor, extraRows, optionsText, engineName, buildText } from '../hub.js';
import { flip, tweenText } from '../motion.js';
import { t, th, ta, raw, msgText, hasKey } from '../i18n.js';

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
  if (!cur || !c) return { state: 'stopped', eyebrow: t('studio.no_model_yet'), title: t('common.pick_a_model_first'), main: ['discover', t('common.choose_a_model')], goto: 'models' };
  if (!haveFiles(cur)) return { state: 'stopped', eyebrow: t('studio.not_downloaded', { eng }), title: t('studio.not_downloaded_yet'), main: ['prepare', t('common.prepare_and_start')], goto: 'prepare' };
  return { state: 'stopped', eyebrow: t('studio.ready', { eng }), title: t('studio.ready_2'), main: ['start', t('common.start')] };
}

function meta(h) {
  const i = S.instance, cur = S.current, c = selectedCard(cur), f = c && fileOf(c, cur.file);
  const vram = S.hw?.gpus?.[0]?.vram_gb ?? 16;
  if (i.state === 'running') return `<span>${ico('gpu', true)}${th('studio.vram_gb', { vram_mb: raw(gb(i.vram_mb / 1024, 2)), vram: raw(vram) })}</span><span>${ico('link', true)}${th('studio.port', { port: raw(i.port) })}</span><span>${ico('terminal', true)}PID <b>${i.pid}</b></span>`;
  if (f && h.state === 'stopped' && cur) return `${f.verdict.vram_gb == null ? '' : `<span>${ico('gpu', true)}${th('studio.estimated_vram_gb', { vram_gb: raw(gb(f.verdict.vram_gb)), estimate: raw(f.verdict.estimate ? t('studio.estimate') : t('studio.measured')) })}</span>`}${f.size_gb == null ? '' : `<span>${ico('disk', true)}${th('studio.file', { size_gb: raw(fmtGb(f.size_gb)) })}</span>`}<span>${esc(ENGINE_NAME[f.native_engine] || f.quant)}</span>`;
  return '';
}

/** The one-line summary under an engine's name; a note without one of these codes still reads, by its full note. */
const ENGINE_SUMMARY = {
  engine_note_llama: 'studio.engine_summary_llama',
  engine_note_strata: 'studio.engine_summary_strata',
  engine_note_polystrata: 'studio.engine_summary_polystrata',
  engine_note_basalt: 'studio.engine_summary_basalt',
};
function engineSummary(e) {
  const key = ENGINE_SUMMARY[e?.note?.code];
  return key && hasKey(key) ? t(key) : msgText(e?.note);
}

/** The packages an install still has to fetch: the card's one plan line names only those, never the whole list. */
const installPending = (e) => (e.install_parts || []).filter((p) => !p.present);
function installPlanLine(e) {
  const parts = installPending(e);
  if (!parts.length) return '';
  return th('studio.install_plan_line', { count: raw(parts.length), size: raw(fmtGb(parts.reduce((a, p) => a + (p.bytes || 0), 0) / 1e9)) });
}
/** Every package of the plan, which parts are here already and what the install note says: the disclosure shows this. */
function installPackages(e) {
  const parts = e.install_parts || [];
  if (!parts.length) return '';
  return `<p class="t-meta eng-plan-title">${t('studio.install_packages')}</p><ul class="items eng-plan">${parts.map((p) => `<li>${ico(p.present ? 'check' : 'download', true)}<span class="grow"><span class="t-item">${esc(p.label || p.name)}</span><span class="t-meta">${p.present ? t('studio.already_here') : fmtGb((p.bytes || 0) / 1e9)}</span></span></li>`).join('')}</ul>`;
}

/** A running install stays on the card (issue #70's in-place patch needs the bar and the message). */
function installProgress(e) {
  const et = S.engineTask, pct = et?.pct || 0;
  return `<div class="eng-progress" role="status" aria-live="polite">
    <div class="split t-meta"><span id="eng-msg-${e.id}">${esc(msgText(et.message) || t('studio.installing'))}</span><span class="tabular">${Math.round(pct * 100)}%</span></div>
    <div class="bar" id="eng-bar-${e.id}" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('studio.install_progress')}"><i></i></div>
    <div><button class="btn btn-ghost sm" type="button" data-action="eng-cancel">${t('studio.cancel')}</button></div>
  </div>`;
}
function engineInstallError() {
  const et = S.engineTask;
  if (!et?.error) return '';
  return `<div class="alert-row eng-install-error">${errorBlock({ ...et.error, step: 'engine-install' })}</div>`;
}

function engineRows() {
  const cur = S.current, c = selectedCard(cur);
  if (!c) return `<p class="t-meta">${t('studio.once_you_pick_a_model')}</p>`;
  const lock = instanceBusy();
  const installing = S.engineTask?.state === 'running';
  // The card the order put first is the one to try first; its summary is never folded away (it is every card's line).
  const recommended = c.engine_default || c.engines[0];
  return c.engines.map((id) => {
    const e = S.engines.find((x) => x.id === id);
    if (!e) return '';
    const sel = cur.engine === id;
    // Why this engine is here, and whether it is the last fallback (the shared order in plinth-engines: the card class and the model
    // family decide, e.g. PolyStrata for a plain GGUF on an RTX 50 and Basalt for its native pack; llama.cpp is last).
    const o = (c.engine_order || []).find((x) => x.engine === id);
    // The free-RAM figure is a label, never a refusal (audit row 22): the row stays usable and the engine decides.
    const unsup = e.support?.level === 'unsupported';
    const why = unsup ? (e.support.reasons?.[0] || t('studio.this_pc_cant_run_it')) : '';
    const ramNote = e.ram ? th('studio.needs_about_gb_of_free', { need_gb: raw(e.ram.need_gb.toFixed(0)), GB: raw(e.ram.free_gb == null ? t('common.unknown') : `${e.ram.free_gb.toFixed(1)} GB`) }) : '';
    // A GGUF on Basalt is converted first and runs slower than a native pack; a native .basalt pack is read as it is, no notice.
    const gguf = id === 'basalt' && /\.gguf$/i.test(cur.file || '');
    const compat = gguf ? msgText({ code: 'basalt_gguf_compat' }) : '';
    const native = gguf ? msgText(nativePackMessage(e.native_pack)) : '';
    const busy = S.engineTask?.engine === id && installing;
    const canInstall = !e.installed && id !== 'llama_cpp' && !unsup;
    const plan = installPlanLine(e);
    const detail = [
      e.note ? `<p class="t-meta">${esc(msgText(e.note))}</p>` : '',
      ramNote || e.ram_note ? `<p class="t-meta">${ramNote}${e.ram_note ? ` · ${esc(msgText(e.ram_note))}` : ''}</p>` : '',
      why ? `<p class="t-meta">${th('studio.cant_be_used_now', { why: esc(why) })}</p>` : '',
      o ? `<p class="t-meta"><b>${esc(t('studio.why_this_engine'))}</b> · ${esc(msgText(o.reason))}</p>` : '',
      compat ? `<p class="t-meta">${esc(compat)} ${esc(native)}</p>` : '',
      e.install_note ? `<p class="t-meta">${esc(e.install_note)}</p>` : '',
      installPackages(e),
    ].join('');
    return `<div class="row eng-card${sel ? ' sel' : ''}" data-eng="${id}">
      <button class="eng-pick" type="button" role="radio" aria-checked="${sel}" data-action="select-engine" data-eng="${id}" ${lock || unsup ? 'aria-disabled="true"' : ''}>
        <span class="thumb th-${ENGINE_BADGE[id]}">${ico(ENGINE_ICON[id])}</span>
        <span class="grow"><span class="t-item">${esc(e.name)}</span><span class="t-meta eng-sum">${esc(engineSummary(e))}</span></span>
      </button>
      <span class="eng-act">
        <span class="eng-badges">
          ${id === recommended && !unsup ? `<span class="badge sand">${t('studio.engine_recommended')}</span>` : ''}
          ${o?.fallback ? `<span class="badge mist">${t('studio.engine_fallback')}</span>` : ''}
          <span class="badge ${unsup ? 'rose' : e.installed ? 'sage' : 'mist'}">${ico(unsup ? 'warning' : e.installed ? 'check' : 'download', true)}${unsup ? t('studio.this_pc_cant_run_it') : e.installed ? t('studio.installed') : t('studio.not_installed')}</span>
        </span>
      </span>
      ${busy ? '' : canInstall ? `<span class="eng-install">${plan ? `<span class="eng-plan-line">${plan}</span>` : ''}<button class="btn btn-outline sm" type="button" data-action="eng-install" data-eng="${id}" ${installing ? 'aria-disabled="true"' : ''}>${ico('download', true)}${t('studio.install')}</button></span>` : ''}
      ${busy ? installProgress(e) : ''}
      ${detail ? `<details class="eng-more" data-keep="eng-${id}"${H.open.has(`keep:eng-${id}`) ? ' open' : ''}><summary class="t-meta">${t('hub.details')}</summary><div class="eng-detail">${detail}</div></details>` : ''}
    </div>`;
  }).join('') + engineInstallError();
}

/** The native-pack half of the Basalt notice: a link once the pack is published, "being prepared" before that. */
function nativePackMessage(np) {
  if (!np || !np.known) return { code: 'basalt_native_pack_soon' };
  return { code: 'basalt_native_pack_link', params: { repo: np.repo, file: np.file, size: np.size_bytes, sha256: np.sha256 } };
}

/** The found build's test, where its row is: the elapsed time and the steps while it runs, then the result. */
let foundClock = null;
function stopFoundClock() { if (foundClock) { clearInterval(foundClock); foundClock = null; } }
function startFoundClock() {
  stopFoundClock();
  foundClock = setInterval(() => {
    const f = S.foundUse;
    if (!f || f.state !== 'running') { stopFoundClock(); return; }
    patchText(document.getElementById('found-elapsed'), t('studio.found_elapsed', { s: raw(foundTestView(f).elapsed_s) }));
  }, 1000);
}
const foundStep = (x) => `<span class="badge ${x.ok ? 'sage' : 'rose'} plain" data-step="${esc(x.name)}" data-ok="${!!x.ok}">${ico(x.ok ? 'check' : 'close', true)}${esc(t(`engupd.smoke.step.${x.name}`))}</span>`;
function foundTestPanel(root) {
  const f = S.foundUse;
  if (!f || f.root !== root) return '';
  const v = foundTestView(f);
  if (v.state === 'running') {
    const stage = v.stage === 'import' ? t('studio.found_stage_import') : t('studio.found_stage_test');
    const steps = v.determinate ? `<div class="chips" id="found-steps">${v.steps.map(foundStep).join('')}</div>` : '';
    const bar = v.determinate ? '' : `<div class="bar indet" role="progressbar" aria-label="${ta('studio.found_test_progress')}"><i></i></div>`;
    return `<div class="notice" id="found-test" data-state="running" data-stage="${esc(v.stage)}" role="status" aria-live="polite">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(t('studio.found_test_running'))} · <span id="found-elapsed">${esc(t('studio.found_elapsed', { s: raw(v.elapsed_s) }))}</span></p><p class="t-meta">${esc(stage)}</p>${steps}${bar}<p class="t-meta">${esc(t('studio.found_test_note'))}</p></div></div>`;
  }
  if (v.state === 'passed') {
    return `<div class="notice ok-note" id="found-test" data-state="passed" role="status">${ico('success')}<div class="grow"><p class="t-item">${esc(t('studio.found_passed'))}</p><p class="t-meta">${esc(t('studio.found_passed_note'))}</p>${smokeHtml(v.smoke)}</div></div>`;
  }
  const title = v.smoke?.passed ? t('studio.found_activate_failed') : t('studio.found_failed');
  const why = v.error ? `<p class="t-meta">${esc(msgText(v.error))}</p>` : '';
  return `<div class="notice caution" id="found-test" data-state="failed" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${esc(title)}</p>${why}${smokeHtml(v.smoke)}</div></div>`;
}

/** The engine folders: where Plinth looks for engines that are already on this PC, read-only, and the builds it found. */
function engineFolders() {
  const sc = S.engineScan || { folders: [], env: [] };
  const seen = new Set(), found = [];
  for (const e of S.engines || []) {
    for (const f of e.found || []) {
      const k = f.engine + '|' + f.root.toLowerCase();
      if (!seen.has(k)) { seen.add(k); found.push(f); }
    }
  }
  const busy = S.foundUse?.state === 'running';
  // A folder with an engine-shaped executable that Plinth does not accept as a build is listed with the reason instead of being
  // hidden (issue #124): there is nothing to use, and the sentence says what to fix.
  const row = (f) => {
    if (f.usable === false) {
      const exe = f.exe ? `<span class="t-meta mono">${esc(f.exe)}</span>` : '';
      return `<li>${ico(ENGINE_ICON[f.engine] || 'engine-llama', true)}<span class="grow"><span class="t-item">${esc(f.name)} <span class="badge mist">${t('studio.found_not_usable')}</span></span><span class="t-meta mono">${esc(f.root)}</span>${exe}<span class="t-meta">${esc(f.reason || '')}</span></span></li>`;
    }
    return `<li>${ico(ENGINE_ICON[f.engine] || 'engine-llama', true)}<span class="grow"><span class="t-item">${esc(f.name)} ${esc(f.version)} <span class="badge mist">${esc(f.backend)}</span>${f.linked ? `<span class="badge sage">${t('studio.in_your_library')}</span>` : ''}</span><span class="t-meta mono">${esc(f.root)} · ${fmtGb(f.size_bytes / 1e9)}</span>${foundTestPanel(f.root)}</span>${f.linked ? '' : `<button class="btn btn-outline sm" data-action="found-use" data-eng="${f.engine}" data-root="${esc(f.root)}" ${busy ? 'aria-disabled="true"' : ''}>${busy && S.foundUse.root === f.root ? t('studio.found_testing') : t('studio.use_this_build')}</button>`}</li>`;
  };
  const rows = found.map(row).join('');
  return `<div class="eng-folders">
    ${sc.folders?.length ? `<ul class="items">${sc.folders.map((p) => `<li>${ico('folder', true)}<span class="grow"><span class="t-item mono">${esc(p)}</span></span><button class="btn btn-ghost sm" data-action="scan-remove" data-path="${esc(p)}">${ico('close', true)}${t('studio.remove_engine_folder')}</button></li>`).join('')}</ul>` : `<p class="t-meta">${t('studio.no_engine_folders')}</p>`}
    ${sc.env?.length ? `<p class="t-meta">${t('studio.engine_folders_env')} ${sc.env.map(esc).join(' · ')}</p>` : ''}
    <div><button class="btn btn-outline sm" data-action="scan-add" ${instanceBusy() ? 'aria-disabled="true"' : ''}>${ico('plus', true)}${t('studio.add_engine_folder')}</button></div>
    <h3 class="t-item">${t('studio.found_on_this_pc')}</h3>
    ${rows ? `<ul class="items eng-found">${rows}</ul>` : `<p class="t-meta">${t('studio.no_found_builds')}</p>`}
  </div>`;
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
  if (what === 'found') { render(); return; }
  if (what === 'engine') {
    // An install tick only moves its bar and message (issue #70); a start/finish changes the panel's shape and redraws.
    const et = S.engineTask;
    if (et?.state === 'running') {
      const bar = document.getElementById(`eng-bar-${et.engine}`);
      if (bar && patchBar(bar, et.pct)) {
        patchText(document.getElementById(`eng-msg-${et.engine}`), msgText(et.message) || t('studio.installing'));
        return;
      }
    }
    render();
    return;
  }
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
  if (i.state === 'error') attention.push({ what: t('studio.the_engine_didnt_start'), why: msgText(i.message), next: [{ label: t('studio.try_again'), action: 'ws-main' }, { label: t('studio.view_logs'), action: 'open-logs' }] });
  // A failed start offers the next engine of the order ([`plinth_engines::recommend`], one button, never automatic): the Studio shows
  // it before the logs line, so the way forward is the first thing seen.
  if (i.state === 'error' && i.fallback) attention.push({ what: th('studio.try_engine_offer', { engine: i.fallback.name }), why: msgText(i.fallback.reason), next: [{ label: t('studio.try_engine', { engine: i.fallback.name }), action: 'start-fallback' }] });
  if (S.gateway && !S.gateway.listening) attention.push({ what: t('studio.the_unified_api_isnt_open'), why: msgText(S.gateway.error) || t('studio.the_port_may_be_in'), next: [{ label: t('studio.open_settings'), action: 'open-settings' }] });
  if (verdict?.level === 'slow' && cur && !on) attention.push({ what: t('studio.this_combination_will_be_slower'), why: msgText(verdict.reason), next: [{ label: t('studio.see_smaller_versions'), action: 'choose-file' }] });
  if (cur && !haveFiles(cur) && !on) attention.push({ what: t('studio.the_model_file_isnt_downloaded'), why: t('studio.click_prepare_and_start_and'), next: [{ label: t('common.go_to_prepare'), action: 'choose-location' }] });
  // While an engine installs, a re-render (the finish, a refresh, an instance change) must not FLIP the engine
  // rows (issue #88): the install line above them changes height as the backend names each file, and FLIP would
  // animate every row below it from its old place on every such redraw — the overlap in the report. The rows
  // simply appear where they belong; the reorder swoop is for when nothing is installing.
  const paint = () => {
  el().innerHTML = `
  ${legacyBanner()}${hfNotices()}
  <div class="page-head">
    <div><p class="t-eyebrow">${esc(cur?.repo || t('studio.no_model_chosen'))}</p><h1 class="t-display" id="h-workspace" tabindex="-1">${t('common.studio')}</h1></div>
    <div class="chips"><span class="chip">${ico('lock', true)}${t('common.this_pc')}</span><span class="chip">${ico('cache', true)}${t('studio.one_instance_at_a_time')}</span>${c ? `<span class="chip">${esc(t(`task.${c.task}`))}</span>` : ''}${c?.verified ? `<span class="chip line">${ico('verify', true)}${t('common.verified')}</span>` : c ? `<span class="chip line">${ico('flask', true)}${t('common.not_verified')}</span>` : ''}</div>
  </div>
  ${tabBar('workspace')}
  <div class="grid g-7-5 studio-top">
    <section class="slab" id="slab" data-state="${h.state}" aria-label="${ta('studio.current_model_and_engine')}">
      <svg class="emblem" viewBox="88 88 336 336" aria-hidden="true"><path class="e1" fill-rule="evenodd" d="M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z"/><rect class="e2" x="112" y="360" width="288" height="56" rx="16"/></svg>
      <p class="t-eyebrow">${esc(h.eyebrow)}</p>
      <h2 id="slab-title">${esc(h.title)}</h2>
      ${name ? `<p class="t-meta slab-model">${esc(name)}${cur && !on && f ? ` · ${esc(f.quant)}` : ''}</p>` : ''}
      <div class="meta">${meta(h)}</div>
      ${slabTags()}
      ${on ? stripHtml() : ''}
      ${slabLoad()}
      ${h.err ? `<p class="slab-err">${esc(msgText(i.message))}</p>` : ''}
      <div class="acts">
        <button class="btn btn-slab" id="slab-main" data-action="ws-main" ${h.busy ? 'aria-disabled="true"' : ''}>${ico(h.main[0], true).replace('class="icon', h.busy ? 'class="icon spin' : 'class="icon')}<span>${esc(h.main[1])}</span></button>
        ${on ? `<button class="btn btn-slab-ghost btn" data-action="goto" data-to="chat">${ico('chat', true)}${t('common.go_to_chat')}</button>` : `<button class="btn btn-slab-ghost btn" data-action="goto" data-to="models">${ico('discover', true)}${t('studio.choose_another_model')}</button>`}
      </div>
      ${saved > 0 ? `<p class="proof">${ico('dedup', true)}${t('studio.reusing_existing_files_saves', { saved: fmtGb(saved) })}</p>` : ''}
    </section>
    <section class="card" aria-labelledby="h-eng">
      <header><h2 class="t-card" id="h-eng">${t('common.engine')}</h2><span class="t-meta">${t('studio.only_one_instance_stays_loaded')}</span></header>
      ${appControlNotice(S.settings)}
      <div class="engine-list" role="radiogroup" aria-label="${ta('common.engine')}">${engineRows()}</div>${engUpdNote()}
      <p class="t-meta pin-end">${hint('engine')}</p>
    </section>
    <section class="card" aria-labelledby="h-engfolders">
      <header><h2 class="t-card" id="h-engfolders">${t('studio.engine_folders')}</h2><span class="t-meta">${t('studio.engine_folders_note')}</span></header>
      ${engineFolders()}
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
      <header><h2 class="t-card" id="h-model">${t('common.models')}</h2><span class="chips">${on ? `<button class="btn btn-outline sm" data-action="goto" data-to="models/downloaded">${ico('refresh', true)}${t('studio.switch_model')}</button>` : ''}<button class="btn btn-ghost sm" data-action="goto" data-to="models/downloaded">${ico('folder', true)}${t('studio.see_downloaded')}</button></span></header>
      ${c ? `<dl class="stat-grid">
        <div class="stat"><span class="t-meta">${t('common.models')}</span><b>${esc(c.name)}</b></div>
        <div class="stat"><span class="t-meta">${th('studio.file_quantization', { quant: raw(hint('quant', '?')) })}</span><b>${esc(f?.quant || '')} · ${fmtGb(f?.size_gb || 0)}</b></div>
        <div class="stat"><span class="t-meta">${t('studio.verdict')}</span><b>${verdict ? verdictBadge(verdict) : ''}</b></div>
        <div class="stat"><span class="t-meta">${t('studio.this_pcs_hardware')}</span><b>${esc((S.hw?.gpus?.[0]?.name || '').replace('NVIDIA GeForce ', ''))} ${th('studio.gb_vram_gb_memory', { vram: raw(vram), ram: raw(ram) })}</div>
      </dl>` : `<p class="t-meta">${t('studio.no_model_chosen_yet_search')}</p><div><button class="btn btn-primary sm" data-action="goto" data-to="models">${ico('discover', true)}${t('common.choose_a_model')}</button></div>`}
    </section>
    <section class="card" aria-labelledby="h-attn">
      <header><h2 class="t-card" id="h-attn">${t('studio.needs_attention')}</h2><span class="badge mist">${attention.length}</span></header>
      <div id="alerts">${attention.length ? attention.map((a) => `<div class="alert-row">${errorBlock(a)}</div>`).join('') : `<p class="t-meta">${ico('success', true)} ${t('studio.all_good')}</p>`}</div>
    </section>
  </div>`;
  };
  if (S.engineTask?.state === 'running' || S.foundUse?.state === 'running') paint();
  else flip(el(), '.engine-list .row', 'data-eng', paint);
  applyVars(el());
  if (lastHead !== h.title) { const box = $('#slab-title'); box.classList.add('swap'); lastHead = h.title; }
  if (lastState && lastState !== h.state) { const em = $('#slab .emblem'); em.classList.add('bump'); }
  lastState = h.state;
}

export const actions = {
  'engupd-go-settings'() { go('settings'); },
  async 'hf-dismiss'(b) { try { await api.hfDismiss(b.dataset.repo); S.settings = await api.settings(); notify('refresh'); } catch (e) { toast(e.message, 'error'); } },
  async 'eng-install'(b) {
    const id = b.dataset.eng, e = S.engines.find((x) => x.id === id);
    try {
      const plan = await api.engineInstallPlan(id);
      let confirm = false;
      if (plan.confirm?.required) {
        if (!(await confirmBig(plan.confirm, { title: `${t('studio.install')} ${e?.name || id}`, intro: t('studio.this_step_has_a_lot') }))) return;
        confirm = true;
      }
      S.engineTask = { engine: id, state: 'running', pct: 0, message: t('studio.starting_the_install') };
      notify('engine');
      await api.engineInstall(id, confirm);
    } catch (err) { S.engineTask = null; notify('engine'); bad(b, err.message); }
  },
  async 'eng-cancel'() { if (S.engineTask?.task_id) await api.downloadCancel(S.engineTask.task_id).catch(() => {}); },
  async 'scan-add'(b) {
    try {
      const path = await api.pickFolder();
      if (!path) return;
      const r = await api.engineScanAdd(path);
      S.engineScan = { folders: r.folders || [], env: S.engineScan?.env || [] };
      toast(t('studio.engine_folder_added'), 'engine');
      render();
      await refresh(['engines']);
      render();
    } catch (e) { bad(b, e.message); }
  },
  async 'scan-remove'(b) {
    try {
      const r = await api.engineScanRemove(b.dataset.path);
      S.engineScan = { folders: r.folders || [], env: S.engineScan?.env || [] };
      toast(t('studio.engine_folder_removed'), 'engine');
      render();
      await refresh(['engines']);
      render();
    } catch (e) { bad(b, e.message); }
  },
  async 'found-use'(b) {
    if (S.foundUse?.state === 'running') return; // one test at a time; the buttons already say so
    const root = b.dataset.root, eng = b.dataset.eng;
    S.foundUse = { root, engine: eng, state: 'running', stage: 'import', started: Date.now(), steps: [] };
    render();
    startFoundClock();
    let r;
    try { r = await api.engineUseFound(eng, root); }
    catch (e) {
      stopFoundClock();
      S.foundUse = { ...S.foundUse, state: 'done', ended: Date.now(), error: e.coded || e.message };
      render();
      bad(b, e.message);
      return;
    }
    stopFoundClock();
    S.foundUse = { ...S.foundUse, state: 'done', ended: Date.now(), result: r };
    if (r.ok) toast(t('studio.found_added'), 'engine');
    else toast(t('studio.found_failed'), 'error');
    // The list has changed either way (linked on a pass, unchanged on a failure); a failed refresh must not lose the result.
    try { await refresh(['engines']); } catch { /* the result above stays on screen */ }
    render();
  },
  async 'ws-main'(btn) {
    const i = S.instance, cur = S.current;
    if (i.state === 'running') { api.stop(); return; }
    if (i.state === 'starting' || i.state === 'stopping') return;
    if (!cur) return go('models');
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
  async 'select-engine'(btn) {
    if (instanceBusy()) return bad(btn, t('studio.stop_the_current_instance_first'));
    const id = btn.dataset.eng, e = S.engines.find((x) => x.id === id);
    if (e?.support?.level === 'unsupported') return bad(btn, e.support.reasons?.[0] || t('studio.this_pc_cant_run_this'));
    await setCurrent({ ...S.current, engine: id });
    toast(t('studio.selected', { id: ENGINE_NAME[id] }), 'engine-llama');
    render();
  },
};

