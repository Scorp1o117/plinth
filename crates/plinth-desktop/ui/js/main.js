// Shell: routing, top bar, global actions. Screens live in js/screens/*.js.
import { $, $$, esc, ico, toast, later, openDlg, closeDlg, copyButton, go, bad, autoPlainBadges, applyVars, fmtTps } from './util.js';
import { pillStart, settlePill, followControl, swapView, viewPosition, slideView, glideRail, syncSegs } from './motion.js';
import { S, liveDownloads, init, refresh, subscribe, running, saveFailureDetail } from './store.js';
import { inTauri, api, probeReviewCapabilities } from './api.js';
import { TERMS } from './glossary.js';
import * as workspace from './screens/workspace.js';
import * as instances from './screens/instances.js';
import * as models from './screens/models.js';
import * as engines from './screens/engines.js';
import * as prepare from './screens/prepare.js';
import * as downloads from './screens/downloads.js';
import * as chat from './screens/chat.js';
import * as tuning from './screens/tuning.js';
import * as params from './screens/params.js';
import * as assets from './screens/assets.js';
import * as help from './screens/help.js';
import * as monitor from './screens/monitor.js';
import * as audio from './screens/audio.js';
import * as settings from './screens/settings.js';
import * as feedback from './screens/feedback.js';
import * as onboarding from './onboarding.js';
import * as hub from './hub.js';
import { renderRail, RAIL } from './rail.js';
import { TITLES, parse, hashOf } from './routes.js';
import { t, th, ta, lz, raw, loadCatalogs, resolve, applyStatic, msgText } from './i18n.js';
import { applyUiFont } from './font.js';
import { composing, watchInput } from './compose.js';
import { notesHtml, notesView, releaseUrl } from './updatenotes.js';
import { badgeView } from './updatebadge.js';
import { downloadEntryView } from './downloadbadge.js';

// Panels, by name. Which view and tab shows which panel is in js/routes.js.
const SCREENS = { workspace, instances, models, engines, prepare, downloads, chat, tuning, params, assets, monitor, audio, settings, feedback, help };
const q = new URLSearchParams(location.search);
export const STILL = q.has('still');
let current = null; // the panel on screen (see js/routes.js): a screen module's name
let currentView = null; // the rail entry it belongs to

/* ---------- theme ---------- */
const THEMES = ['system', 'light', 'dark'];
const TH_ICON = { system: 'monitor', light: 'sun', dark: 'moon' };
const TH_NAME = { system: lz('common.follow_system'), light: lz('common.light'), dark: lz('common.dark') };
/** Draws the theme: the attribute, the top-bar button and its label (the label follows the language). */
function paintTheme(mode) {
  if (mode === 'system') document.documentElement.removeAttribute('data-theme'); else document.documentElement.dataset.theme = mode;
  $('#btn-theme').innerHTML = ico(TH_ICON[mode]);
  $('#btn-theme').setAttribute('aria-label', t('app.switch_theme_currently', { TH_NAME: TH_NAME[mode] }));
  $$('input[name=theme]').forEach((r) => { r.checked = r.value === mode; });
}
// One theme write at a time; the latest click owns the toast and the restore, as with the model selection.
let themeWrite = 0;
/**
 * Applies a theme. The boot call paints the saved theme without writing it again; a click paints at once (the button
 * always did), then the save decides: on success the top bar says "Appearance: …"; on failure the actually saved theme
 * is read back and painted, no success is claimed, and one message says what happened (the button can be clicked again).
 */
export async function setTheme(mode, silent = true) {
  const previous = S.settings?.theme || 'system';
  // Boot: the theme is already the saved one, and a start must not rewrite it (or show a save failure over it).
  if (silent && mode === previous) { paintTheme(mode); return { ok: true, theme: mode }; }
  const ticket = ++themeWrite;
  if (S.settings) S.settings.theme = mode; // the button's next click counts from the click the person just made
  paintTheme(mode); // a silent caller (a screenshot, the boot path with a new value) still paints at once, as before
  let answer = null, error = null;
  try { answer = await api.setSettings({ theme: mode }); } catch (e) { error = e; }
  if (error) {
    // The saved appearance is the page's truth: ask the backend rather than trusting the click's own copy.
    let actual = previous;
    try {
      const now = await api.settings();
      if (now && typeof now === 'object') {
        S.settings = { ...(S.settings || {}), ...now };
        actual = now.theme || 'system';
      }
    } catch { /* keep the theme the page had before the click */ }
    if (ticket === themeWrite) {
      if (S.settings) S.settings.theme = actual;
      paintTheme(actual);
      syncSegs($('#main'));
      toast(t('app.theme_not_saved', { detail: saveFailureDetail(error) }), 'error');
    }
    return { ok: false, error, theme: actual };
  }
  const saved = answer && typeof answer === 'object' && typeof answer.theme === 'string' ? answer.theme : mode;
  if (ticket !== themeWrite) return { ok: true, theme: saved };
  if (S.settings) S.settings.theme = saved;
  paintTheme(saved);
  syncSegs($('#main'));
  if (!silent) toast(t('app.appearance', { TH_NAME: TH_NAME[saved] }), TH_ICON[saved]);
  return { ok: true, theme: saved };
}

