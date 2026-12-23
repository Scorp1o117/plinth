// Engine updates (Settings card and the note in the workspace engine list).
// The backend sends codes and fields only (engupd.rs); every sentence is worded here from the catalogs.
import { esc, ico, toast, bad, fmtGb, confirmDialog, patchBar, ENGINE_NAME, ENGINE_BADGE, ENGINE_ICON } from './util.js';
import { S } from './store.js';
import { api } from './api.js';
import { t, th, ta, raw, msgText, fmtDateTime } from './i18n.js';

const L = { checking: false, error: null };
const ORDER = ['llama_cpp', 'strata', 'polystrata', 'basalt'];

const eng = (id) => S.engUpd?.engines?.find((e) => e.id === id) || null;
const llama = () => eng('llama_cpp');
const busy = () => !!S.engUpdRun?.busy;
/** The name of an engine in a sentence. */
const engName = (id) => ENGINE_NAME[id] || id || '';
/** The engine an update or rollback is running for right now. */
const busyEngine = () => S.engUpdRun?.engine || S.engUpdRun?.progress?.engine || null;
/** 372976 -> 364 KB, 40 MB -> 40 MB, 1.2 GB (small downloads in tests are shown as they are, not as 0 MB). */
const size = (b) => (!b ? '' : b < 1e6 ? `${Math.max(1, Math.round(b / 1024))} KB` : fmtGb(b / 1e9));
const ver = (v, backend) => (v ? esc(v) + (backend ? ` <span class="t-meta">(${esc(backend)})</span>` : '') : '');

/** A newer llama.cpp build the user may install, or null. */
export const llamaUpdate = () => { const e = llama(); return e?.can_update ? e : null; };

/** What the update found out about the files already prepared for a model: do they still work with the new build? */
function derivedLine(d, extra = {}) {
  if (!d) return '';
  const text = t(`engupd.derived.${d.status}`, { size: size(d.conversion_bytes), minutes: d.conversion_minutes || '', ...extra });
  return `<span class="t-meta" data-derived="${esc(d.status)}" data-derived-what="${esc(d.what)}">${esc(text)}</span>`;
}
function row(e, prefix) {
  const upd = !!e.can_update;
  const repair = !!e.control_repair;
  const blocked = e.blocked;
  const partial = e.id === 'llama_cpp' && e.upstream_version?.startsWith('b') && e.verified_version && e.verified_version !== e.upstream_version;
  const badge = busy() && e.id === busyEngine() ? ['sand', t('engupd.badge.updating')]
    : blocked ? ['mist', t('engupd.badge.' + (['offline', 'ahead'].includes(blocked) ? blocked : 'blocked'))]
    : e.problem ? ['mist', t('engupd.badge.unknown')]
    : upd ? ['sand', t(repair ? 'engupd.badge.repair' : 'engupd.badge.available')]
    : partial && e.installed ? ['mist', t('engupd.badge.compatible')]
    : e.installed ? ['sage', t('engupd.badge.latest')] : ['mist', t('engupd.not_installed')];
  const name = ENGINE_NAME[e.id] || e.label;
  const inst = e.installed ? th('engupd.installed_version', { version: raw(ver(e.installed_version, e.installed_backend)) }) : t('engupd.not_installed');
  const upstream = e.upstream_version || e.latest_release || e.latest_version;
  const candidate = e.verified_version || (e.can_update ? e.latest_version : null);
  const latest = [[blocked === 'offline' ? 'cached' : 'upstream', blocked === 'manifest_only' ? null : upstream], ['verified', candidate]]
    .filter(([, v]) => v).map(([k, version]) => ' · ' + th('engupd.' + k, { version })).join('');
  const trust = e.trust && blocked !== 'conflict' && (candidate || e.update_available) ? `<span class="t-meta" data-trust="${esc(e.trust)}">${esc(t(`engupd.trust.${e.trust}`))}</span>` : '';
  const note = blocked ? esc(t(`engupd.blocked.${blocked}`)) : e.problem ? esc(t('engupd.problem')) : partial ? esc(t('engupd.incomplete')) : '';
  const noteHtml = note ? `<span class="t-meta" data-why="${esc(e.blocked || 'problem')}">${note}</span>` : '';
  const derived = upd ? derivedLine(e.derived) : '';
  const gpus = e.other_gpus && e.latest_version ? `<span class="t-meta" data-gpus="${esc(e.id)}">${esc(t(`engupd.gpus.${e.id}`))}</span>` : '';
  const btns = buttons(e);
  return `<li data-engine="${esc(e.id)}" data-update-available="${upd}" data-can-update="${!!e.can_update}" data-control-repair="${repair}">
    <span class="thumb th-${ENGINE_BADGE[e.id] || 'mist'}">${ico(ENGINE_ICON[e.id] || 'cpu')}</span>
    <span class="grow"><span class="t-item">${esc(name)}</span><span class="t-meta">${inst}${latest}</span>${trust}${derived}${gpus}${noteHtml}${btns}${e.can_update && !repair && e.download_bytes ? `<span class="t-meta eng-unpacked-note">${esc(t('engupd.confirm.unpacked_note'))}</span>` : ''}${busyEngine() === e.id ? progress(prefix) : ''}</span>
    <span class="badge ${badge[0]}">${esc(badge[1])}</span></li>`;
}

