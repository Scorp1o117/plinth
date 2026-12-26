// Engines: the programs that run model files — install state, the engine chosen for the current model,
// update notes, extra engine folders and found builds. Studio keeps only the running state; this page owns engine management.
import { $, esc, ico, toast, bad, fmtGb, hint, ENGINE_NAME, ENGINE_BADGE, ENGINE_ICON, errorBlock, applyVars, patchBar, patchText, confirmBig, appControlNotice } from '../util.js';
import { S, selectedCard, setCurrent, instanceBusy, notify, refresh, parseBuilds, buildRoles } from '../store.js';
import { engUpdActions, engUpdCard, paintEngUpd, smokeHtml } from '../engupd.js';
import { foundTestView } from '../foundtest.js';
import * as official from '../official.js';
import * as customPreview from '../custom-engine-preview.js';
import { api } from '../api.js';
import { H, buildText } from '../hub.js';
import { flip } from '../motion.js';
import { t, th, ta, raw, msgText, hasKey } from '../i18n.js';

const el = () => $('[data-view=engines]');

/** The one-line summary under an engine's name; a note without one of these codes still reads, by its full note. */
const ENGINE_SUMMARY = {
  engine_note_llama: 'studio.engine_summary_llama',
  engine_note_ninfer: 'studio.engine_summary_ninfer',
  engine_note_strata: 'studio.engine_summary_strata',
  engine_note_polystrata: 'studio.engine_summary_polystrata',
  engine_note_basalt: 'studio.engine_summary_basalt',
  engine_note_kvmem: 'studio.engine_summary_kvmem',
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

/** The native-pack half of the Basalt notice: a link once the pack is published, "being prepared" before that. */
function nativePackMessage(np) {
  if (!np || !np.known) return { code: 'basalt_native_pack_soon' };
  return { code: 'basalt_native_pack_link', params: { repo: np.repo, file: np.file, size: np.size_bytes, sha256: np.sha256 } };
}

function engineRows() {
  const cur = S.current, c = selectedCard(cur);
  if (!(S.engines || []).length) return `<p class="t-meta">${t('common.reading')}</p>`;
  const lock = instanceBusy();
  const installing = S.engineTask?.state === 'running';
  // The card the order put first is the one to try first; its summary is never folded away (it is every card's line).
  const recommended = c ? c.engine_default || c.engines[0] : null;
  return S.engines.map((e) => {
    const id = e.id;
    const sel = cur?.engine === id;
    // Why this engine is here, and whether it is the last fallback (the shared order in plinth-engines: the card class and the model
    // family decide, e.g. PolyStrata for a plain GGUF on an RTX 50 and Basalt for its native pack; llama.cpp is last).
    const o = (c?.engine_order || []).find((x) => x.engine === id);
    const compatible = !c || c.engines.includes(id) || (id === 'kvmem' && /\.gguf$/i.test(cur?.file || ''));
    // The free-RAM figure is a label, never a refusal (audit row 22): the row stays usable and the engine decides.
    const why = e.support?.level === 'unsupported' ? (e.support.reasons?.[0] || t('engines.unverified')) : !compatible ? t('engines.not_for_this_model') : '';
    const ramNote = e.ram ? th('studio.needs_about_gb_of_free', { need_gb: raw(e.ram.need_gb.toFixed(0)), GB: raw(e.ram.free_gb == null ? t('common.unknown') : `${e.ram.free_gb.toFixed(1)} GB`) }) : '';
    // A GGUF on Basalt is converted first and runs slower than a native pack; a native .basalt pack is read as it is, no notice.
    const gguf = id === 'basalt' && /\.gguf$/i.test(cur?.file || '');
    const compat = gguf ? msgText({ code: 'basalt_gguf_compat' }) : '';
    const native = gguf ? msgText(nativePackMessage(e.native_pack)) : '';
    const busy = S.engineTask?.engine === id && installing;
    const canInstall = !e.installed && id !== 'llama_cpp' && id !== 'ninfer' && id !== 'kvmem';
    const plan = installPlanLine(e);
    const detail = [
      e.note ? `<p class="t-meta">${esc(msgText(e.note))}</p>` : '',
      ramNote || e.ram_note ? `<p class="t-meta">${ramNote}${e.ram_note ? ` · ${esc(msgText(e.ram_note))}` : ''}</p>` : '',
      why ? `<p class="t-meta">${esc(why)}</p>` : '',
      o ? `<p class="t-meta"><b>${esc(t('studio.why_this_engine'))}</b> · ${esc(msgText(o.reason))}</p>` : '',
      compat ? `<p class="t-meta">${esc(compat)} ${esc(native)}</p>` : '',
      e.install_note ? `<p class="t-meta">${esc(e.install_note)}</p>` : '',
      installPackages(e),
    ].join('');
    const cannotPick = lock || !cur;
    const warning = e.warning
      ? `<div class="notice caution eng-warning" role="status">${ico('warning')}<div class="grow"><p class="t-item">${esc(t('studio.runtime_notice'))}</p><p class="t-meta">${esc(msgText(e.warning))}</p></div></div>`
      : '';
    return `<div class="row eng-card${sel ? ' sel' : ''}" data-eng="${id}">
      <button class="eng-pick" type="button" role="radio" aria-checked="${sel}" data-action="select-engine" data-eng="${id}" ${cannotPick ? 'aria-disabled="true"' : ''}>
        <span class="thumb th-${ENGINE_BADGE[id]}">${ico(ENGINE_ICON[id])}</span>
        <span class="grow"><span class="t-item">${esc(e.name)}</span><span class="t-meta eng-sum">${esc(engineSummary(e))}</span></span>
      </button>
      <span class="eng-act">
        <span class="eng-badges">
          ${id === recommended && compatible ? `<span class="badge sand">${t('studio.engine_recommended')}</span>` : ''}
          ${o?.fallback ? `<span class="badge mist">${t('studio.engine_fallback')}</span>` : ''}
          ${!compatible ? `<span class="badge mist">${t('engines.not_for_this_model_short')}</span>` : ''}
          <span class="badge ${e.support?.level === 'unsupported' ? 'rose' : e.installed ? 'sage' : 'mist'}">${ico(e.support?.level === 'unsupported' ? 'warning' : e.installed ? 'check' : 'download', true)}${e.support?.level === 'unsupported' ? t('engines.unverified') : e.installed ? t('studio.installed') : t('studio.not_installed')}</span>
        </span>
      </span>
      ${busy ? '' : canInstall ? `<span class="eng-install">${plan ? `<span class="eng-plan-line">${plan}</span><span class="t-meta eng-unpacked-note">${esc(t('prepare.engine_install_unpacked_note'))}</span>` : ''}<button class="btn btn-outline sm" type="button" data-action="eng-install" data-eng="${id}" ${installing ? 'aria-disabled="true"' : ''}>${ico('download', true)}${t('studio.install')}</button></span>` : ''}
      ${busy ? installProgress(e) : ''}
      ${warning}
      ${detail ? `<details class="eng-more" data-keep="eng-${id}"${H.open.has(`keep:eng-${id}`) ? ' open' : ''}><summary class="t-meta">${t('hub.details')}</summary><div class="eng-detail">${detail}</div></details>` : ''}
    </div>`;
  }).join('') + engineInstallError();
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
const sampleFailed = (s) => !s?.passed && s?.kind === 'model' && s.steps?.some((x) => !x.ok && ['ready', 'chat'].includes(x.name));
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
    const warning = v.result?.warning
      ? `<div class="notice caution" role="status">${ico('warning')}<div class="grow"><p class="t-item">${esc(t('studio.runtime_notice'))}</p><p class="t-meta">${esc(msgText(v.result.warning))}</p></div></div>`
      : '';
    return `<div class="notice ok-note" id="found-test" data-state="passed" role="status">${ico('success')}<div class="grow"><p class="t-item">${esc(t('studio.found_passed'))}</p><p class="t-meta">${esc(t('studio.found_passed_note'))}</p>${smokeHtml(v.smoke, 'found-')}</div></div>${warning}`;
  }
  const title = v.smoke?.passed ? t('studio.found_activate_failed') : sampleFailed(v.smoke) ? t('engupd.sample_failed_title') : t('studio.found_failed');
  const why = v.error ? `<p class="t-meta">${esc(msgText(v.error))}</p>` : '';
  return `<div class="notice caution" id="found-test" data-state="failed" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${esc(title)}</p>${why}${smokeHtml(v.smoke, 'found-')}</div></div>`;
}