/* ---------- router ---------- */
let navigation = 0;
const pending = new Map();
async function stagePanel(name, target, address) {
  // Re-entering the same editor while its probe runs must join the probe. A second render
  // can legitimately return without drawing anything until the first request completes.
  const task = pending.get(name);
  if (task?.address === address) return task.ready;
  const previous = target.firstElementChild;
  const ready = SCREENS[name].render();
  // Prepare can synchronously draw a usable progress page while the plan is being read.
  if (name === 'prepare' && target.firstElementChild && target.firstElementChild !== previous) return;
  pending.set(name, { address, ready });
  try { await ready; }
  finally { if (pending.get(name)?.ready === ready) pending.delete(name); }
}

async function route(first) {
  const ticket = ++navigation;
  let r = parse(location.hash);
  // An address from before the merge (#/tuning, #/assets, #/logs, #/feedback): show the new address instead of adding a history entry.
  if (r.moved) history.replaceState(null, '', hashOf(r));
  // Before download there is no library id for a launch file. Keep the selection's preset editor reachable.
  const name = r.view === 'prepare' && r.tab === 'config' && S.current?.file && !params.currentId() ? 'tuning' : r.panel;
  const address = location.hash;
  const valid = () => ticket === navigation && address === location.hash;
  const target = $(`[data-view="${name}"]`);
  const sameView = currentView === r.view;
  const from = RAIL.findIndex((x) => x.id === currentView), to = RAIL.findIndex((x) => x.id === r.view);
  $$('[data-nav]').forEach((a) => { if (a.dataset.nav === r.view) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); });
  glideRail(!first);

  // These panels can wait for IPC before writing a single node. Keep the previous panel live,
  // including its scroll and store subscription, until then. Never hold a browser snapshot across IPC.
  const staged = ['feedback', 'params', 'tuning', 'prepare'].includes(name);
  if (staged) await stagePanel(name, target, address);
  if (!valid()) return;
  await swapView(first, () => {
    if (!valid()) return;
    const start = viewPosition();
    if (name === 'params' || name === 'tuning') {
      const other = name === 'params' ? 'tuning' : 'params';
      $(`[data-view="${other}"]`).replaceChildren();
    }
    if (current && current !== name) SCREENS[current]?.destroy?.();
    current = name; currentView = r.view;
    $$('[data-view]').forEach((s) => { s.hidden = s !== target; });
    $('#main').removeAttribute('aria-busy');
    $('#main').scrollTop = 0;
    document.title = `${TITLES[r.view]} · Plinth`;
    // Synchronous panels measure live layout (notably the chat scroll position).
    if (!staged) SCREENS[name].render();
    syncSegs(target);
    slideView(target, from < 0 || to < 0 ? 0 : Math.sign(to - from), !first && sameView, start);
  });
  if (!valid()) return;
  onboarding.routed();
  // Moving to another tab of the same view keeps focus on the tab strip; moving to another view puts it on the page title.
  if (!first) {
    const tabFocus = sameView && r.tab ? $(`#vt-${r.view}-${r.tab}`, $(`[data-view="${name}"]`)) : null;
    (tabFocus || $(`[data-view="${name}"] #h-${name}`))?.focus({ preventScroll: true });
  }
}
export const view = () => currentView;
export const panel = () => current;

/* ---------- status pill ---------- */
/** " · GPU memory 3.2 GB · 126 tok/s" while generating, else empty. The speed is the engine's own, or the last finished answer's. */
function liveText() {
  const m = S.mon.model;
  if (m?.state !== 'generating') return '';
  const g = S.mon.sample?.gpus?.[0];
  const sp = hub.liveTps(m);
  const parts = [];
  if (g?.vram_used_mib != null) parts.push(th('app.gpu_memory_gb', { vram_used_mib: raw((g.vram_used_mib / 1024).toFixed(1)) }));
  if (sp != null) parts.push(`${fmtTps(sp)} tok/s`);
  return parts.length ? ` · ${parts.join(' · ')}` : '';
}