function buttons(e) {
  const dis = busy() || L.checking ? ' aria-disabled="true"' : '';
  const out = [];
  if (e.can_update) {
    const key = e.control_repair ? 'engupd.action.repair_nosize' : e.download_bytes ? 'engupd.action.update' : 'engupd.action.update_nosize';
    const label = t(key, { version: e.latest_version, size: size(e.download_bytes) });
    out.push(`<button class="btn btn-primary sm" data-action="engupd-update" data-engine="${esc(e.id)}"${dis}>${ico('download', true)}${esc(label)}</button>`);
  }
  if (e.can_update && e.id === 'llama_cpp') out.push(`<button class="btn btn-outline sm" data-action="engupd-update" data-pick="true" data-engine="llama_cpp"${dis}>${t('engupd.pick_update')}</button>`);
  if (e.problem || e.blocked || (S.engUpdRun?.last?.state === 'failed' && S.engUpdRun.last.engine === e.id)) out.push(`<button class="btn btn-outline sm" data-action="engupd-check" ${L.checking || busy() ? 'aria-disabled="true"' : ''}>${t('engupd.retry')}</button>`);
  if ((e.update_available || e.blocked) && e.notes_url) out.push(`<button class="btn btn-ghost sm" data-action="engupd-notes" data-url="${esc(e.notes_url)}">${ico('external', true)}${t('engupd.action.notes')}</button>`);
  const prev = e.previous?.version || null;
  if (prev) out.push(`<button class="btn btn-outline sm" data-action="engupd-back" data-engine="${esc(e.id)}"${dis}>${ico('restart', true)}${esc(t('engupd.action.back', { version: prev }))}</button>`);
  return out.length ? `<span class="chips">${out.join('')}</span>` : '';
}

function progress(prefix) {
  const p = S.engUpdRun?.progress;
  if (!busy()) return '';
  const stage = p?.stage ? t(`engupd.stage.${p.stage}`) : t('engupd.stage.lookup');
  const pct = p?.stage === 'download' && p.pct != null ? Math.min(1, p.pct) : 0;
  return `<div class="notice" id="${prefix}engupd-progress" data-engine="${esc(busyEngine() || '')}" data-stage="${esc(p?.stage || '')}">${ico('loader').replace('class="icon', 'class="icon spin')}<div class="grow"><p class="t-item">${esc(t('engupd.running', { engine: engName(busyEngine()), stage }))}</p>
    ${p?.stage === 'download' ? `<div class="bar" id="${prefix}engupd-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('engupd.stage.download')}"><i></i></div>` : ''}</div>
    <button class="btn btn-ghost sm" data-action="engupd-cancel">${t('engupd.action.cancel')}</button></div>`;
}

/** The start-up test, line by line (the engine update card and a found build's result share it). */
export function smokeHtml(s, prefix = '') {
  if (!s) return '';
  const steps = (s.steps || []).map((x) => `<span class="badge ${x.ok ? 'sage' : 'rose'} plain" data-step="${esc(x.name)}" data-ok="${x.ok}">${ico(x.ok ? 'check' : 'close', true)}${esc(t(`engupd.smoke.step.${x.name}`))}</span>`).join('');
  const sampleFailed = !s.passed && s.kind === 'model' && s.steps?.some((x) => !x.ok && ['ready', 'chat'].includes(x.name));
  const kind = s.kind === 'model' ? th('engupd.smoke.kind.model', { model: s.model || '' }) : t('engupd.smoke.kind.version_and_health');
  return `<div id="${prefix}engupd-smoke" data-passed="${!!s.passed}" data-kind="${esc(s.kind)}"><p class="t-item">${t('engupd.smoke.title')}: ${s.passed ? t('engupd.smoke.passed') : t('engupd.smoke.failed')}</p>
    <p class="t-meta">${kind}${s.version_line ? ` · <span class="mono">${esc(s.version_line)}</span>` : ''}</p>
    <div class="chips">${steps}</div>${sampleFailed ? `<p class="t-meta">${t('engupd.sample_failed')}</p>` : ''}${s.failure ? `<p class="t-meta">${esc(msgText(s.failure))}</p>` : ''}</div>`;
}

