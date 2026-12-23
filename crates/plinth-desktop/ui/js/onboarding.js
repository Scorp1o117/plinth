// The welcome dialog keeps the original network consent and migration notice.
// After a choice, a non-modal guide shares the existing screens and their controls.
import { $, esc, ico, toast, go } from './util.js';
import { S, notify, refresh, invalidateInstancesScope } from './store.js';
import { api } from './api.js';
import { parse } from './routes.js';
import { autoOpen, nextStep, pageStep, replied, resumeStep, steps, topicStep, transferStep } from './tutorial.js';
import { t } from './i18n.js';
import { NET, diagnose, shortLine, suggestion, firstRunPending, remember, patchOf, markApplied } from './netdiag.js';
import { advance, capture, interrupt, iconOf, nextTask, railHtml, reset } from './guidemotion.js';
import { choseOwn, folderOf, folderState, undoOf } from './datadir.js';

const dlg = () => $('#onb');
const dock = () => $('#guide');
let active = null;
let previousReply, returnFocus, highlighted;
let replay = false;
// A guide that was opened to look again (a help topic, or a profile whose first run is over) claims nothing and
// shows no progress. The flag stays as the session was opened: reaching `done` stops saving, it does not turn a
// real first run into a replay.
let readOnlySession = false;
const history = [];
// The folder this session's welcome card changed (issue #292): the settings it opened with, what it was before the
// pick, what the backend answered after it, and the last refusal. Undo reads the pick, so a mis-click is taken back
// without touching a single model file.
const FOLDER = { origin: null, before: null, after: null, busy: false, error: null, kept: false };
// Async list loads and live events can replace the target after the router has painted.
const watch = new MutationObserver(() => {
  if (active && !highlighted?.isConnected && steps[active.id] && location.hash === '#/' + active.path) locate();
});
function migrationLine() {
  const m = S.settings?.migration;
  if (!m || m.seen) return '';
  if (m.error) return `<p class="t-meta" id="onb-migration">${ico('warning', true)} ${esc(t('onb.mig_failed', { part: t(m.error.part === 'backup' ? 'onb.mig_part_backup' : 'onb.mig_part_settings'), detail: m.error.message || '' }))}</p>`;
  const i = m.imported || {}, bits = [];
  const n = (m.models_pending?.length || 0) + (m.models_added || 0) || i.models || 0;
  if (n) bits.push(t('onb.mig_models', { n }));
  if (i.library) bits.push(t('onb.mig_library'));
  if (i.sources) bits.push(t('onb.mig_sources'));
  if (i.proxy) bits.push(t('onb.mig_proxy'));
  if (i.port) bits.push(t('onb.mig_port'));
  const text = bits.length ? t('onb.mig_line', { backup: m.backup, what: bits.join(t('onb.mig_sep')), skipped: t('onb.mig_skipped_generic') }) : t('onb.mig_line_nothing', { backup: m.backup });
  const failed = m.models_failed || 0;
  const more = failed ? ` ${t((m.models_pending?.length || 0) ? 'onb.mig_models_retry' : 'onb.mig_models_gave_up', { n: failed })}` : '';
  return `<p class="t-meta" id="onb-migration">${ico('info', true)} ${esc(text + more)}</p>`;
}
/* First start only (issue #292): the folder models and downloads go in. The card keeps the folder Plinth picked for this
   PC, offers a folder of the person's own through the checks Settings → Storage runs (a folder Plinth cannot write is
   refused with the reason, not with a made-up success), and takes a pick back. Every change is a path change: nothing
   is moved, nothing is deleted, and the folder that was in use keeps every file it has. */
function folderBlock() {
  const root = folderOf(S.settings);
  const undo = FOLDER.kept ? { changed: false, canUndo: false, to: '', forget: '', automatic: false } : undoOf(FOLDER.before, FOLDER.after);
  const state = folderState(S.settings, FOLDER.origin, undo);
  const busy = FOLDER.busy ? 'aria-disabled="true"' : '';
  const line = root
    ? `<p class="t-meta mono" id="onb-folder-path">${esc(root)}</p><p class="t-meta">${t(state === 'picked' ? 'onb.folder_picked' : state === 'own' ? 'onb.folder_own' : 'onb.folder_default')}</p>`
    : `<p class="t-meta" id="onb-folder-path">${t('onb.folder_none')}</p>`;
  return `<div class="notice" id="onb-folder" role="status">${ico('folder')}<div class="grow">
    <p class="t-item">${t('onb.folder_title')}</p>
    ${line}
    <div class="chips">
      <button class="btn btn-outline sm" data-action="onb-folder-pick" ${busy}>${ico('folder', true)}${t('onb.folder_pick')}</button>
      ${undo.canUndo ? `<button class="btn btn-outline sm" data-action="onb-folder-undo" ${busy}>${t('onb.folder_undo')}</button>` : ''}
      ${root && !FOLDER.kept ? `<button class="btn btn-ghost sm" data-action="onb-folder-keep" ${busy}>${t('onb.folder_keep')}</button>` : ''}
    </div>
    ${FOLDER.error ? `<p class="t-meta" role="alert" id="onb-folder-error">${ico('warning', true)}${esc(FOLDER.error)}</p>` : ''}
  </div></div>`;
}