function renderStatus() {
  const i = S.instance;
  const dot = { running: 'running', starting: 'starting', stopping: 'stopping', error: 'error' }[i.state] || 'stopped';
  const txt = i.state === 'running' ? t('app.running', { name: i.name, port: i.port })
    : i.state === 'starting' ? t('app.starting', { name: i.name })
    : i.state === 'stopping' ? t('common.stopping')
    : i.state === 'error' ? t('app.failed_to_start', { name: i.name })
    : t('common.no_model_is_running');
  const pill = $('#status-pill');
  const before = $('#status-dot').dataset.s !== dot && pillStart(pill);
  $('#status-dot').dataset.s = dot;
  const gateway = !S.gateway ? t('shell.connecting') : S.gateway.listening ? t('app.service_connected') : t('app.service_not_connected');
  const status = `${gateway} · ${txt}`;
  const label = $('#status-text');
  if (label.textContent !== status) label.textContent = status;
  pill.title = [status, i.file, t('shell.open_monitor')].filter(Boolean).join(' · ');
  // While a model is generating, the pill also carries the live numbers and links to the monitor page.
  const live = liveText();
  const lv = $('#status-live');
  if (lv && lv.textContent !== live) { lv.textContent = live; lv.hidden = !live; }
  $('#mock-chip').hidden = !S.gateway?.mock;
  renderUpdateBadge();
  renderDownloadEntry();
  if (before) settlePill(pill, before);
}

/* ---------- downloads entry (issue #235 v1) ----------
// The top bar's persistent `Downloads` entry: always there, never a percent pill that only appears while something
// downloads. It carries the number of tasks still going and one aggregate bar over the totals the backend really
// reported (no total, no bar). The pure mapping is js/downloadbadge.js `downloadEntryView`; the page behind the entry is
// js/screens/downloads.js. */
function renderDownloadEntry() {
  const entry = $('#download-entry');
  if (!entry) return;
  const v = downloadEntryView(liveDownloads());
  const count = $('#download-count'), meter = $('#download-meter');
  if (count) {
    count.hidden = v.count === 0;
    if (count.textContent !== String(v.count)) count.textContent = String(v.count);
  }
  if (meter) {
    meter.hidden = v.pct == null;
    meter.style.setProperty('--progress', String(v.pct ?? 0));
  }
  entry.dataset.state = v.state;
  const label = v.count === 0 ? t('shell.open_downloads')
    : v.pct == null ? th('shell.open_downloads_count', { count: raw(v.count) })
    : th('shell.open_downloads_pct', { count: raw(v.count), pct: raw(v.percent) });
  entry.setAttribute('aria-label', label);
  entry.setAttribute('title', label);
}

/* ---------- update badge (issue #79) ----------
// The pill in the top-right and the panel it opens. Both read S.update, the state the Updates card
// already watches, so there is no second check loop here: checking is only ever shown while a check
// the app started is running, and the panel's buttons call the same commands the card calls. The pure
// mapping (which states show the badge, which words, which buttons) is js/updatebadge.js. */
const UPD_NOTES_MAX = 8;
let updNotesOpen = false;

/** The badge itself: hidden unless an update is on its way, worded by the card's own keys. */
function renderUpdateBadge() {
  const btn = $('#update-badge');
  if (!btn) return;
  const v = badgeView(S.update || {});
  btn.hidden = !v.visible;
  if (btn.hidden) return;
  const label = t(v.labelKey);
  if (btn.getAttribute('aria-label') === label) return;
  btn.innerHTML = ico('download', true) + '<span>' + label + '</span>';
  btn.setAttribute('aria-label', label);
  if (!$('#dlg-update')?.open) btn.setAttribute('aria-expanded', 'false');
}