/** Report process continuity independently from restoring the active build. */
function modelHtml(m, outcome, prefix) {
  if (!m) return '';
  const lines = [];
  if (m.stop_failed) {
    // The coded result explains the pending cleanup. No stopped or restarted claim.
    if (!m.rolled_back) return '';
    lines.push(t('engupd.model.rolled_back'));
  } else if (m.stopped_by_user) {
    if (m.rollback_failed) lines.push(t('engupd.model.restore_failed'));
    else if (m.rolled_back) lines.push(t('engupd.model.rolled_back'));
    lines.push(t('engupd.model.stopped'));
  } else if (m.kept_running) {
    if (m.rollback_failed) lines.push(t('engupd.model.restore_failed'));
    else if (m.rolled_back) lines.push(t('engupd.model.rolled_back'));
    lines.push(t('engupd.model.kept_running'));
  } else if (m.rolled_back) {
    lines.push(t('engupd.model.rolled_back'));
    lines.push(m.old_build_restarted ? t('engupd.model.old_build_restarted') : t('engupd.model.old_build_not_restarted'));
  } else if (m.rollback_failed) { lines.push(t('engupd.model.restart_failed')); lines.push(t('engupd.model.rollback_failed')); }
  else if (m.restart_error || !m.restarted) lines.push(t('engupd.model.restart_failed'));
  else lines.push(['updated', 'switched'].includes(outcome) ? t('engupd.model.restarted') : t('engupd.model.restarted_same'));
  return `<ul class="plain-list" id="${prefix}engupd-model" data-kept-running="${!!m.kept_running}" data-restarted="${!!m.restarted}" data-rolled-back="${!!m.rolled_back}" data-old-build-restarted="${!!m.old_build_restarted}" data-rollback-failed="${!!m.rollback_failed}">${lines.map((l) => `<li>${esc(l)}</li>`).join('')}</ul>`;
}

function resultHtml(prefix) {
  const last = S.engUpdRun?.last;
  if (!last || busy()) return '';
  const r = last.result || {};
  const name = engName(r.engine || last.engine);
  let head, ok = true;
  if (last.kind === 'rollback') {
    if (last.state === 'failed') { head = t('engupd.result.error'); ok = false; }
    else head = t('engupd.result.rolled_back', { engine: name, from: r.from || '', to: r.to || '' });
  } else if (last.state === 'cancelled') { head = t('engupd.result.cancelled'); ok = false; }
  else if (r.outcome === 'updated') head = r.engine === 'strata' && r.from === r.to
    ? t('engupd.result.control_repaired', { engine: name, version: r.to || r.active_version || '' })
    : t('engupd.result.updated', { engine: name, from: r.from || '', to: r.to || '' });
  else if (r.outcome === 'switched') head = t('engupd.result.switched', { engine: name, to: r.to || '' });
  else if (r.outcome === 'already_latest') head = t('engupd.result.already_latest', { engine: name, to: r.to || r.active_version || '' });
  else if (r.outcome === 'failed') { head = t('engupd.result.failed', { engine: name, from: r.active_version || r.from || '' }); ok = false; }
  else { head = t('engupd.result.error'); ok = false; }
  const detail = r.result && !(ok && last.kind !== 'rollback') ? `<p class="t-meta" id="${prefix}engupd-detail">${esc(msgText(r.result))}</p>` : '';
  const facts = r.downloaded_bytes > 0 ? `<p class="t-meta">${esc(t('engupd.facts', { size: size(r.downloaded_bytes), secs: Math.max(1, Math.round((r.elapsed_ms || 0) / 1000)) }))}</p>` : '';
  // the prepared files against the new build; with a conversion needed, the model keeps the old build until the person converts
  const derived = r.derived && !last.kind.startsWith('rollback') && ['updated', 'switched'].includes(r.outcome) ? `<p class="t-meta" id="${prefix}engupd-derived" data-derived="${esc(r.derived.status)}">${esc(t(`engupd.derived.${r.derived.status}`, { size: size(r.derived.conversion_bytes), minutes: r.derived.conversion_minutes || '' }))}${['needs_conversion', 'needs_conversion_requant'].includes(r.derived.status) ? ' ' + esc(t('engupd.derived.kept_old', { version: r.from || '' })) : ''}</p>` : '';
  const stopped = last.kind === 'rollback' && r.model_stopped ? `<p class="t-meta">${t('engupd.model.stopped')}</p>` : '';
  return `<div class="notice ${ok ? 'ok-note' : 'caution'}" id="${prefix}engupd-result" data-ts="${esc(String(last.ts_ms || ''))}" data-kind="${esc(last.kind || '')}" data-state="${esc(last.state || '')}" data-outcome="${esc(r.outcome || '')}" role="status">${ico(ok ? 'success' : 'warning')}
    <div class="grow"><p class="t-item">${esc(head)}</p>${detail}${smokeHtml(r.smoke, prefix)}${derived}${modelHtml(r.model, r.outcome, prefix)}${stopped}${facts}</div></div>`;
}