/* First start only (0.1.8 network UX): one short check of the sources this PC can reach, with the order the check
   would use. It runs beside the wizard, never in front of it: the buttons below work whether it has answered or not,
   and the result is kept so a later start does not ask again. */
const showFirstNet = () => NET.busy || !!NET.report || firstRunPending();
function firstRunNet() {
  if (!showFirstNet()) return '';
  const rep = NET.report, sug = suggestion();
  const body = NET.busy
    ? `<p class="t-meta" id="onb-net-state">${ico('loader').replace('class="icon', 'class="icon spin')} ${t('netdiag.first.running')}</p>`
    : rep
      ? `<p class="t-meta" id="onb-net-state" data-offline="${!!rep.recommendation.offline}">${esc(shortLine(rep))}</p>`
        + (sug && !NET.kept ? `<div class="chips"><button class="btn btn-outline sm" data-action="onb-net-use">${ico('check', true)}${t('netdiag.first.use')}</button><button class="btn btn-ghost sm" data-action="onb-net-keep">${t('netdiag.first.keep')}</button></div>` : '')
        + `<p class="t-meta">${t('netdiag.first.detail')}</p>`
      : `<p class="t-meta" id="onb-net-state">${esc(NET.error || t('netdiag.first.skipped'))}</p><div class="chips"><button class="btn btn-ghost sm" data-action="onb-net-run">${ico('refresh', true)}${t('netdiag.run')}</button></div>`;
  return `<div class="notice" id="onb-net" role="status">${ico('globe')}<div class="grow"><p class="t-item">${t('netdiag.first.title')}</p>${body}</div></div>`;
}
async function runFirstCheck() {
  await diagnose({ timeout_ms: 2500 });
  if (dlg()?.open) render();
  if (NET.report) await remember(NET.report);
}