/** The panel body for the current update status: the version, its notes, and the card's buttons. */
function updatePanelHtml() {
  const u = S.update || {};
  const v = badgeView(u);
  const nv = notesView(u, updNotesOpen, UPD_NOTES_MAX);
  const rel = releaseUrl(u);
  const status = v.statusKey ? (Object.keys(v.statusParams || {}).length ? th(v.statusKey, v.statusParams) : t(v.statusKey)) : '';
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-eyebrow">${esc(t('settings.updates'))}</p><h2 class="t-section" id="du-t">${esc(t(v.labelKey || 'settings.updates'))}</h2></div><button class="icon-btn" data-action="dlg-close" data-dlg="dlg-update" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    ${status ? `<div class="notice" data-state="${esc(v.state)}">${ico(v.state === 'error' ? 'warning' : v.installNow || v.state === 'available' ? 'download' : 'info')}<div class="grow"><p class="t-item">${status}</p>${u.message ? `<p class="t-meta">${esc(msgText(u.message))}</p>` : ''}</div></div>` : ''}
    ${v.state === 'downloading' ? `<div class="bar" id="upd-dl-bar2" data-p="${Math.min(1, u.pct || 0).toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(Math.min(1, u.pct || 0) * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('settings.update_download_progress')}"><i></i></div>` : ''}
    ${nv.text ? `<div class="upd-notes" id="upd-notes2"><p class="lbl">${t('settings.whats_new')}</p><p class="t-meta">${notesHtml(nv.text)}</p>${nv.total > UPD_NOTES_MAX ? `<button class="btn btn-ghost sm" data-action="upd2-notes-more" aria-expanded="${nv.open}">${ico('chevron-down', true)}${nv.open ? t('settings.show_less_notes') : t('settings.show_more_notes')}</button>` : ''}</div>` : ''}
    ${u.pending ? `<p class="t-meta">${ico('check', true)}${th('settings.the_downloaded_update_installs_on', { version: u.pending.version })}</p>` : ''}
    ${rel ? `<div class="chips"><button class="btn btn-ghost sm" data-action="upd2-release-notes" data-url="${esc(rel)}">${ico('external', true)}${t('settings.view_release_notes')}</button></div>` : ''}
    <div class="foot">
      <button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-update">${t('common.close')}</button>
      ${v.state === 'available' ? `<button class="btn btn-ghost" data-action="upd2-later">${t('settings.download_install_on_next_start')}</button><button class="btn btn-primary" data-action="upd2-install">${ico('download', true)}${t('settings.update_now_and_restart')}</button>` : ''}
      ${v.state === 'ready' ? `<button class="btn btn-primary" data-action="upd2-install-pending">${ico('restart', true)}${t('settings.install_now_and_restart')}</button>` : ''}
    </div>
  </div>`;
}

function drawUpdatePanel() {
  const dlg = $('#dlg-update');
  if (!dlg) return;
  dlg.innerHTML = updatePanelHtml();
  applyVars(dlg);
}

/** Redraws an open panel once when the state changes shape (and closes it when nothing is on its way). */
function syncUpdatePanel() {
  const dlg = $('#dlg-update');
  if (!dlg?.open) return;
  const st = (S.update || {}).state || 'idle';
  if (!badgeView(S.update || {}).visible && st !== 'error') { closeDlg(dlg); return; }
  drawUpdatePanel();
}

/* ---------- global actions ---------- */
export const ACTIONS = {
  async theme() {
    const next = THEMES[(THEMES.indexOf(S.settings?.theme || 'system') + 1) % 3];
    await setTheme(next, false);
  },
  async 'refresh-all'(el) {
    const i = el.querySelector('svg'); i.classList.add('spin');
    await refresh(['hw', 'instance', 'gateway', 'library', 'engines', 'instances', 'settings']).catch(() => {});
    later(() => { i.classList.remove('spin'); toast(t('app.status_refreshed'), 'refresh'); }, 500);
  },
  'upd-badge'() {
    updNotesOpen = false;
    drawUpdatePanel();
    openDlg($('#dlg-update'));
    $('#update-badge')?.setAttribute('aria-expanded', 'true');
  },
  'upd2-notes-more'() { updNotesOpen = !updNotesOpen; drawUpdatePanel(); },
  async 'upd2-release-notes'(b) { try { await api.openUrl(b.dataset.url); } catch (e) { bad(b, e.message || String(e)); } },
  async 'upd2-install'(b) { try { await api.updateDownload(true); } catch (e) { bad(b, e.message); } },
  async 'upd2-later'(b) { try { await api.updateDownload(false); S.update = await api.updateStatus(); drawUpdatePanel(); } catch (e) { bad(b, e.message); } },
  async 'upd2-install-pending'(b) { try { await api.updateCheck(true); await api.updateDownload(true); } catch (e) { bad(b, e.message); } },
  'dlg-close'(el) { closeDlg(document.getElementById(el.dataset.dlg)); },
  term(el) { showTerm(el.dataset.term); },
  'goto-help'() { closeDlg($('#dlg-term')); go('help'); },
  copy(el) { copyButton(el, el.dataset.copy, el.dataset.done || t('common.copied')); },
  goto(el) { go(el.dataset.to); },
  'open-onboarding'() { onboarding.open(0, true); },
  'resume-onboarding'() { onboarding.open(S.settings?.onboarding?.step || 0, false); },
  'open-settings'() { go('settings'); },
  'big-ok'() { closeDlg($('#dlg-big'), 'ok'); },
  'open-logs'() { go('monitor/logs'); },
  'choose-location'() { go('prepare'); },
  'choose-file'() { go(S.library.length ? 'models/downloaded' : 'models/find'); },
  'choose-model'() { go('models/find'); },
  'choose-engine'() { go('engines'); },
  'open-params'() { const id = params.currentId(); go(id ? 'models/params/' + encodeURIComponent(id) : 'prepare/config'); },
  'open-workspace'() { go('workspace'); },
};

function showTerm(id) {
  const term = TERMS.find((x) => x.id === id);
  if (!term) return;
  $('#term-t').textContent = term.name;
  $('#term-short').textContent = term.short;
  $('#term-long').textContent = term.long;
  openDlg($('#dlg-term'));
}

const registry = [ACTIONS];
for (const s of Object.values(SCREENS)) if (s.actions) registry.push(s.actions);
if (onboarding.actions) registry.push(onboarding.actions);
registry.push(hub.actions);

document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-action]');
  if (!el || el.disabled) return;
  // aria-disabled keeps the button focusable: say no with a shake (the tutorial's own handlers explain why).
  if (el.getAttribute('aria-disabled') === 'true' && !el.dataset.action.startsWith('onb-')) { bad(el); return; }
  // While the tutorial is open its own actions win (it reuses a few names from the screens).
  const order = document.getElementById('onb')?.open && onboarding.actions ? [onboarding.actions, ...registry] : registry;
  for (const r of order) if (r[el.dataset.action]) { r[el.dataset.action](el, e); return; }
});
const fanOutInput = (e) => { for (const s of Object.values(SCREENS)) s.onInput?.(e); onboarding.onInput?.(e); };
// Nothing is committed while an input method is composing (js/compose.js): the half-typed pinyin of a Chinese
// search must not be filtered, replaced or reordered, and the commit waits for compositionend (issue #104 item 1).
watchInput(document, fanOutInput);
document.addEventListener('change', (e) => {
  for (const s of Object.values(SCREENS)) {
    if (s === settings && e.target.closest('[data-view=settings] :is(.seg, .switch)')) followControl(e.target, () => s.onChange(e));
    else s.onChange?.(e);
  }
  onboarding.onChange?.(e);
  hub.onChange(e);
});
document.addEventListener('keydown', (e) => { for (const s of Object.values(SCREENS)) s.onKey?.(e); onboarding.onKey?.(e); });
// A dialog opened with showModal() closes on backdrop click; Esc (cancel) goes the same way, on the entry path.
document.addEventListener('close', (e) => { if (e.target?.id === 'dlg-update') $('#update-badge')?.setAttribute('aria-expanded', 'false'); }, true);
// A dialog that says it is busy (`data-busy="true"`: a run it started is still going) is not dismissed by the backdrop,
// by Escape or by the native cancel: stopping that run is its own explicit button, and a dialog that closed itself
// would hide what the run did. Every other dialog closes as before.
const dismissible = (d) => d instanceof HTMLDialogElement && d.id !== 'onb' && d.dataset?.busy !== 'true';
const busyDialog = (d) => d instanceof HTMLDialogElement && d.dataset?.busy === 'true';
document.addEventListener('click', (e) => { if (dismissible(e.target)) closeDlg(e.target); });
// The native `cancel` (Escape on a modal dialog) is cancelled for a busy dialog too: without `preventDefault` the
// browser's own default closes the dialog, whatever this page says about it.
document.addEventListener('cancel', (e) => {
  if (dismissible(e.target)) { e.preventDefault(); closeDlg(e.target); }
  else if (busyDialog(e.target)) e.preventDefault();
}, true);
// Escape always closes what is open (issue #78): the native `cancel` above is the first line, but a synthetic or
// swallowed one must not leave a modal dialog — and its dim backdrop — up with nothing to close it. The onboarding
// dialog is excluded here too: its own step handling owns Escape (it saves where you stopped). A busy dialog on top
// closes nothing: neither itself nor anything under it.
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  const open = [...document.querySelectorAll('dialog[open]')];
  if (busyDialog(open[open.length - 1])) { e.preventDefault(); return; }
  const d = open.find((x) => dismissible(x));
  if (d) { e.preventDefault(); closeDlg(d); }
}, true);

/* ---------- language ---------- */
/** Words everything that is on screen again: the rail, the static text, the top bar and the panel. */
export async function repaintLanguage() {
  document.title = `${TITLES[currentView] || TITLES.workspace} · Plinth`;
  renderRail();
  $(`[data-nav="${currentView}"]`)?.setAttribute('aria-current', 'page');
  glideRail(false);
  applyStatic();
  paintTheme(S.settings?.theme || 'system');
  renderStatus();
  if (current) await SCREENS[current].render();
  syncSegs($('#main'));
  onboarding.relang?.();
}
/** Settings → Appearance → Language. `value` is system, zh-CN or en. Applies at once; the tray menu follows on the Rust side. */
export async function changeLanguage(value) {
  const s = await api.setSettings({ ui_language: value });
  if (s && typeof s === 'object') S.settings = { ...S.settings, ...s };
  resolve(value, S.settings?.ui_language_effective);
  await repaintLanguage();
}

/* ---------- boot ---------- */
autoPlainBadges();
async function boot() {
  try { await loadCatalogs(); } catch (e) { document.body.textContent = String(e.message || e); return; }
  resolve('system', undefined);
  applyStatic();
  renderRail();
  if (!inTauri) {
    document.body.innerHTML = t('app.plinth_open_this_page_inside');
    return;
  }
  // Start the one-shot capability probe without blocking app initialization.
  void probeReviewCapabilities();
  try { await init(); } catch (e) {
    $('#main').removeAttribute('aria-busy');
    $('#status-text').textContent = t('app.the_backend_isnt_responding', { message: e.message });
    return;
  }
  resolve(S.settings.ui_language, S.settings.ui_language_effective);
  applyUiFont(S.settings?.ui_font);
  applyStatic();
  renderRail();
  setTheme(S.settings.theme || 'system');
  // A final chat delta or an instance notification can rebuild the composer. Keep native
  // composition intact and apply the latest state after watchInput has committed the text.
  let deferredComposer = null;
  document.addEventListener('compositionend', (e) => {
    if (e.target !== deferredComposer) return;
    deferredComposer = null;
    queueMicrotask(() => {
      if (current === 'chat' && e.target.isConnected) chat.render();
    });
  }, true);
  subscribe((what) => {
    // The guide's own save lands with no other store event (js/onboarding.js). Only the Help page shows that progress,
    // and it patches the one button that depends on it: no status, no guide and no other screen is touched.
    if (what === 'guide') { if (current === 'help') SCREENS.help.update?.(what); return; }
    // Live samples come once a second: touch only the text that changed, never rebuild a screen.
    if (what === 'sample' || what === 'mstate' || what === 'mrequest') {
      renderStatus();
      if (current === 'monitor') monitor.update(what);
      else if (current === 'workspace') workspace.updateStrip();
      return;
    }
    renderStatus();
    if (what === 'update') syncUpdatePanel();
    onboarding.update?.(what);
    if (what === 'log' && current !== 'monitor') return;
    if (what === 'chat' && current !== 'chat') return;
    // The glossary has no live data. Background jobs must not replace its search field or FAQ.
    // Chat renders on instance/settings changes and patches its own deltas.
    if (current === 'chat' && !['chat', 'instance', 'refresh'].includes(what)) return;
    if (current === 'chat' && document.activeElement?.id === 'chat-in' && composing(null, document.activeElement) && (what !== 'chat' || !S.chat.busy)) {
      deferredComposer = document.activeElement;
      return;
    }
    SCREENS[current]?.update?.(what);
  });
  // The pill is drawn from the instance and the gateway alone, which are in by now. The library is still being read in the
  // background (issue #137): the screens that show it draw their indexing state until 'library' arrives.
  renderStatus();
  window.addEventListener('hashchange', () => route(false));
  route(true);
  if (!q.has('noonb') && !q.has('onb')) onboarding.startFresh();
  const od = q.get('onb'); if (od !== null) onboarding.open(+od, true);
  if (q.has('dev')) window.__plinth = { S, go, onboarding, api };
}
window.__plinth = { S, go, onboarding, api, show: () => current };
boot();