export function engUpdCard(surface = 'settings') {
  const prefix = surface === 'engines' ? 'engines-' : '';
  const c = S.engUpd;
  const list = c ? ORDER.map((id) => c.engines.find((e) => e.id === id)).filter(Boolean) : [];
  const checked = c ? `<span class="badge mist">${esc(t('engupd.checked_at', { time: fmtDateTime(c.checked_ms) }))}</span>` : '';
  return `<section class="card span-all" id="${prefix}sec-engupd" data-update-card="${surface}" aria-labelledby="${prefix}h-engupd">
    <header><h2 class="t-card" id="${prefix}h-engupd">${t('engupd.title')}</h2>${checked}</header>
    <p class="t-meta">${t('engupd.intro')}</p>
    ${L.error ? `<div class="notice caution" id="${prefix}engupd-error" role="alert">${ico('warning')}<p class="t-meta">${esc(L.error)}</p></div>` : ''}
    ${c ? `<ul class="items" id="${prefix}engupd-list">${list.map((e) => row(e, prefix)).join('')}</ul>` : `<p class="t-meta" id="${prefix}engupd-none">${t('engupd.not_checked')}</p>`}
    ${list.some((e) => e.id === busyEngine()) ? '' : progress(prefix)}${resultHtml(prefix)}
    <div class="chips"><button class="btn btn-outline sm" data-action="engupd-check" ${L.checking || busy() ? 'aria-disabled="true"' : ''}>${ico('refresh', true)}${L.checking ? t('engupd.checking') : c ? t('engupd.recheck') : t('engupd.check')}</button></div>
  </section>`;
}

/** Repaint just this card (progress arrives many times a second). A progress tick that only moves the bar (issue #70)
 *  patches it in place; anything else (stage, result, error) repaints the card once. */
export function paintEngUpd() {
  const s = document.querySelector('[data-view]:not([hidden]) [data-update-card]');
  if (!s) return false;
  const p = S.engUpdRun?.progress;
  if (busy() && p?.stage === 'download' && p.pct != null) {
    const bar = s.querySelector('[role="progressbar"]');
    if (bar && patchBar(bar, p.pct)) return true;
  }
  const top = document.getElementById('main')?.scrollTop;
  const parent = s.parentElement;
  s.outerHTML = engUpdCard(s.dataset.updateCard);
  parent.querySelectorAll('[data-update-card] [data-p]').forEach((b) => b.style.setProperty('--p', b.dataset.p));
  if (top != null) document.getElementById('main').scrollTop = top;
  return true;
}

/** Keep the static confirmation layout while rendering every dynamic value as text. */
export function engUpdConfirmBody(e, id, model) {
  const repair = !!e.control_repair;
  const unpacked = !repair && e.download_bytes ? `<p class="t-meta">${esc(t('engupd.confirm.unpacked_note'))}</p>` : '';
  return `<p>${th(repair ? 'engupd.confirm.repair_body1' : 'engupd.confirm.body1', { size: e.download_bytes ? size(e.download_bytes) : '?', version: e.latest_version, engine: engName(id) })}</p>${unpacked}<p>${t('engupd.confirm.body2')}</p>${model !== null ? `<p>${th(repair ? 'engupd.confirm.repair_running' : 'engupd.confirm.running', { model })}</p>` : ''}`;
}