export const actions = {
  async 'onb-net-use'() {
    const rec = suggestion();
    if (!rec) return;
    markApplied();
    try { S.settings = await api.setSettings(patchOf(rec)); toast(t('netdiag.suggest.applied')); }
    catch (e) { toast(e.message, 'error'); }
    if (NET.report) await remember(NET.report);
    render();
  },
  async 'onb-net-keep'() { NET.kept = true; if (NET.report) await remember(NET.report); render(); },
  async 'onb-net-run'() { NET.busy = true; NET.error = null; render(); await runFirstCheck(); },
  'onb-skip': dismiss,
  async 'onb-folder-pick'() {
    if (FOLDER.busy) return;
    FOLDER.busy = true; FOLDER.error = null; render();
    try {
      const dir = await api.pickFolder();
      // The picker's own Cancel writes nothing: the folder in use stays exactly as it was.
      if (dir) {
        const before = { ...S.settings };
        const r = await api.libraryRootActivate(dir, 'path');
        const picked = undoOf(before, r.settings);
        // A pick of the folder already in use changes nothing and keeps an earlier pick's undo offer intact; only a
        // real switch replaces it. A cancellation never reaches here, so it leaves both the folder and the offer alone.
        if (picked.changed) {
          FOLDER.before = before; FOLDER.after = r.settings; FOLDER.kept = false;
          toast(t('onb.folder_changed'), 'success');
        }
        S.settings = r.settings;
        if (picked.changed) invalidateInstancesScope();
        // The new folder may already hold models or engines: reload both instead of leaving the old folder's lists
        // (and a stale library error) on screen, as Settings -> Storage's path-only switch does.
        await refresh(['library', 'engines']).catch(() => {});
        notify('refresh');
      }
    } catch (e) { FOLDER.error = e.message || String(e); }
    FOLDER.busy = false; render();
  },
  async 'onb-folder-undo'() {
    const undo = FOLDER.kept ? { changed: false, canUndo: false, to: '', forget: '', automatic: false } : undoOf(FOLDER.before, FOLDER.after);
    if (FOLDER.busy || !undo.canUndo) return;
    FOLDER.busy = true; FOLDER.error = null; render();
    try {
      if (undo.automatic) {
        // The folder was Plinth's automatic choice before the pick: clear the explicit choice again instead of pinning
        // it, so a later start still follows this PC's default instead of freezing today's folder (issue #292 review).
        S.settings = await api.libraryRootAutomatic();
      } else {
        const r = await api.libraryRootActivate(undo.to, 'path');
        S.settings = r.settings;
      }
      // The folder the pick added leaves the known list again; the folder itself is not touched (issue #292).
      if (undo.forget) S.settings = await api.libraryRootForget(undo.forget);
      invalidateInstancesScope();
      FOLDER.before = null; FOLDER.after = null; FOLDER.kept = false;
      await refresh(['library', 'engines']).catch(() => {});
      notify('refresh');
      toast(t('onb.folder_undone'), 'info');
    } catch (e) { FOLDER.error = e.message || String(e); }
    FOLDER.busy = false; render();
  },
  // "Keep this folder" commits what the card shows: the undo offer of a pick just made goes away, and the folder is
  // left exactly where it is (no move, no delete). A folder Plinth picked automatically is only in the settings as a
  // live default; keeping it asks the backend to check it is writable and records it as the person's explicit choice,
  // so another disk with more free space cannot become the default after a restart. Choosing another folder later
  // starts a new pick.
  async 'onb-folder-keep'() {
    if (FOLDER.busy) return;
    const root = folderOf(S.settings);
    if (!root) return;
    FOLDER.error = null;
    if (!choseOwn(S.settings)) {
      FOLDER.busy = true; render();
      try {
        S.settings = await api.libraryRootKeep();
        // The folder was confirmed as the person's own: the words now follow the confirmed choice.
        FOLDER.origin = { ...S.settings };
        notify('refresh');
      } catch (e) {
        FOLDER.error = e.message || String(e);
        FOLDER.busy = false; render();
        return;
      }
      FOLDER.busy = false;
    }
    FOLDER.kept = true; FOLDER.before = null; FOLDER.after = null; render();
  },
  'onb-next'(button) { show(button.dataset.step); },
  'guide-topic'(button) { begin(true); show(topicStep(button.dataset.topic, S)); },
  'guide-page'() {
    if (active) return dismiss();
    begin(true);
    show(pageStep(route(), S));
  },
  'guide-back'() {
    const last = history.pop();
    if (!last) return dismiss();
    if (last.id === 'welcome') return welcome();
    show(last.id, last.path, false);
  },
  'guide-focus'() { locate(true); },
};

const route = () => ({ ...parse(location.hash), panel: $('[data-view]:not([hidden])')?.dataset.view });
const label = (key) => esc(t('guide.' + key));
const button = (step, key, style = 'outline', primary = false) =>
  `<button class="btn btn-${style} sm" data-action="onb-next" data-step="${step}"${primary ? ' data-guide-primary' : ''}>${label(key)}</button>`;

let pending = Promise.resolve();
function save(patch) {
  if (replay) return;
  // Keep quick transitions (including Skip during a download) in the user's order.
  pending = pending.then(async () => {
    const seen = patch.done && S.settings.migration && !S.settings.migration.seen;
    S.settings = await api.setSettings({ onboarding: patch, ...(seen ? { migration: { seen: true } } : {}) });
    // The guide moved under whatever page is on screen, and this save is the only thing that announces it: no other
    // store event follows. main.js hands 'guide' to the Help page's resume button alone and redraws nothing else.
    notify('guide');
  }).catch((e) => toast(e.message, 'error'));
}

function begin(readOnly) {
  replay = readOnly;
  readOnlySession = readOnly;
  history.length = 0;
  previousReply = S.chat.messages.at(-1);
  returnFocus = document.activeElement;
  // A new guide starts from nothing: the rail only ever shows what this session does.
  reset();
}

export function startFresh() {
  if (autoOpen(S.settings)) open();
}

export function open(step = 0, readOnly = false) {
  begin(readOnly || !!S.settings.onboarding?.done);
  if (step || (!readOnly && S.settings.onboarding?.guide)) {
    return show(resumeStep(S, step));
  }
  welcome();
}

function welcome() {
  interrupt(dock());
  clearTarget();
  dock().hidden = true;
  active = { id: 'welcome' };
  // What the card opened with: the folder words stay about that folder, even after a path switch records the same
  // folder as the active library (issue #292).
  if (!FOLDER.origin) FOLDER.origin = { ...S.settings };
  render();
  dlg().oncancel = (event) => { event.preventDefault(); dismiss(); };
  if (!dlg().open) dlg().showModal();
  $('#onb-t').focus();
  if (!replay && firstRunPending() && !NET.report && !NET.busy) runFirstCheck();
}