/** The engine folders: where Plinth looks for engines that are already on this PC, read-only, and the builds it found. */
function engineFolders() {
  const sc = S.engineScan || { folders: [], env: [] };
  const seen = new Set(), found = [];
  for (const e of S.engines || []) {
    for (const f of e.found || []) {
      const k = f.engine + '|' + f.root.toLowerCase() + '|' + (f.exe || '').toLowerCase();
      if (!seen.has(k)) { seen.add(k); found.push(f); }
    }
  }
  const busy = S.foundUse?.state === 'running';
  // A folder with an engine-shaped executable that Plinth does not accept as a build is listed with the reason instead of being
  // hidden (issue #124): there is nothing to use, and the sentence says what to fix.
  const row = (f) => {
    if (f.usable === false) {
      const exe = f.exe ? `<span class="t-meta mono">${esc(f.exe)}</span>` : '';
      // Basalt only: the explicit check against the official package of a release the person names (issue #281). Nothing is
      // fetched and nothing is imported by opening it; the dialog shows what the check would do before anything is confirmed.
      const verify = f.engine === 'basalt' ? `<button class="btn btn-ghost sm" data-action="official-open" data-root="${esc(f.root)}" data-exe="${esc(f.exe || '')}" ${busy ? 'aria-disabled="true"' : ''}>${ico('verify', true)}${t('official.entry')}</button>` : '';
      return `<li>${ico(ENGINE_ICON[f.engine] || 'engine-llama', true)}<span class="grow"><span class="t-item">${esc(f.name)} <span class="badge mist">${t('studio.found_not_usable')}</span></span><span class="t-meta mono">${esc(f.root)}</span>${exe}<span class="t-meta">${esc(f.reason || '')}</span></span>${verify}</li>`;
    }
    const sampleButtons = f.engine === 'llama_cpp' ? `<span class="chips">
      <button class="btn btn-ghost sm" data-action="found-use" data-eng="llama_cpp" data-root="${esc(f.root)}" data-exe="${esc(f.exe || '')}" data-pick="true" ${busy ? 'aria-disabled="true"' : ''}>${t('engupd.pick_found')}</button>
      ${!f.linked && S.foundUse?.root === f.root && sampleFailed(S.foundUse.result?.smoke) ? `<button class="btn btn-ghost sm" data-action="found-use" data-eng="llama_cpp" data-root="${esc(f.root)}" data-exe="${esc(f.exe || '')}" data-health="true">${t('engupd.health_only')}</button>` : ''}
    </span>` : '';
    return `<li>${ico(ENGINE_ICON[f.engine] || 'engine-llama', true)}<span class="grow"><span class="t-item">${esc(f.name)} ${esc(f.version)} <span class="badge mist">${esc(f.backend)}</span>${f.linked ? `<span class="badge sage">${t('studio.in_your_library')}</span>` : ''}</span><span class="t-meta mono">${esc(f.root)} · ${fmtGb(f.size_bytes / 1e9)}</span>${foundTestPanel(f.root)}${sampleButtons}</span>${f.linked ? '' : `<button class="btn btn-outline sm" data-action="found-use" data-eng="${f.engine}" data-root="${esc(f.root)}" data-exe="${esc(f.exe || '')}" ${busy ? 'aria-disabled="true"' : ''}>${busy && S.foundUse.root === f.root ? t('studio.found_testing') : t('studio.use_this_build')}</button>`}</li>`;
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

const POINTER_NOTES = {
  active: {
    absent: 'engines.pointer.active_absent',
    broken: 'engines.pointer.active_broken',
    missing: 'engines.pointer.active_missing',
  },
  previous: {
    absent: 'engines.pointer.previous_absent',
    broken: 'engines.pointer.previous_broken',
    missing: 'engines.pointer.previous_missing',
    same_as_active: 'engines.pointer.previous_same_as_active',
  },
};
function pointerNotes(e) {
  const keys = [];
  const active = POINTER_NOTES.active[e?.active_state];
  if (active) keys.push(active);
  const previous = POINTER_NOTES.previous[e?.previous_state];
  if (previous) keys.push(previous);
  return keys;
}
function pointerAbnormal(e) {
  return ['missing', 'broken'].includes(e?.active_state)
    || ['missing', 'broken', 'same_as_active'].includes(e?.previous_state);
}
function prepareEntrySupported(e, builds) {
  // Prepare's build selector exists for specialist engines with at least one selectable installed build,
  // never for llama.cpp. The entry only navigates there; it does not choose or change anything.
  return e?.id !== 'llama_cpp' && builds.length > 0;
}

/** Read-only installed builds, grouped by engine, from the desktop's existing engine_list data. */
function installedBuildsCard() {
  if (!(S.engines || []).length) return '';
  const rows = S.engines.map((e) => {
    const { builds, isArray, incomplete } = parseBuilds(e?.builds);
    return { e, builds, unavailable: !isArray && !!e?.installed, incomplete };
  }).filter(({ e, builds }) => e?.installed || builds.length || pointerAbnormal(e));
  const body = rows.map(({ e, builds, unavailable, incomplete }) => {
    const roles = buildRoles(builds);
    const list = builds.map((b, i) => {
      const role = i === roles.active ? 'active' : i === roles.previous ? 'previous' : '';
      const badge = role ? `<span class="badge ${role === 'active' ? 'sage' : 'mist'} plain">${esc(t(role === 'active' ? 'engines.build_active' : 'engines.build_previous'))}</span>` : '';
      return `<li data-build="${esc(b.value || `${b.version}-${b.backend}`)}"${role ? ` data-build-role="${role}"` : ''}><span class="t-item mono">${esc(`${b.version} · ${b.backend}`)}</span>${badge}</li>`;
    }).join('');
    const notes = [];
    if (incomplete) notes.push(th('engines.installed_builds_incomplete'));
    if (!builds.length && !incomplete) notes.push(th(unavailable ? 'engines.installed_builds_unavailable' : 'engines.installed_builds_none'));
    for (const key of pointerNotes(e)) notes.push(th(key));
    const abnormal = pointerAbnormal(e);
    const pointerActions = abnormal ? `${prepareEntrySupported(e, builds) ? `<p class="chips eng-pointer-actions"><button class="btn btn-outline sm" type="button" data-action="goto" data-to="prepare">${ico('prepare', true)}${t('engines.pointer.open_prepare')}</button></p><p class="t-meta">${t('engines.pointer.open_prepare_hint')}</p>` : ''}<details class="eng-pointer-recovery"><summary class="t-meta">${t('engines.pointer.recovery_entry')}</summary><p class="t-meta">${th('engines.installed_builds_recover')}</p></details>` : '';
    return `<div class="eng-installed-row" data-engine="${esc(e.id || '')}">
      <p class="t-item">${esc(e.name || ENGINE_NAME[e.id] || e.id || t('common.unknown'))}</p>
      ${list ? `<ul class="eng-build-list">${list}</ul>` : ''}
      ${notes.map((note) => `<p class="t-meta">${note}</p>`).join('')}
      ${pointerActions}
    </div>`;
  }).join('');
  return `<section class="card span-all" id="sec-enginstalled" aria-labelledby="h-enginstalled">
    <header><h2 class="t-card" id="h-enginstalled">${t('engines.installed_builds_title')}</h2><span class="t-meta">${t('engines.installed_builds_readonly')}</span></header>
    <div class="eng-installed">${body || `<p class="t-meta">${t('engines.installed_builds_none')}</p>`}</div>
    <div class="eng-installed-guidance">
      <p class="t-meta">${th('engines.installed_builds_help')}</p>
      <p class="t-meta">${th('engines.installed_builds_manual')}</p>
      <p class="t-meta">${th('engines.installed_builds_recover')}</p>
    </div>
  </section>`;
}

function currentHero() {
  const i = S.instance, cur = S.current;
  const id = i.state !== 'stopped' ? i.engine : cur?.engine;
  const e = S.engines.find((x) => x.id === id);
  if (!(S.engines || []).length) {
    return `<section class="card" aria-labelledby="h-engcur"><header><h2 class="t-card" id="h-engcur">${t('engines.current_engine')}</h2></header><p class="t-meta">${t('common.reading')}</p></section>`;
  }
  if (!id || !e) {
    return `<section class="card" aria-labelledby="h-engcur"><header><h2 class="t-card" id="h-engcur">${t('engines.current_engine')}</h2></header>
      <div class="empty"><p class="t-item">${t('common.pick_a_model_first')}</p><p class="t-meta">${t('engines.no_model_note')}</p><div class="chips"><button class="btn btn-primary sm" data-action="choose-file">${ico('discover', true)}${t('common.choose_a_model')}</button></div></div>
    </section>`;
  }
  const active = ['starting', 'running', 'stopping'].includes(i.state) && i.engine === id;
  const failed = i.state === 'error' && i.engine === id;
  const build = typeof e.build === 'string' ? e.build : buildText(e.build);
  return `<section class="card" aria-labelledby="h-engcur"><header><h2 class="t-card" id="h-engcur">${t('engines.current_engine')}</h2><span class="badge ${active ? 'sage' : failed ? 'rose' : 'mist'}">${active ? t('engines.running_now') : failed ? t('engines.state_error') : t('engines.selected_for_model')}</span></header>
    <div class="hl-row"><span class="thumb th-${ENGINE_BADGE[id]}">${ico(ENGINE_ICON[id])}</span><div class="grow"><p class="t-item">${esc(e.name)}</p><p class="t-meta">${esc(build || engineSummary(e))}</p></div></div>
    <dl class="stat-grid">
      <div class="stat"><span class="t-meta">${t('common.engine')}</span><b>${esc(e.name)}</b></div>
      <div class="stat"><span class="t-meta">${t('common.build')}</span><b>${esc(build || t('common.unknown'))}</b></div>
      <div class="stat"><span class="t-meta">${t('engines.status')}</span><b>${active || failed ? esc(t(`engines.state_${i.state}`)) : esc(e.installed ? t('studio.installed') : t('studio.not_installed'))}</b></div>
    </dl>
    <p class="t-meta pin-end">${t('engines.no_version_lock_note')}</p>
  </section>`;
}

export function render() {
  const paint = () => {
    el().innerHTML = `
    <div class="page-head">
      <div class="page-title-row"><h1 class="t-display" id="h-engines" tabindex="-1">${t('common.engines')}</h1><button class="btn btn-outline sm" type="button" data-action="custom-engine-open">${ico('search', true)}${t('engines.custom_preview_entry')}</button></div>
      <p class="t-meta">${t('engines.intro')}</p>
    </div>
    <div class="engines-grid">
      ${currentHero()}
      <section class="card" aria-labelledby="h-englist">
        <header><h2 class="t-card" id="h-englist">${t('engines.engine_objects')}</h2></header>
        ${appControlNotice(S.settings)}
        <div class="engine-list" role="radiogroup" aria-label="${ta('common.engine')}">${engineRows()}</div>
        <p class="t-meta pin-end">${hint('engine')}</p>
      </section>
      <div class="card span-all" id="custom-engine-stage">${customPreview.stageContent()}</div>
      ${installedBuildsCard()}
      ${engUpdCard('engines')}
      <section class="card span-all" aria-labelledby="h-engfolders">
        <header><h2 class="t-card" id="h-engfolders">${t('studio.engine_folders')}</h2><span class="t-meta">${t('studio.engine_folders_note')}</span></header>
        ${engineFolders()}
      </section>
    </div>`;
  };
  // While an engine installs or a found build is tested, a re-render must not FLIP the rows: the progress line above
  // them changes height and FLIP would replay the overlap of issue #88. The reorder swoop is for quiet redraws.
  if (S.engineTask?.state === 'running' || S.foundUse?.state === 'running') paint();
  else flip(el(), '.engine-list .row', 'data-eng', paint);
  applyVars(el());
}

/** Anything else that changed: an install tick patches itself, other notices redraw the page. */
export function update(what) {
  if (what === 'official') { official.draw(); return; }
  if (what === 'found') { render(); return; }
  if (what === 'engine') {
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
  if (what === 'engupd') { paintEngUpd(); return; }
  if (what === 'refresh' || what === 'current' || what === 'instance') render();
}

/** What is typed into the official-folder or custom-preview dialog, and Enter in the official fields. */
export function onInput(e) { official.onInput(e); customPreview.onInput(e); }
export function onChange(e) { customPreview.onChange(e); }
export function onKey(e) { official.onKey(e); }

export const actions = {
  ...engUpdActions,
  ...official.actions,
  ...customPreview.actions,
  async 'eng-install'(b) {
    const id = b.dataset.eng, e = S.engines.find((x) => x.id === id);
    try {
      const plan = await api.engineInstallPlan(id);
      let confirm = false;
      if (plan.confirm?.required) {
        if (!(await confirmBig(plan.confirm, { title: `${t('studio.install')} ${e?.name || id}`, intro: `${t('studio.this_step_has_a_lot')} ${t('prepare.engine_install_unpacked_note')}` }))) return;
        confirm = true;
      }
      S.engineTask = { engine: id, state: 'running', pct: 0, message: t('studio.starting_the_install') };
      notify('engine');
      await api.engineInstall(id, confirm);
    } catch (err) {
      // A package can be refused before the task starts. Keep its explanation and actions on the card.
      if (err.code === 'engine_package_unknown_radeon' || err.code === 'engine_package_unavailable') {
        S.engineTask = { engine: id, state: 'error', error: err.coded };
        notify('engine');
        return;
      }
      S.engineTask = null;
      notify('engine');
      bad(b, err.message);
    }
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
    const previous = S.foundUse;
    S.foundUse = { root, engine: eng, state: 'running', stage: 'import', started: Date.now(), steps: [] };
    render();
    startFoundClock();
    let r;
    try { r = await api.engineUseFound(eng, root, b.dataset.pick === 'true', b.dataset.health === 'true', b.dataset.exe || null); }
    catch (e) {
      stopFoundClock();
      S.foundUse = { ...S.foundUse, state: 'done', ended: Date.now(), error: e.coded || e.message };
      render();
      bad(b, e.message);
      return;
    }
    stopFoundClock();
    if (r.cancelled) { S.foundUse = previous; render(); return; }
    S.foundUse = { ...S.foundUse, state: 'done', ended: Date.now(), result: r };
    if (r.ok) toast(t('studio.found_added'), 'engine');
    else toast(t(sampleFailed(r.smoke) ? 'engupd.sample_failed_title' : 'studio.found_failed'), 'error');
    // The list has changed either way (linked on a pass, unchanged on a failure); a failed refresh must not lose the result.
    try { await refresh(['engines']); } catch { /* the result above stays on screen */ }
    render();
  },
  async 'select-engine'(btn) {
    if (!S.current) return bad(btn, t('common.pick_a_model_first'));
    if (instanceBusy()) return bad(btn, t('studio.stop_the_current_instance_first'));
    const id = btn.dataset.eng;
    const saved = await setCurrent({ ...S.current, engine: id });
    // The engine choice is part of the saved current model: a refused save is worded and the page redrawn by
    // setCurrent, and a success message for an engine that was not saved would be a lie.
    if (!saved.ok) { render(); return; }
    toast(t('studio.selected', { id: ENGINE_NAME[id] }), 'engine-llama');
    render();
  },
};