export const engUpdActions = {
  async 'engupd-check'() {
    if (L.checking || busy()) return;
    L.checking = true; L.error = null; paintEngUpd();
    try { S.engUpd = await api.engineUpdatesCheck(true); } catch (e) { L.error = e.message || String(e); }
    L.checking = false; paintEngUpd();
  },
  async 'engupd-update'(b) {
    const id = b.dataset.engine || 'llama_cpp';
    const e = eng(id);
    if (!e?.can_update || busy() || L.checking) return;
    // The model that is named in the dialog is read from the backend when the dialog opens, and its generation goes back with the
    // confirmation: the consent belongs to that instance. If another one runs by the time the request is checked, the backend
    // answers `engine_update_needs_stop` and the dialog is shown again for the one that runs now.
    const repair = !!e.control_repair;
    let live;
    try { live = await api.engineUpdatePrepare(id); } catch (err) { L.error = err.message || String(err); paintEngUpd(); bad(b, L.error); return; }
    for (let round = 0; round < 3; round++) {
      const model = live.running ? live.model || '' : null;
      const body = engUpdConfirmBody(e, id, model);
      if (!(await confirmDialog({ title: t(repair ? 'engupd.confirm.repair_title' : 'engupd.confirm.title', { engine: engName(id), version: e.latest_version }), body, ok: t(repair ? 'engupd.confirm.repair_ok' : 'engupd.confirm.ok'), cancel: t('engupd.confirm.cancel') }))) return;
      L.error = null;
      S.engUpdRun = { busy: true, engine: id, progress: { stage: 'lookup', engine: id }, last: null };
      paintEngUpd();
      try {
        const task = await api.engineUpdateRun(id, model !== null ? live.generation : null, b.dataset.pick === 'true');
        if (task === '') { S.engUpdRun = { busy: false, progress: null, last: null }; paintEngUpd(); }
        return;
      }
      catch (err) {
        S.engUpdRun = { busy: false, progress: null, last: null };
        if (err.code === 'engine_update_needs_stop' && round < 2) {
          try { live = await api.engineUpdatePrepare(id); paintEngUpd(); continue; } catch { /* the first error is the one to show */ }
        }
        L.error = err.message || String(err); paintEngUpd(); bad(b, L.error); return;
      }
    }
  },
  async 'engupd-back'(b) {
    const id = b.dataset.engine || 'llama_cpp';
    const e = eng(id);
    const prev = e?.previous?.version;
    if (!prev || busy()) return;
    let live;
    try { live = await api.engineUpdatePrepare(id); } catch (err) { L.error = err.message || String(err); paintEngUpd(); bad(b, L.error); return; }
    for (let round = 0; round < 3; round++) {
      const model = live.running ? live.model || '' : null;
      const body = `<p>${th('engupd.rb.body', { engine: engName(id), version: prev, current: e.installed_version || '' })}</p>${model !== null ? `<p>${th('engupd.rb.running', { model })}</p>` : ''}`;
      if (!(await confirmDialog({ title: t('engupd.rb.title', { engine: engName(id), version: prev }), body, ok: t('engupd.rb.ok'), cancel: t('engupd.confirm.cancel') }))) return;
      L.error = null;
      S.engUpdRun = { ...S.engUpdRun, engine: id, last: null };
      paintEngUpd();
      try {
        await api.engineRollback(id, model !== null ? live.generation : null);
      } catch (err) {
        if (err.code === 'engine_update_needs_stop' && round < 2) {
          try { live = await api.engineUpdatePrepare(id); continue; } catch { /* the first error is the one to show */ }
        }
        L.error = err.message || String(err); paintEngUpd(); bad(b, L.error); return;
      }
      toast(t('engupd.result.rolled_back', { engine: engName(id), from: e.installed_version || '', to: prev }), 'success');
      return;
    }
  },
  async 'engupd-cancel'() { try { await api.engineUpdateCancel(); } catch { /* the result event says what happened */ } },
  async 'engupd-notes'(b) { try { await api.openUrl(b.dataset.url); } catch (e) { bad(b, e.message || String(e)); } },
};