function render() {
  if (active?.id !== 'welcome') return;
  const focus = dlg().querySelector(':focus')?.dataset.action;
  const next = nextStep(S);
  dlg().innerHTML = `<div class="guide-welcome">
    <div class="onb-brand">${ico('studio')}<span class="t-eyebrow">Plinth</span></div>
    <h2 class="t-display" id="onb-t" tabindex="-1">${label('welcome')}</h2>
    <p class="t-item" id="onb-d">${label('intro')}</p>
    <div class="guide-choices">${button(next, 'start.' + next, 'primary')}
      ${['find', 'library'].includes(next) ? button('import', 'start.import') : ''}
      <button class="btn btn-ghost sm" data-action="onb-skip">${label('later')}</button>
    </div>
    ${replay ? '' : folderBlock()}
    ${migrationLine()}${replay ? '' : firstRunNet()}
  </div>`;
  if (dlg().open) (dlg().querySelector(`[data-action="${focus}"]`) || $('#onb-t')).focus({ preventScroll: true });
}

function clearTarget() {
  watch.disconnect();
  highlighted?.classList.remove('guide-target');
  highlighted = null;
}

function dismiss() {
  if (!active) return;
  if (active.id !== 'done') save({ skipped: true, guide: active.id });
  active = null;
  clearTarget();
  reset();
  if (dlg().open) dlg().close();
  dock().hidden = true;
  const target = returnFocus?.isConnected && returnFocus.getClientRects().length && returnFocus !== document.body
    ? returnFocus : $('#guide-open');
  target.focus({ preventScroll: true });
}

const sequence = { preset: 'context', context: 'file', file: 'backup', stop: 'logs', stopLocal: 'logs', instances: 'logs', running: 'chat' };
function show(id, path = steps[id]?.[0] || location.hash.slice(2), push = true) {
  if (push && active && active.id !== 'done') history.push(active);
  if (dlg().open) dlg().close();
  clearTarget();
  active = { id, path };
  if (id !== 'done') {
    const stage = { find: 2, import: 2, library: 2, prepare: 3, progress: 4, failed: 4, recovery: 4, chat: 5 }[id] || 1;
    save({ guide: id, skipped: false, step: Math.max(stage, S.settings.onboarding?.step || 0) });
  }
  if (path && location.hash !== '#/' + path) go(path);
  const dockEl = dock();
  capture(dockEl);
  paint();
  advance(dockEl, id, { replay: readOnlySession });
  $('#guide-title').focus({ preventScroll: true });
  if (location.hash === '#/' + path) locate();
}

function paint(missing = false, patch = false) {
  const { id } = active;
  const next = sequence[id];
  const done = id === 'done';
  const upcoming = nextTask(id);
  dock().hidden = false;
  const html = `<div class="guide-track">
      ${railHtml(readOnlySession)}
      ${done ? button('help', 'more', 'primary', true) : ''}
    </div>
    <div class="guide-tasks">
      <div class="guide-row is-current" data-task="${id}">
        <span class="guide-row-ico">${ico(iconOf(id), true)}</span>
        <div class="guide-text" aria-live="polite">
          <h2 class="t-card" tabindex="-1" id="guide-title">${label(id + '.title')}</h2>
          <p class="t-meta">${label(missing ? 'missing' : id + '.body')}</p>
        </div>
      </div>
    </div>
    ${upcoming ? `<div class="guide-row is-next" data-task="${upcoming}" aria-hidden="true"><span class="guide-row-ico">${ico('chevron-right', true)}</span><p class="t-meta">${label(upcoming + '.title')}</p></div>` : ''}
    <div class="guide-actions">
      ${history.length && !done ? `<button class="btn btn-ghost sm" data-action="guide-back">${t('onb.back')}</button>` : ''}
      ${done ? '' : missing ? button('find', 'start.find') :
        `<button class="btn btn-outline sm" data-action="guide-focus">${label('locate')}</button>`}
      ${!missing && next ? button(next, 'next', 'primary', true) : ''}
      ${id === 'find' ? button('import', 'start.import') : ''}
      ${['logs', 'failed', 'downloads', 'libraryError'].includes(id) ? button('settings', 'diagnose') : ''}
      <button class="btn btn-ghost sm" data-action="onb-skip">${done ? t('common.close') : label('skip')}</button>
    </div>`;
  if (!patch) { dock().innerHTML = html; return; }
  // Async target discovery must preserve title focus and the incoming row's timeline.
  const template = document.createElement('template');
  template.innerHTML = html;
  dock().querySelector('.guide-text p').textContent = template.content.querySelector('.guide-text p').textContent;
  dock().querySelector('.guide-actions').replaceWith(template.content.querySelector('.guide-actions'));
}

function locate(focus = false) {
  clearTarget();
  const selector = steps[active?.id]?.[1];
  if (!selector) return;
  const panel = $('[data-view]:not([hidden])');
  watch.observe(panel, { childList: true, subtree: true });
  highlighted = [...panel.querySelectorAll(selector)].find((el) => el.getClientRects().length);
  const missing = !highlighted;
  const wasMissing = !dock().querySelector('[data-action="guide-focus"]');
  if (missing !== wasMissing) paint(missing, true);
  if (missing) return;
  highlighted.classList.add('guide-target');
  if (focus) {
    if (!highlighted.hasAttribute('tabindex') && highlighted.tabIndex < 0) {
      highlighted.tabIndex = -1;
      highlighted.addEventListener('blur', (event) => event.target.removeAttribute('tabindex'), { once: true });
    }
    highlighted.focus({ preventScroll: true });
  }
  // Automatic hints must not scroll the page heading out of view. Explicit Locate still reveals the target.
  if (focus) highlighted.scrollIntoView({ block: 'nearest', behavior: 'instant' });
}

export function routed() {
  if (!active || ['welcome', 'done'].includes(active.id)) return;
  if (location.hash === '#/' + active.path) return locate();
  const r = route();
  // Follow the recovery action without routing the user back to the failed run.
  if (active.id === 'recovery') return dismiss();
  if (r.panel === 'help') return dismiss();
  if (r.panel === 'workspace') return show('studio', 'workspace');
  if (r.panel === 'chat' && S.instance?.state !== 'running') return dismiss();
  // Follow manual navigation without redirecting the user away from their chosen page.
  show(pageStep(r, S), location.hash.slice(2));
}

export function update(what) {
  if (!active || active.id === 'done') return;
  if (active.id === 'welcome') {
    if (['library', 'instance', 'refresh', 'run'].includes(what) && nextStep(S) !== $('#onb [data-step]')?.dataset.step) render();
    return;
  }
  if (active.id === 'chat' && what === 'chat' && replied(S.chat, previousReply)) {
    save({ done: true, skipped: false, guide: 'done' });
    replay = true;
    history.length = 0;
    show('done', location.hash.slice(2));
    // On narrow windows the composer may be a full screen below the answer.
    requestAnimationFrame(() => {
      if (active?.id === 'done') [...document.querySelectorAll('[data-view="chat"]:not([hidden]) #chat-list .msg.assistant')].at(-1)?.scrollIntoView({ block: 'nearest', behavior: 'instant' });
    });
    return;
  }
  if (what === 'instances' && ['instances', 'stop'].includes(active.id)) {
    const id = pageStep({ panel: 'instances' }, S);
    if (id !== active.id) show(id, 'instances', false);
    return;
  }
  if (active.id === 'import') {
    if (what === 'import-complete') return show(S.libraryError ? 'libraryError' : 'library');
    if (!highlighted?.isConnected) requestAnimationFrame(() => locate());
    return;
  }
  if (!['library', 'refresh', 'instance', 'run', 'import'].includes(what)) return;
  // Keep a guide on the selected transfer while a different model serves chat.
  const transfer = transferStep(S.run);
  const next = active.id === 'progress' && transfer ? transfer : nextStep(S);
  if (active.id === 'recovery' && transfer === 'progress') return show('progress');
  if (['studio', 'prepare', 'progress', 'waiting', 'failed', 'indexing', 'chat'].includes(active.id)
      && next !== active.id && (['progress', 'failed', 'recovery', 'waiting', 'chat', 'logs'].includes(next)
        || ['indexing', 'waiting', 'chat'].includes(active.id) || (next === 'library' && active.id === 'progress'))) {
    show(next);
  } else if (!highlighted?.isConnected) requestAnimationFrame(() => locate());
}

export function relang() {
  if (active?.id === 'welcome') render();
  else if (active) { interrupt(dock()); paint(); locate(); }
}

export function onKey(e) {
  if (active && !e.defaultPrevented && e.key === 'Escape' && !e.isComposing && !$('dialog[open]:not(#onb)')) {
    e.preventDefault();
    dismiss();
  }
}
