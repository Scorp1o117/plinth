// Settings: updates, start-up behaviour, network, disk and cache cleanup, diagnostics, chat-app snippets, experiments.
import { $, esc, ico, toast, bad, fmtGb, hint, copyButton, infoDialog, closeDlg, importBar, applyVars, patchBar, patchText, bytesExact, later, confirmDialog, driveLetter, gatewayBase, go } from '../util.js';
import { S, refresh, notify, refreshRemote } from '../store.js';
import { api, listen } from '../api.js';
import { H, loadAuto, setAuto, AUTO_NOTE } from '../hub.js';
import { t, th, ta, lz, raw, msgText, getLang, fmtDateTime } from '../i18n.js';
import { engUpdCard, engUpdActions, paintEngUpd } from '../engupd.js';
import { updateAddressField } from '../updatesrc.js';
import { notesHtml, notesView, releaseUrl } from '../updatenotes.js';
import { linuxView } from '../linuxupdate.js';
import { cliPathState } from '../clipath.js';
import { NET, diagnose, sourcesHtml, summaryLines, suggestionHtml, nextHtml, linkText, suggestion, sourceWord, patchOf, markApplied } from '../netdiag.js';
import { addExternalService, describeService, removeExternalService } from '../service-discovery.mjs';

import { actions as byokActions } from './byok.js';
import { projectInfo } from './feedback.js';
import { canForget } from '../datadir.js';
import { speechHostOptions } from '../audio-host-options.js';
import { applyUiFont, composeFontStacks, fontInputState, normalizeUiFont } from '../font.js';

const el = () => $('[data-view=settings]');
const T = { guide: 'cherry', scan: null, scanning: false, cleaning: false, cleaned: null, diag: null, busyDiag: false, checking: false, legacyBusy: false, fw: undefined, show: { access: false, management: false }, busy: null, extBusy: false, extDraft: null, remoteErr: null, tokShow: false, tokEdit: false, tokDraft: '', msTokShow: false, msTokEdit: false, msTokDraft: '', customRole: null, customShow: false, customDraft: '', notesOpen: false, audioHosts: undefined, audioHostsLoading: false, audioHostOps: new Map(), audioStopErrors: new Map(), audioHostError: null, fontDraft: null, fontBusy: false, fontError: null };
// Settings → Storage (issue #125): the two choices for a new root, the plan of a move, and the move running now.
const MOVE = { target: null, plan: null, busy: false, err: null, errCode: null, run: null, adding: false };
// The folder a "remove from the list" dialog is about (issue #292). Taking a folder out of the list never touches it.
const FORGET = { path: null };

/** The active root as the backend reports it, or the effective path when no known row matches it yet. */
const activeRoot = () => (S.settings?.library_roots_info || []).find((r) => r.active) || null;
const activePath = () => { const r = activeRoot(); return r?.resolved || r?.path || S.settings?.library_root || ''; };
/** One folder, however it is spelled for display (trailing separators, Windows case). */
const samePath = (a, b) => {
  const k = (p) => String(p || '').trim().replace(/[\\/]+$/, '').replaceAll('/', '\\').toLowerCase();
  return k(a) === k(b);
};

// the update card shows this many lines of the release notes before it offers to expand them
const NOTES_MAX = 8;

// The saved sources are objects (`{label, manifest, package_base}`); the card edits the manifest URLs, one per line.
const sourceLines = (v) => (Array.isArray(v) ? v.map((x) => (typeof x === 'string' ? x : x && x.manifest ? x.manifest : '')).filter(Boolean).join('\n') : '');

const sw = (key, label, on, note = '') => `<label class="switch"><input type="checkbox" data-s="${key}" ${on ? 'checked' : ''}><span class="track"></span><span>${label}${note ? `<span class="hint"> ${note}</span>` : ''}</span></label>`;

const UPD = {
  idle: lz('settings.not_checked_yet'),
  checking: lz('settings.checking'),
  none: lz('settings.youre_on_the_latest_version'),
  no_source: lz('settings.no_update_source'),
  available: lz('common.new_version_available'),
  downloading: lz('settings.downloading_and_verifying'),
  ready: lz('settings.downloaded_and_signature_verified_it'),
  installing: lz('settings.installing_plinth_will_reopen'),
  error: lz('settings.failed'),
};

/** "Found an earlier version of Plinth" banner; used here and on the workspace. */
export function legacyBanner() {
  const n = S.legacy;
  if (!n?.show) return '';
  const todo = n.folders.filter((f) => !f.imported);
  return `<section class="card legacy" aria-labelledby="h-legacy">
    <header><h2 class="t-card" id="h-legacy">${t('settings.found_an_earlier_version_of')}</h2><span class="badge sand">${t('settings.asked_only_this_once')}</span></header>
    <p class="t-meta">${th('settings.found_model_folders_used_by', { dir: n.dir, note: msgText(n.note) })}</p>
    <ul class="items">${n.folders.map((f) => `<li>${ico('folder', true)}<span class="grow"><span class="t-item">${esc(f.name)}</span><span class="t-meta mono">${esc(f.path)}</span></span><span class="badge mist">${f.imported ? t('settings.added') : t('settings.other', { files: f.files, e9: fmtGb(f.bytes / 1e9) })}</span></li>`).join('')}</ul>
    ${S.importing ? importBar(S.importing) : ''}
    <div class="chips"><button class="btn btn-primary sm" data-action="legacy-import" ${T.legacyBusy || !todo.length ? 'aria-disabled="true"' : ''}>${ico('link', true)}${t('settings.add_to_library_no_copy')}</button><button class="btn btn-ghost sm" data-action="legacy-dismiss">${t('settings.no_thanks')}</button></div>
  </section>`;
}

/**
 * The Linux card (0.1.7) replaces the one below on an AppImage or a dpkg install: those two packages move through their
 * own flow in src/real/linuxupd.rs, and the words are the linux.* keys, so this card never borrows the Windows card's
 * promises (a signature check, an installer that runs at the next start). A dev build keeps the Windows-style card.
 */
function linuxUpdateCard(v) {
  const st = v.state;
  const s = S.settings || {};
  const src = updateAddressField(s.update_endpoint, S.linux, t('settings.update_address_placeholder'));
  const fail = st === 'error' || st === 'refused';
  const ok = st === 'up_to_date' || st === 'ready' || st === 'downloaded';
  const meta = [v.size ? bytesExact(v.size) : '', v.file].filter(Boolean).join(' · ');
  return `<section class="card" id="sec-update" aria-labelledby="h-upd">
    <header><h2 class="t-card" id="h-upd">Plinth</h2><span class="badge mist">${t('settings.current')} ${esc(v.current)}</span></header>
    <p class="t-meta">${ico('info', true)}${th('settings.linux_package_line', { kind: t(v.kindKey) })}</p>
    <div class="notice" id="lin-state" data-state="${esc(st)}">${ico(fail ? 'warning' : ok ? 'check' : 'info')}<div class="grow"><p class="t-item">${th(v.stateKey, v.stateParams)}</p>${v.detail ? `<p class="t-meta">${esc(v.detail)}</p>` : ''}</div></div>
    ${st === 'downloading' ? `<div class="bar" id="lin-dl-bar" data-p="${v.pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(v.pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('settings.update_download_progress')}"><i></i></div>` : ''}
    ${meta ? `<p class="t-meta mono">${esc(meta)}</p>` : ''}
    ${v.sha256 ? `<p class="t-meta">${t('settings.linux_sha256')} <code class="mono" title="${esc(v.sha256)}">${esc(v.sha256)}</code></p>` : ''}
    <p class="t-meta">${ico('info', true)}${t(v.integrityKey)}</p>
    ${v.notes ? `<div class="upd-notes"><p class="lbl">${t('settings.whats_new')}</p><p class="t-meta">${notesHtml(v.notes)}</p></div>` : ''}
    ${v.command ? `<div class="field"><span class="lbl">${t('settings.linux_run_command')}</span><pre class="code" tabindex="0">${esc(v.command)}</pre><div class="chips"><button class="btn btn-outline sm" data-action="copy" data-copy="${esc(v.command)}">${ico('copy', true)}<span>${t('act.copy_command')}</span></button><button class="btn btn-ghost sm" data-action="linux-upd-folder">${ico('folder', true)}${t('act.open_downloads')}</button></div><p class="t-meta mono">${esc(v.folder)}</p></div>
      <p class="t-meta">${ico('info', true)}${t(v.elevationKey)}</p>` : ''}
    ${v.oldName ? `<p class="t-meta">${ico('check', true)}${th('settings.linux_old_kept', { name: v.oldName })}</p>` : ''}
    <div class="field"><span class="lbl">${t('settings.update_mode')}</span><div class="seg" role="radiogroup" aria-label="${ta('settings.update_mode')}">${[['auto', t('settings.linux_mode_auto')], ['remind', t('settings.linux_mode_remind')]].map(([k, l]) => `<label><input type="radio" name="update_mode" value="${k}" ${(s.update_mode || 'auto') === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div></div>
    <div class="field"><label for="s-lin-upd-ep">${t('settings.update_address')} <span class="hint">${t('settings.every_update_package_must_pass')}</span></label><input class="input mono" id="s-lin-upd-ep" data-s="update_endpoint" value="${esc(src.value)}" placeholder="${esc(src.placeholder)}" spellcheck="false" autocomplete="off">${src.fromBuild ? `<span class="hint">${t('settings.update_address_from_build')}</span>` : ''}</div>
    <div class="field"><label for="s-lin-upd-src">${t('settings.update_sources')}</label><textarea class="input mono" id="s-lin-upd-src" rows="2" data-s="update_sources" spellcheck="false" placeholder="https://mirror.example/plinth/latest.json">${esc(sourceLines(s.update_sources))}</textarea><span class="hint">${t('settings.update_sources_hint')}</span></div>
    <div class="field"><label for="s-lin-upd-mirror">${t('settings.update_package_mirror')}</label><input class="input mono" id="s-lin-upd-mirror" data-s="update_package_base" value="${esc(s.update_package_base || '')}" placeholder="https://gh-proxy.com" spellcheck="false" autocomplete="off"><span class="hint">${t('settings.update_package_mirror_hint')}</span></div>
    <div class="chips">
      <button class="btn btn-outline sm" data-action="linux-upd-check" ${v.show.check ? '' : 'aria-disabled="true"'}>${ico('refresh', true)}${t('settings.check_for_updates')}</button>
      ${v.show.download ? `<button class="btn btn-primary sm" data-action="linux-upd-download">${ico('download', true)}${t('act.download_update')}</button>` : ''}
      ${v.show.relaunch ? `<button class="btn btn-primary sm" data-action="linux-upd-relaunch">${ico('restart', true)}${t('act.restart_plinth')}</button>` : ''}
      ${v.show.folder && !v.command ? `<button class="btn btn-ghost sm" data-action="linux-upd-folder">${ico('folder', true)}${t('act.open_downloads')}</button>` : ''}
      ${v.releaseUrl ? `<button class="btn btn-ghost sm" data-action="upd-release-notes" data-url="${esc(v.releaseUrl)}">${ico('external', true)}${t('settings.view_release_notes')}</button>` : ''}
    </div>
  </section>`;
}

function updateCard() {
  const lin = linuxView(S.linux);
  if (lin.visible) return linuxUpdateCard(lin);
  const u = S.update || { state: 'idle' }, s = S.settings || {};
  const st = u.state || 'idle';
  const pct = Math.min(1, u.pct || 0);
  const src = updateAddressField(s.update_endpoint, u, t('settings.update_address_placeholder'));
  const status = u.version && ['available', 'downloading', 'ready', 'installing'].includes(st) ? th('settings.new_version', { version: u.version }) : esc(UPD[st] || st);
  // What changed in the new version: the manifest notes when they say something, else the ones kept with the package.
  const nv = notesView(u, T.notesOpen, NOTES_MAX);
  const rel = releaseUrl(u);
  return `<section class="card" id="sec-update" aria-labelledby="h-upd">
    <header><h2 class="t-card" id="h-upd">Plinth</h2><span class="badge mist">${t('settings.current')} ${esc(u.current || s.version || '')}</span></header>
    <div class="notice" id="upd-state" data-state="${esc(st)}">${ico(st === 'error' ? 'warning' : st === 'available' || st === 'ready' ? 'download' : 'info')}<div class="grow"><p class="t-item">${status}</p>${u.message ? `<p class="t-meta">${esc(msgText(u.message))}</p>` : ''}</div></div>
    ${nv.text ? `<div class="upd-notes" id="upd-notes"><p class="lbl">${t('settings.whats_new')}</p><p class="t-meta">${notesHtml(nv.text)}</p>${nv.total > NOTES_MAX ? `<button class="btn btn-ghost sm" data-action="upd-notes-more" aria-expanded="${nv.open}">${ico('chevron-down', true)}${nv.open ? t('settings.show_less_notes') : t('settings.show_more_notes')}</button>` : ''}</div>` : ''}
    ${st === 'downloading' ? `<div class="bar" id="upd-dl-bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('settings.update_download_progress')}"><i></i></div>` : ''}
    ${u.pending ? `<p class="t-meta">${ico('check', true)}${th('settings.the_downloaded_update_installs_on', { version: u.pending.version })}</p>` : ''}
    ${rel ? `<div class="chips"><button class="btn btn-ghost sm" data-action="upd-release-notes" data-url="${esc(rel)}">${ico('external', true)}${t('settings.view_release_notes')}</button></div>` : ''}
    ${u.key_configured === false ? `<div class="notice">${ico('warning')}<span>${t('settings.this_build_doesnt_contain_the')}</span></div>` : ''}
    <div class="field"><span class="lbl">${t('settings.update_mode')}</span><div class="seg" role="radiogroup" aria-label="${ta('settings.update_mode')}">${[['auto', t('settings.download_automatically_install_on_next')], ['remind', t('settings.notify_only')]].map(([k, l]) => `<label><input type="radio" name="update_mode" value="${k}" ${(s.update_mode || 'auto') === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div></div>
    <details id="settings-sources"><summary>${t('settings.update_sources')}</summary><div class="stack-sm">
    <div class="field"><label for="s-upd-ep">${t('settings.update_address')} <span class="hint">${t('settings.every_update_package_must_pass')}</span></label><input class="input mono" id="s-upd-ep" data-s="update_endpoint" value="${esc(src.value)}" placeholder="${esc(src.placeholder)}" spellcheck="false" autocomplete="off">${src.fromBuild ? `<span class="hint">${t('settings.update_address_from_build')}</span>` : ''}</div>
    <div class="field"><label for="s-upd-src">${t('settings.update_sources')}</label><textarea class="input mono" id="s-upd-src" rows="2" data-s="update_sources" spellcheck="false" placeholder="https://mirror.example/plinth/latest.json">${esc(sourceLines(s.update_sources))}</textarea><span class="hint">${t('settings.update_sources_hint')}</span></div>
    <div class="field"><label for="s-upd-mirror">${t('settings.update_package_mirror')}</label><input class="input mono" id="s-upd-mirror" data-s="update_package_base" value="${esc(s.update_package_base || '')}" placeholder="https://gh-proxy.com" spellcheck="false" autocomplete="off"><span class="hint">${t('settings.update_package_mirror_hint')}</span></div>
    </div></details>
    <div class="chips">
      <button class="btn btn-outline sm" data-action="upd-check" ${st === 'checking' || T.checking ? 'aria-disabled="true"' : ''}>${ico('refresh', true)}${t('settings.check_for_updates')}</button>
      ${st === 'available' ? `<button class="btn btn-primary sm" data-action="upd-install">${ico('download', true)}${t('settings.update_now_and_restart')}</button><button class="btn btn-ghost sm" data-action="upd-later">${t('settings.download_install_on_next_start')}</button>` : ''}
      ${st === 'ready' ? `<button class="btn btn-primary sm" data-action="upd-install-pending">${ico('restart', true)}${t('settings.install_now_and_restart')}</button>` : ''}
    </div>
  </section>`;
}


function audioHostRouteBlock(kind, status, candidates) {
  const ready = status?.ready === true && status?.configured === true;
  const engines = Array.isArray(candidates?.engines) ? candidates.engines : [];
  const models = Array.isArray(candidates?.[kind]) ? candidates[kind] : [];
  const heading = t(kind === 'transcriptions' ? 'audio.host_kind_transcription' : 'audio.host_kind_speech');
  const operation = T.audioHostOps.get(kind);
  const starting = operation?.starting === true;
  const managed = status?.managed === true;
  const error = managed && T.audioStopErrors.get(kind);
  const state = ready ? 'ready' : starting ? 'starting' : managed ? status.state : 'unconfigured';
  const label = starting ? t('audio.host_starting') : state === 'offline' ? t('audio.host_offline')
    : managed ? t('audio.host_pending') : t('audio.host_status_unconfigured');
  const pill = ready
    ? `<span class="badge sage plain">${ico('check', true)}${t('audio.host_status_ready')}</span>`
    : `<span class="badge sand">${ico('info', true)}${label}</span>`;
  if (ready || managed || starting) {
    return `<div class="stack-sm" data-audio-host-row="${esc(kind)}" data-audio-host-state="${esc(state)}">
      <p class="t-item">${esc(heading)} ${pill}</p>
      ${ready ? `<p class="t-meta">${t('audio.host_ready_detail')}</p>` : ''}
      ${managed && !ready ? `<p class="t-meta">${t('audio.host_stop_help')}</p>` : ''}
      ${error ? `<p class="t-meta" role="alert">${esc(error)}</p>` : ''}
      ${managed || starting ? `<div class="chips"><button class="btn btn-outline sm" type="button" data-action="audio-host-stop" data-kind="${esc(kind)}" ${operation?.stopping ? 'aria-disabled="true"' : ''}>${ico('stop', true)}${error ? t('audio.host_retry_stop') : t('audio.host_stop')}</button></div>` : ''}
    </div>`;
  }
  const chooser = engines.length && models.length
    ? `<div class="field"><label for="audio-host-engine-${esc(kind)}">${t('audio.host_engine')}</label><select class="input" id="audio-host-engine-${esc(kind)}" data-audio-host-engine="${esc(kind)}">${engines.map((e) => `<option value="${esc(e.id)}">${esc(e.label)}</option>`).join('')}</select></div>
      <div class="field"><label for="audio-host-model-${esc(kind)}">${t('audio.host_model')}</label><select class="input" id="audio-host-model-${esc(kind)}" data-audio-host-model="${esc(kind)}">${models.map((m) => `<option value="${esc(m.id)}">${esc(m.label)}</option>`).join('')}</select></div>
      ${kind === 'speech' ? `<div class="field"><label for="audio-host-voice">${t('audio.host_voice')}</label><input class="input" id="audio-host-voice" type="text" autocomplete="off" spellcheck="false" aria-describedby="audio-host-voice-help"></div>
      <div class="field"><label for="audio-host-sid">${t('audio.host_sid')}</label><input class="input" id="audio-host-sid" type="text" inputmode="numeric" autocomplete="off" aria-describedby="audio-host-voice-help"></div>
      <p class="t-meta" id="audio-host-voice-help">${t('audio.host_voice_help')}</p>` : ''}
      <div class="chips"><button class="btn btn-outline sm" type="button" data-action="audio-host-start" data-kind="${esc(kind)}" ${operation ? 'aria-disabled="true"' : ''}>${ico('start', true)}${t('audio.host_apply')}</button></div>`
    : `<p class="t-meta" data-audio-host-empty="${esc(kind)}">${t('audio.host_no_candidates')}</p>`;
  return `<div class="stack-sm" data-audio-host-row="${esc(kind)}" data-audio-host-state="unconfigured">
    <p class="t-item">${esc(heading)} ${pill}</p>
    ${chooser}
    <p class="t-meta">${t('audio.host_unconfigured_guide')}</p>
  </div>`;
}

function audioEntryCard() {
  const view = T.audioHosts;
  const ready = view?.transcriptions?.ready === true || view?.speech?.ready === true;
  const managed = view?.transcriptions?.managed || view?.speech?.managed;
  const inactive = managed ? (view.listening ? t('audio.host_pending') : t('audio.host_offline')) : t('audio.host_status_unconfigured');
  const badge = ready
    ? `<span class="badge sage plain">${ico('check', true)}${t('audio.host_status_ready')}</span>`
    : `<span class="badge mist">${ico('pulse', true)}${inactive}</span>`;
  const body = !view
    ? `<p class="t-meta" role="status">${esc(T.audioHostsLoading ? t('common.reading') : t('audio.entry_note'))}</p>`
    : `${audioHostRouteBlock('transcriptions', view.transcriptions, view.candidates)}
       ${audioHostRouteBlock('speech', view.speech, view.candidates)}
       <p class="t-meta">${t('audio.host_ready_detail')}</p>`;
  return `<section class="card" id="sec-audio-entry" aria-labelledby="h-audio-entry">
    <header><h2 class="t-card" id="h-audio-entry">${t('audio.entry_title')}</h2>${badge}</header>
    <p class="t-meta">${t('audio.entry_note')}</p>
    <div class="stack-sm">${body}
      ${T.audioHostError ? `<div class="notice caution" role="alert">${ico('warning')}<div class="grow"><p class="t-meta">${esc(T.audioHostError)}</p></div></div>` : ''}
      <div class="chips"><button class="btn btn-outline sm" type="button" data-action="audio-host-refresh">${ico('refresh', true)}${t('audio.host_refresh')}</button><button class="btn btn-outline sm" type="button" data-action="open-audio">${ico('start', true)}${t('audio.entry_open')}</button></div>
    </div>
  </section>`;
}

function startupCard() {
  const s = S.settings || {};
  return `<section class="card" aria-labelledby="h-start">
    <header><h2 class="t-card" id="h-start">${t('settings.startup_and_tray')}</h2></header>
    <div class="stack-sm">
      ${sw('autostart', t('settings.start_plinth_when_windows_starts'), s.autostart, t('settings.tray_only_no_window'))}
      ${sw('auto_load_last', t('settings.load_the_last_model_after'), s.auto_load_last, t('settings.only_loaded_when_its_files'))}
      ${sw('close_to_tray', t('settings.keep_running_in_the_tray'), s.close_to_tray !== false, t('settings.if_off_closing_the_window'))}
      ${sw('notifications', t('settings.system_notifications'), s.notifications !== false, t('settings.download_finished_model_ready_errors'))}
      ${sw('hf_update_check', t('settings.tell_me_when_a_downloaded'), s.hf_update_check !== false)}
    </div>
  </section>`;
}

function cliCard() {
  const c = T.cli;
  if (!c) return ''; // not loaded yet, or a build without the command-line commands (the demo backend): no card
  const st = cliPathState(c);
  const line = st.lineHasPath ? th(st.lineKey, { path: c.path }) : t(st.lineKey);
  // inside an AppImage there is no switch: the copy the app found lives on a mount that is gone when the app exits
  const found = st.installed
    ? `<p class="t-meta">${t('settings.cli_intro')}</p>
    <div class="api-pill">${ico('terminal')}<div class="grow"><span class="t-meta">${t('settings.cli_location')}</span><code id="cli-path">${esc(c.path)}</code></div><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(c.path)}">${ico('copy', true)}<span>${t('common.copy')}</span></button></div>
    ${st.switchShown ? `<label class="switch"><input type="checkbox" data-cli="path" ${c.on_path ? 'checked' : ''}><span class="track"></span><span>${t('settings.cli_add_to_path')}<span class="hint"> ${t('settings.cli_add_to_path_hint')}</span></span></label>` : ''}`
    : '';
  const body = `${found}<p class="t-meta">${line}</p>`;
  return `<section class="card" id="sec-cli" aria-labelledby="h-cli">
    <header><h2 class="t-card" id="h-cli">${t('settings.cli_title')}</h2></header>
    <div class="stack-sm">${body}</div>
  </section>`;
}
async function loadCli() {
  T.cli = null;
  try { T.cli = await api.cliInfo(); } catch { T.cli = null; }
  if (T.cli && el()?.offsetParent !== null) render();
}
async function loadAudioHosts(force = false) {
  if (!force && T.audioHosts !== undefined) return;
  if (T.audioHostsLoading && !force) return;
  const load = {};
  T.audioHostsLoading = load;
  try {
    const hosts = await api.audioHosts();
    if (T.audioHostsLoading !== load) return;
    T.audioHosts = hosts; T.audioHostError = null;
    for (const kind of T.audioStopErrors.keys()) {
      if (!hosts?.[kind]?.managed) T.audioStopErrors.delete(kind);
    }
  } catch (e) {
    if (T.audioHostsLoading !== load) return;
    T.audioHosts = null; T.audioHostError = e.message || String(e);
  }
  T.audioHostsLoading = false;
  if (el()?.offsetParent !== null) render();
}
async function cliPathChange(box) {
  box.disabled = true;
  try { T.cli = await api.cliSetPath(box.checked); toast(box.checked ? t('settings.cli_added') : t('settings.cli_removed')); }
  catch (e) { toast(e.message, 'error'); T.cli = await api.cliInfo().catch(() => T.cli); }
  render();
}

/* Downloads at once and range requests per file (the CLI's --concurrency reads them too). Empty means the default
   (2 files, 4 requests); the numbers are checked here so a typo does not reach settings.json. */
const DL_MAX = { parallel_files: 16, range_requests: 32 };
async function downloadChange(box) {
  const k = box.dataset.dl;
  const v = box.value.trim();
  const n = Number(v);
  if (v && !(Number.isInteger(n) && n >= 1 && n <= DL_MAX[k])) return bad(box, th('settings.the_number_must_be_between', { max: DL_MAX[k] }));
  try {
    S.settings = await api.setSettings({ downloads: { ...(S.settings?.downloads || {}), [k]: v ? n : null } });
    toast(t('settings.settings_saved'));
  } catch (e) {
    toast(e.message, 'error');
    S.settings = await api.settings().catch(() => S.settings);
  }
}

/* The network check (0.1.8): what each source answered, the order the check would use, and the manual priority below
   it. The check writes nothing; only the "use this order" button does, through the ordinary settings patch. */
function netCheckBlock() {
  const rep = NET.report;
  const lines = summaryLines(rep);
  const at = rep ? fmtDateTime(rep.checked_at_ms) : '';
  return `<div class="stack-sm">
    <p class="hint">${t('netdiag.intro')}</p>
    <div class="chips"><button class="btn btn-outline sm" data-action="netdiag-run" ${NET.busy ? 'aria-disabled="true"' : ''}>${ico(NET.busy ? 'loader' : 'refresh', true)}${t(NET.busy ? 'netdiag.running' : 'netdiag.run')}</button>
      ${at ? `<span class="t-meta mono">${esc(t('netdiag.checked_at', { time: at }))}</span>` : ''}</div>
    ${NET.error ? `<p class="t-meta" data-netdiag-error="1">${ico('warning', true)} ${esc(NET.error)}</p>` : ''}
    ${lines.length ? `<ul class="plain-list" id="netdiag-summary">${lines.map((l) => `<li>${esc(l)}</li>`).join('')}</ul>` : ''}
    ${sourcesHtml(rep)}
    ${suggestionHtml(rep)}
    ${nextHtml(rep)}
  </div>`;
}

/* The network check is its own card (0.1.8): an action with a result is not a field, and the network card next to it is
   the manual override. */
function netCheckCard() {
  return `<section class="card" id="sec-netdiag" aria-labelledby="h-netdiag">
    <header><h2 class="t-card" id="h-netdiag">${ico('globe', true)} ${t('netdiag.title')}</h2></header>
    ${netCheckBlock()}
  </section>`;
}

/** Where the order came from, in the store's own words: default, a suggestion applied, or a hand edit. */
const sourceLine = () => `<p class="t-meta" id="net-source-line">${th('settings.source_order_from', { source: raw(esc(t(`settings.network_source.${sourceWord()}`))) })}</p>`;

function networkCard() {
  const s = S.settings || {};
  const order = s.source_order || 'huggingface_only';
  const plan = Array.isArray(s.source_plan) ? s.source_plan : [];
  const firstLabel = plan.length
      ? (plan[0].kind === 'modelscope' ? t('prepare.source_modelscope') : t('prepare.source_huggingface'))
      : t('prepare.source_huggingface');
  return `<section class="card" aria-labelledby="h-net">
    <header><h2 class="t-card" id="h-net">${t('settings.network')}</h2></header>
    <div class="stack-sm">
      <div class="stack-sm" id="net-manual">
      <div class="field"><span class="lbl">${t('settings.download_source_order')}</span><div class="seg" role="radiogroup" aria-label="${ta('settings.download_source_order')}">${[['huggingface_only', t('settings.source_hf_only')], ['huggingface_first', t('settings.source_hf_first')], ['modelscope_first', t('settings.source_ms_first')], ['modelscope_only', t('settings.source_ms_only')]].map(([k, l]) => `<label><input type="radio" name="source_order" value="${k}" ${order === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div><span class="hint">${t('settings.source_order_hint')}</span></div>
      <p class="t-meta">${th('settings.current_source_order_line', { source: raw(esc(firstLabel)), endpoint: raw(esc(plan[0]?.endpoint || '')) })}</p>
      ${sourceLine()}
      <label class="switch"><input type="checkbox" id="s-smart-source" data-s="smart_source" ${s.smart_source ? 'checked' : ''} aria-describedby="smart-source-hint"><span class="track"></span><span>${t('smart_source.enable')}</span></label>
      <p class="t-meta" id="smart-source-hint">${t('smart_source.hint')}</p>
      <div class="field"><label for="s-ep">${t('settings.download_sources_tried_in_order')}${hint('mirror', '?')}</label><textarea class="input mono" id="s-ep" rows="2" data-s="endpoints" spellcheck="false">${esc((s.endpoints || []).join('\n'))}</textarea><span class="hint">${t('settings.one_per_line_if_the')}</span></div>
      <div class="field"><label for="s-msep">${t('settings.modelscope_sources')}${hint('mirror', '?')}</label><textarea class="input mono" id="s-msep" rows="1" data-s="modelscope_endpoints" spellcheck="false" placeholder="https://modelscope.cn">${esc((s.modelscope_endpoints || []).join('\n'))}</textarea><span class="hint">${t('settings.modelscope_sources_hint')}</span></div>
      <div class="field"><label for="s-mirrors">${t('settings.github_mirrors')}${hint('mirror', '?')}</label><textarea class="input mono" id="s-mirrors" rows="2" data-s="github_mirrors" spellcheck="false" placeholder="https://gh-proxy.com">${esc((s.github_mirrors || []).join('\n'))}</textarea><span class="hint">${t('settings.github_mirrors_hint')}</span></div>
      </div>
      <p class="t-meta" id="s-dl-note">${t('settings.a_mirror_first_then_import')}</p>
      <div class="field"><label for="s-proxy">${t('settings.network_proxy')} <span class="hint">${t('settings.optional_downloads_and_update_checks')}</span></label><input class="input mono" id="s-proxy" data-s="proxy" value="${esc(s.proxy || '')}" placeholder="http://127.0.0.1:7890" autocomplete="off"><span class="hint">${t('settings.proxy_format_hint')} <code>http://127.0.0.1:7890</code></span></div>
      ${tokenField()}
      ${msTokenField()}
      <div class="field"><label for="s-limit">${t('settings.download_speed_limit')}</label><input class="input" id="s-limit" disabled value="${ta('settings.not_supported_yet')}"><span class="hint">${t('settings.the_download_engine_has_no')}</span></div>
      <div class="field"><label for="s-par">${t('settings.downloads_at_once')}</label><input class="input mono" id="s-par" type="number" min="1" max="16" data-dl="parallel_files" value="${s.downloads?.parallel_files ?? ''}" placeholder="2"><span class="hint">${t('settings.downloads_at_once_hint')}</span></div>
      <div class="field"><label for="s-rng">${t('settings.requests_per_file')}</label><input class="input mono" id="s-rng" type="number" min="1" max="32" data-dl="range_requests" value="${s.downloads?.range_requests ?? ''}" placeholder="4"><span class="hint">${t('settings.requests_per_file_hint')}</span></div>
      <div class="field"><label for="s-port">${t('settings.unified_api_port')}</label><input class="input mono" id="s-port" type="number" min="1024" max="65535" data-s="gateway_port" value="${s.gateway_port || 17870}"><span class="hint">${t('settings.if_you_change_it_update')}</span></div>
      <label class="switch"><input type="checkbox" id="s-api-thinking" data-api="thinking_off_by_default" ${s.api?.thinking_off_by_default ? 'checked' : ''}><span class="track"></span><span>${t('settings.api_no_thinking')}<span class="hint"> ${t('settings.api_no_thinking_hint')}</span></span></label>
    </div>
  </section>`;
}

/* ---------- Hugging Face access token (for gated or private models) ----------
   The backend never sends the token back: settings_get only says whether one is saved (`token_set`). So a saved token is shown
   as dots with Replace and Clear; the eye shows and hides what is being typed before it is saved. */
const TOKEN_URL = 'https://huggingface.co/settings/tokens';
function tokenField() {
  const set = !!S.settings?.token_set, editing = T.tokEdit || !set;
  const hintTxt = t('settings.create_a_token_at_huggingface');
  const link = `<button class="btn btn-ghost sm" data-action="tok-open">${ico('external', true)}${t('settings.open_the_token_page')}</button>`;
  if (!editing) {
    return `<div class="field key-field" id="f-hf-token"><span class="lbl">${t('settings.hugging_face_access_token')} <span class="hint">${t('settings.optional_only_needed_for_gated')}</span></span>
      <div class="key-row"><code class="keybox mono" id="s-hf-token-box">${MASK}</code><span class="badge sage plain">${ico('success', true)}${t('common.saved')}</span>
      <button class="btn btn-outline sm" data-action="tok-edit">${ico('refresh', true)}${t('settings.replace')}</button>
      <button class="btn btn-outline sm" data-action="tok-clear">${ico('close', true)}${t('settings.clear')}</button></div>${hintTxt}</div>`;
  }
  return `<div class="field key-field" id="f-hf-token"><label for="s-hf-token">${t('settings.hugging_face_access_token')} <span class="hint">${t('settings.optional_only_needed_for_gated')}</span></label>
    <div class="input-row"><input class="input mono" id="s-hf-token" type="${T.tokShow ? 'text' : 'password'}" value="${esc(T.tokDraft)}" placeholder="hf_…" autocomplete="off" spellcheck="false" autocapitalize="off">
      <button class="icon-btn" data-action="tok-toggle" aria-pressed="${T.tokShow}" aria-label="${ta('settings.token', { tokShow: T.tokShow ? t('settings.hide') : t('settings.show') })}">${ico(T.tokShow ? 'eye-off' : 'eye')}</button></div>
    <div class="chips"><button class="btn btn-primary sm" data-action="tok-save">${ico('save', true)}${t('settings.save_token')}</button>
      ${set ? `<button class="btn btn-ghost sm" data-action="tok-cancel">${t('settings.cancel')}</button>` : link}</div>${hintTxt}</div>`;
}
/* ---------- ModelScope token (issue #80; public files need none) ----------
   Same shape as the Hugging Face token field above, kept apart: the backend never sends it back
   (`modelscope_token_set` only). It is sent only to ModelScope origins — never to Hugging Face. */
const MS_TOKEN_URL = 'https://modelscope.cn/my/myProfile/accessToken';
function msTokenField() {
  const set = !!S.settings?.modelscope_token_set, editing = T.msTokEdit || !set;
  if (!editing) {
    return `<div class="field key-field" id="f-ms-token"><span class="lbl">${t('settings.modelscope_access_token')} <span class="hint">${t('settings.modelscope_token_optional')}</span></span>
      <div class="key-row"><code class="keybox mono" id="s-ms-token-box">${MASK}</code><span class="badge sage plain">${ico('success', true)}${t('common.saved')}</span>
      <button class="btn btn-outline sm" data-action="mstok-edit">${ico('refresh', true)}${t('settings.replace')}</button>
      <button class="btn btn-outline sm" data-action="mstok-clear">${ico('close', true)}${t('settings.clear')}</button></div><span class="hint">${t('settings.modelscope_token_hint')}</span></div>`;
  }
  return `<div class="field key-field" id="f-ms-token"><label for="s-ms-token">${t('settings.modelscope_access_token')} <span class="hint">${t('settings.modelscope_token_optional')}</span></label>
    <div class="input-row"><input class="input mono" id="s-ms-token" type="${T.msTokShow ? 'text' : 'password'}" value="${esc(T.msTokDraft)}" autocomplete="off" spellcheck="false" autocapitalize="off">
      <button class="icon-btn" data-action="mstok-toggle" aria-pressed="${T.msTokShow}" aria-label="${ta('settings.token', { tokShow: T.msTokShow ? t('settings.hide') : t('settings.show') })}">${ico(T.msTokShow ? 'eye-off' : 'eye')}</button></div>
    <div class="chips"><button class="btn btn-primary sm" data-action="mstok-save">${ico('save', true)}${t('settings.save_token')}</button>
      ${set ? `<button class="btn btn-ghost sm" data-action="mstok-cancel">${t('settings.cancel')}</button>` : `<button class="btn btn-ghost sm" data-action="mstok-open">${ico('external', true)}${t('settings.open_the_token_page')}</button>`}</div><span class="hint">${t('settings.modelscope_token_hint')}</span></div>`;
}
/* ---------- remote access (local network access) ---------- */
const MASK = '••••••••••••••••••••••••';
const rpill = (c, t, i) => `<span class="badge ${c} plain">${i ? ico(i, true) : ''}${esc(t)}</span>`;

function fwHtml() {
  const f = T.fw;
  if (!f || f.loading) return `<span class="lbl">${t('settings.windows_firewall')} ${hint('firewall', '?')}</span><div class="fw-row"><span class="loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-meta">${t('settings.checking')}</span></span></div>`;
  if (f.error || f.checked === false) return `<span class="lbl">${t('settings.windows_firewall')} ${hint('firewall', '?')}</span><div class="fw-row">${rpill('mist', t('settings.couldnt_check'), 'info')}<span class="t-meta grow">${esc(f.error || t('settings.cant_read_the_firewall_rules') + (S.remote?.port || ''))}</span><button class="btn btn-ghost sm" data-action="fw-recheck">${ico('refresh', true)}${t('settings.check_again')}</button></div>`;
  return `<span class="lbl">${t('settings.windows_firewall')} ${hint('firewall', '?')}</span><div class="fw-row">
    ${f.rule_exists ? rpill('sage', t('settings.port_is_allowed'), 'success') : rpill('sand', t('settings.port_isnt_allowed_yet'), 'warning')}
    <span class="t-meta grow">${f.rule_exists ? t('settings.a_rule_that_allows_port', { port: f.port }) : t('settings.windows_currently_blocks_other_devices', { port: f.port })}</span>
    ${f.rule_exists ? '' : `<button class="btn btn-outline sm" data-action="fw-open">${ico('lock', true)}${t('settings.allow_this_port')}</button>`}
    <button class="btn btn-ghost sm" data-action="fw-recheck">${ico('refresh', true)}${t('settings.check_again')}</button>
  </div>`;
}

function keyRow(which, label, term, custom = false) {
  const k = S.remoteKeys?.[which === 'access' ? 'access_key' : 'management_key'];
  const shown = T.show[which];
  return `<div class="field key-field"><span class="lbl">${label} ${hint(term, '?')}</span>
    <div class="key-row">
      <code class="keybox mono" id="rk-${which}" ${k ? '' : 'data-none="true"'}>${k ? (shown ? esc(k) : MASK) : t('settings.cant_read_the_key')}</code>
      <button class="icon-btn" data-action="rk-toggle" data-k="${which}" aria-pressed="${shown}" aria-label="${shown ? t('settings.hide') : t('settings.show')}${label}" ${k ? '' : 'aria-disabled="true"'}>${ico(shown ? 'eye-off' : 'eye')}</button>
      <button class="btn btn-pebble sm" data-action="rk-copy" data-k="${which}" ${k ? '' : 'aria-disabled="true"'}>${ico('copy', true)}<span>${t('common.copy')}</span></button>
      <button class="btn btn-outline sm" data-action="rk-regen" data-k="${which}" ${T.busy ? 'aria-disabled="true"' : ''}>${ico('refresh', true)}${t('settings.regenerate')}</button>
    </div>
    ${custom ? `<div class="chips"><button class="btn btn-outline sm" data-action="rk-custom" data-k="${which}" ${T.busy ? 'aria-disabled="true"' : ''}>${ico('key', true)}${t('settings.use_your_own_key')}</button><span class="hint">${t('settings.the_old_key_stops_at_once')}</span></div>` : ''}</div>`;
}

const customInputId = () => `s-${T.customRole}-custom`;
const customLabel = () => t(T.customRole === 'management' ? 'settings.your_own_management_key' : 'settings.your_own_access_key');
function customKeyEditor() {
  const admin = T.customRole === 'management';
  const rule = t(admin ? 'settings.management_key_rule' : 'settings.access_key_rule');
  return `<div class="field key-field" id="f-${T.customRole}-custom">
    <label for="${customInputId()}">${customLabel()} <span class="hint">${rule}</span></label>
    <div class="input-row"><input class="input mono" id="${customInputId()}" type="${T.customShow ? 'text' : 'password'}" autocomplete="new-password" spellcheck="false" autocapitalize="off" placeholder="${esc(rule)}">
      <button class="icon-btn" data-action="rk-custom-toggle" aria-pressed="${T.customShow}" aria-label="${T.customShow ? t('settings.hide') : t('settings.show')}${customLabel()}">${ico(T.customShow ? 'eye-off' : 'eye')}</button></div>
    <div class="chips"><button class="btn btn-primary sm" data-action="rk-custom-save" ${T.busy ? 'aria-disabled="true"' : ''}>${ico('save', true)}${t(admin ? 'settings.save_management_key' : 'settings.save_access_key')}</button>
      <button class="btn btn-ghost sm" data-action="rk-custom-cancel">${t('settings.cancel')}</button></div>
    </div>`;
}

const SAFETY = () => `<p class="t-meta remote-safety">${ico('lock', true)}<span>${t('settings.this_switch_is_only_for')}</span></p>`;

function remoteBlock() {
  const r = S.remote, on = !!r?.enabled, mg = !!r?.management_remote;
  // 0.1.7: the key switch is the LAN block of the status; `require_key` at the top level is what older builds sent.
  const keyOn = !!(r?.lan ? r.lan.require_key : r?.require_key);
  const busy = T.busy;
  // What is really reachable (`live_remote`, `listening`), not only what the switch says: a change that could not be saved or applied
  // leaves the gateway refusing other devices or closed, and the page must say so.
  const live = !!r?.live_remote, shut = !!r && r.listening === false;
  const pill = !r ? '' : shut ? rpill('rose', t('settings.remote_pill_closed'), 'warning')
    : live ? (on ? (keyOn ? rpill('sand', t('settings.open_to_the_local_network'), 'globe') : rpill('rose', t('settings.lan_on_without_key'), 'warning')) : rpill('rose', t('settings.remote_pill_still_open'), 'warning'))
    : (on ? rpill('rose', t('settings.remote_pill_unreachable'), 'warning') : rpill('mist', t('settings.only_this_pc_can_use'), 'lock'));
  const note = (kind) => `<div class="notice caution" id="remote-live-note">${ico('warning')}<div class="grow"><p class="t-item">${t(`settings.remote_note_${kind}_title`)}</p><p class="t-meta">${t(`settings.remote_note_${kind}_body`)}</p></div></div>`;
  const liveNote = !r ? '' : shut ? note('closed') : (on && !live) ? note('on_not_live') : (!on && live) ? note('off_but_live') : '';
  const head = `<div class="rule"><h3 class="t-section" id="h-remote">${t('settings.let_other_devices_use_it')}</h3>${pill}</div>${liveNote}`;
  const sw1 = `<label class="switch"><input type="checkbox" data-r="remote" ${on ? 'checked' : ''} ${!r || busy ? 'disabled' : ''}><span class="track"></span><span>${t('settings.allow_other_devices_on_the')}${hint('lan', '?')}</span></label>`;
  if (!on) {
    return `<div class="remote stack-sm" id="remote">${head}${sw1}
      <p class="t-meta">${!r ? t('settings.cant_read_the_state_of') : busy === 'remote' ? '' : t('settings.off_by_default_while_its')}</p>
      ${SAFETY()}
      ${busy === 'remote' ? `<p class="t-meta loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}${t('settings.reopening_the_unified_api')}</p>` : ''}
    </div>`;
  }
  const addrs = r.addresses || [], rec = addrs.filter((a) => a.recommended), other = addrs.filter((a) => !a.recommended);
  const urlOf = (a, i) => (a.recommended ? r.urls?.[i] : null) || `http://${a.ip}:${r.port}/v1`;
  const li = (a, u) => `<li>${ico('link', true)}<span class="grow"><span class="t-meta">${esc(a.adapter || t('settings.network_adapter'))}${a.default_route ? t('settings.default_route') : ''}${a.virtual ? t('settings.virtual_adapter') : ''}</span><code class="mono">${esc(u)}</code></span><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(u)}">${ico('copy', true)}<span>${t('common.copy')}</span></button></li>`;
  // A closed gateway has no reachable address: the settings port may belong to another program, so no LAN URL, chat
  // URL or admin URL may be drawn or copied as if this app served it.
  const offlineRow = `<li><span class="grow"><span class="t-meta">${t('app.service_not_connected')}</span></span></li>`;
  const urls = shut ? `<p class="t-meta">${t('app.service_not_connected')}</p>`
    : rec.length
      ? `<ul class="items remote-urls" aria-label="${ta('settings.local_network_address')}">${rec.map((a, i) => li(a, urlOf(a, i))).join('')}</ul>`
      : `<div class="empty"><p class="t-item">${t('settings.no_local_network_address_found')}</p><p class="t-meta">${t('settings.this_pc_doesnt_seem_to')}</p></div>`;
  const more = shut || !other.length ? '' : `<details class="remote-more"><summary class="t-meta">${t('settings.addresses_on_other_adapters_usually', { other: other.length })}</summary><ul class="items">${other.map((a) => li(a, `http://${a.ip}:${r.port}/v1`)).join('')}</ul></details>`;
  // 0.1.7: the gateway's own page, reachable from the same addresses (no key needed in no-key mode).
  const adminUrl = shut ? '' : (r.admin_url || r.admin_urls?.[0] || `http://127.0.0.1:${r.port}/admin`);
  const chatRows = shut || r.live_remote === false ? '' : (r.urls || []).map(url =>
    li({ adapter: t('settings.chat_address') }, url.replace(/\/v1\/?$/, '/chat'))).join('');
  const adminRow = adminUrl
    ? `<li>${ico('api', true)}<span class="grow"><span class="t-meta">${t('settings.admin_page')} ${hint('lan', '?')}</span><code class="mono">${esc(adminUrl)}</code></span><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(adminUrl)}">${ico('copy', true)}<span>${t('common.copy')}</span></button></li>`
    : offlineRow;
  const clients = Array.isArray(r.clients) ? r.clients : [];
  const clientList = clients.length
    ? `<ul class="items remote-urls" aria-label="${ta('settings.connected_devices')}">${clients.slice(0, 12).map((c) => `<li>${ico('monitor', true)}<span class="grow"><code class="mono">${esc(c.ip)}</code><span class="t-meta">${esc(th('settings.device_row', { ip: c.ip, n: c.requests, when: agoText(c.last_seen_secs) }))}${c.last_path ? ` · <span class="mono">${esc(c.last_path)}</span>` : ''}</span></span></li>`).join('')}</ul>`
    : `<p class="t-meta">${t('settings.no_devices_connected')}</p>`;
  const warn = keyOn
    ? `<div class="notice caution" id="remote-warn">${ico('warning')}<div class="grow"><p class="t-item">${t('settings.data_on_the_local_network')}</p><p class="t-meta">${t('settings.other_people_on_the_same')}</p></div></div>`
    : `<div class="notice caution" id="remote-warn">${ico('warning')}<div class="grow"><p class="t-item">${t('settings.lan_no_key_warning_title')}</p><p class="t-meta">${t('settings.lan_no_key_warning_body')}</p></div></div>`;
  const keySwitch = `<div class="notice" id="lan-key-note">${ico(keyOn ? 'lock' : 'warning', true)}<div class="grow"><p class="t-item">${keyOn ? t('settings.lan_key_required_now') : t('settings.lan_key_not_required')}</p><p class="t-meta">${t('settings.lan_require_key_hint')}</p></div></div>
    <label class="switch"><input type="checkbox" data-r="lan_key" ${keyOn ? 'checked' : ''} ${busy ? 'disabled' : ''}><span class="track"></span><span>${t('settings.lan_require_key')}${hint('accesskey', '?')}</span></label>`;
  const mgmtBlock = keyOn
    ? `<div class="rule"><h3 class="t-section" id="h-mgmt">${t('settings.remote_management')}</h3>${mg ? rpill('rose', t('settings.other_devices_can_control_the'), 'warning') : rpill('mist', t('common.close'), 'lock')}</div>
    <label class="switch"><input type="checkbox" data-r="management" ${mg ? 'checked' : ''} ${busy ? 'disabled' : ''}><span class="track"></span><span>${t('settings.allow_other_devices_to_load')}</span></label>
    <p class="t-meta">${t('settings.off_by_default_when_on')}</p>
    ${mg ? `<div class="notice caution" id="mgmt-warn">${ico('warning')}<div class="grow"><p class="t-item">${t('settings.the_admin_key_is_like')}</p><p class="t-meta">${t('settings.whoever_has_it_can_take')}</p></div></div>${keyRow('management', t('settings.admin_key'), 'accesskey', true) + (T.customRole === 'management' ? customKeyEditor() : '')}<p class="t-meta">${t('settings.the_admin_key_is_not_a_chat_key')}</p>` : ''}`
    : `<div class="rule"><h3 class="t-section" id="h-mgmt">${t('settings.remote_management')}</h3>${rpill('rose', t('settings.other_devices_can_control_the'), 'warning')}</div>
    <p class="t-meta">${t('settings.lan_no_key_warning_body')}</p>`;
  return `<div class="remote stack-sm" id="remote">${head}${sw1}
    ${warn}
    ${SAFETY()}
    ${busy === 'remote' ? `<p class="t-meta loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}${t('settings.reopening_the_unified_api')}</p>` : ''}
    ${keySwitch}
    <div class="field"><span class="lbl">${t('settings.address_for_other_devices')} ${hint('lan', '?')}<button class="btn btn-ghost sm" data-action="remote-refresh">${ico('refresh', true)}${t('common.refresh')}</button></span>${urls}${more}
      <ul class="items remote-urls" aria-label="${ta('settings.chat_address')}">${chatRows}</ul>
      <ul class="items remote-urls" aria-label="${ta('settings.admin_page')}">${adminRow}</ul>
      <span class="hint">${!shut && r.bound ? `${t('settings.plinth_is_listening_on')} <span class="mono">${esc(r.bound)}</span>${t('common.text')}` : ''}${!shut && keyOn ? `${t('settings.if_you_use_it_on')} <span class="mono">${esc(r.loopback_url)}</span>${t('settings.and_include_the_key_too')}` : shut ? '' : t('settings.admin_page_hint')}</span></div>
    ${keyOn ? keyRow('access', t('settings.access_key'), 'accesskey', true) + (T.customRole === 'access' ? customKeyEditor() : '') : ''}
    <div class="field fw" id="rk-fw">${fwHtml()}</div>
    ${mgmtBlock}
    <h3 class="t-section">${t('settings.connected_devices')}</h3>
    ${clientList}
  </div>`;
}

/** "just now" / "4 min ago" for a client row, from `last_seen_secs`. */
function agoText(secs) {
  const s = Math.max(0, Math.floor(Number(secs) || 0));
  if (s < 60) return t('settings.just_now');
  if (s < 3600) return th('settings.minutes_ago', { n: Math.floor(s / 60) });
  if (s < 86400) return th('settings.hours_ago', { n: Math.floor(s / 3600) });
  return th('settings.days_ago', { n: Math.floor(s / 86400) });
}

async function loadFw(force = false) {
  if (!S.remote?.enabled) return;
  if (T.fw && !force) return;
  T.fw = { loading: true }; paintFw();
  try { T.fw = await api.firewallCheck(); } catch (e) { T.fw = { error: e.message }; }
  paintFw();
}
const paintFw = () => { const e = document.getElementById('rk-fw'); if (e) e.innerHTML = fwHtml(); };

/** Plain words for the three confirms. The first two say who can reach the PC; the third is about control. */
const ENABLE_BODY = () => `<p>${t('settings.when_on_other_devices_on')}</p>
<ul class="plain-list"><li>${t('settings.requests_without_a_key_are')}</li><li>${t('settings.data_on_the_local_network_2')}</li><li>${t('settings.windows_firewall_blocks_other_devices')}</li><li>${th('settings.the_unified_api_moves_to')}</li></ul>`;
const MGMT_BODY = () => `<p><b>${th('settings.this_is_much_riskier_than')}</p>
<ul class="plain-list"><li>${t('settings.it_hands_the_remote_control')}</li><li>${t('settings.data_on_the_local_network_3')}</li><li>${t('settings.plinth_generates_a_separate_admin')}</li></ul>
<p>${t('settings.only_turn_it_on_if')}</p>`;

async function remoteApply(fn, doneMsg) {
  T.busy = 'remote'; render();
  try { await fn(); await refreshRemote(); await refresh(['gateway', 'instance']).catch(() => {}); if (doneMsg) toast(doneMsg, 'success'); }
  catch (e) { toast(e.message || String(e), 'error'); await refreshRemote().catch(() => {}); }
  T.busy = null; T.fw = undefined; render();
}

async function remoteSwitch(box) {
  const want = box.checked;
  if (box.dataset.r === 'lan_key') {
    if (!want && !(await confirmDialog({ title: t('settings.turn_off_key_confirm_title'), body: t('settings.turn_off_key_confirm_body'), ok: t('settings.turn_off_key_confirm_ok'), cancel: t('settings.not_now'), danger: true }))) { box.checked = true; return; }
    T.busy = 'lan_key'; render();
    try { await api.remoteLanKey(want, true); await refreshRemote(); toast(want ? t('settings.lan_key_turned_on') : t('settings.lan_key_turned_off'), want ? 'success' : 'warning'); }
    catch (e) { toast(e.message || String(e), 'error'); await refreshRemote().catch(() => {}); }
    T.busy = null; T.fw = undefined; render();
    return;
  }
  if (box.dataset.r === 'remote') {
    if (want) {
      if (!(await confirmDialog({ title: t('settings.let_other_devices_on_the'), body: ENABLE_BODY(), ok: t('settings.turn_on_and_generate_a'), cancel: t('settings.not_now') }))) { box.checked = false; return; }
      return remoteApply(() => api.remoteEnable(true), t('settings.turned_on_the_access_key'));
    }
    if (S.instance.state !== 'stopped' && !(await confirmDialog({ title: t('settings.turn_off_local_network_access'), body: t('settings.other_devices_lose_access_right'), ok: t('common.close'), cancel: t('settings.keep_on') }))) { box.checked = true; return; }
    return remoteApply(() => api.remoteDisable(), t('settings.turned_off_only_this_pc'));
  }
  if (want) {
    if (!(await confirmDialog({ title: t('settings.let_other_devices_manage_models'), body: MGMT_BODY(), ok: t('settings.i_understand_turn_on_remote'), cancel: t('settings.not_now'), danger: true }))) { box.checked = false; return; }
  }
  T.busy = 'mgmt'; render();
  try { await api.remoteManagement(want, true); await refreshRemote(); toast(want ? t('settings.remote_management_turned_on_the') : t('settings.remote_management_turned_off'), want ? 'warning' : 'success'); }
  catch (e) { toast(e.message || String(e), 'error'); await refreshRemote().catch(() => {}); }
  T.busy = null; T.show.management = false; render();
}

function storageCard() {
  const s = S.settings || {};
  const rows = s.library_roots_info || [];
  const act = activeRoot();
  const cur = activePath();
  const mv = MOVE.run && MOVE.run.state === 'running' ? MOVE.run : null;
  return `<section class="card" id="sec-storage" aria-labelledby="h-storage">
    <header><h2 class="t-card" id="h-storage">${t('storage.title')}</h2>${act && act.free_bytes ? `<span class="badge mist">${th('storage.free_on', { size: bytesExact(act.free_bytes) })}</span>` : ''}</header>
    <p class="t-meta">${t('storage.intro')}</p>
    <div class="api-pill">${ico('folder')}<div class="grow"><span class="t-meta">${t('storage.current')}</span><code id="storage-current">${esc(cur)}</code></div>
      <button class="btn btn-pebble sm" data-action="storage-open" ${cur ? '' : 'aria-disabled="true"'}>${ico('folder', true)}<span>${t('storage.open_folder')}</span></button></div>
    <p class="lbl">${t('storage.known_folders')}</p>
    <ul class="items" id="storage-roots">${rows.length ? rows.map((r) => `<li><span class="grow"><span class="t-item mono">${esc(r.resolved || r.path)}</span><span class="t-meta">${r.exists ? (r.free_bytes ? th('storage.free_of', { free: bytesExact(r.free_bytes), total: bytesExact(r.total_bytes) }) : t('storage.folder_here')) : t('storage.missing')}</span>${r.resolved && !samePath(r.resolved, r.path) ? `<span class="t-meta">${th('storage.stored_as', { path: r.path })}</span>` : ''}</span>${r.active ? `<span class="badge sage">${t('storage.in_use')}</span>` : `<span class="chips"><button class="btn btn-outline sm" data-action="storage-use" data-path="${esc(r.path)}">${t('storage.use_this')}</button>${canForget(r, cur) ? `<button class="btn btn-ghost sm" data-action="storage-forget" data-path="${esc(r.path)}">${t('storage.forget')}</button>` : ''}</span>`}</li>`).join('') : `<li><span class="t-meta">${t('storage.no_known_folders')}</span></li>`}</ul>
    <p class="t-meta">${t('storage.old_root_stays')}</p>
    ${rows.some((r) => !r.active) ? `<p class="t-meta">${t('storage.forget_note')}</p>` : ''}
    <div class="chips"><button class="btn btn-ghost sm" data-action="storage-add" ${MOVE.adding ? 'aria-disabled="true"' : ''}>${ico('plus', true)}${t('storage.add_folder')}</button></div>
    ${mv ? `<div class="imp-prog"><div class="bar" id="mv-bar" data-p="${Math.max(0, Math.min(1, mv.pct || 0)).toFixed(3)}" role="progressbar" aria-valuenow="${Math.round((mv.pct || 0) * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('storage.move_progress')}"><i></i></div><p class="t-meta" id="mv-note">${moveNote(mv)}</p></div>
    <div class="chips"><button class="btn btn-ghost sm" data-action="storage-move-cancel">${t('storage.cancel_move')}</button></div>` : ''}
    <p class="t-meta">${th('storage.data_dir_note', { data_dir: s.data_dir || '' })}</p>
    ${s.data_dir_env ? `<div class="notice">${ico('info')}<span>${t('storage.data_dir_env')}</span></div>` : ''}
  </section>`;
}

/** "Copying models/x · 3 of 12 files" while a move runs. */
function moveNote(mv) {
  const name = mv.label ? esc(mv.label) : '';
  const files = th('storage.move_files', { done: raw(mv.files_done || 0), total: raw(mv.files_total || 0) });
  return name ? `${name} · ${files}` : files;
}

/** A move the numbers or the library itself do not allow: no space, something writing, a download unfinished, or a
 *  model that uses files outside the library. The dialog disables the choice and says which; the command checks again. */
function moveBlocked(p) {
  return !!p && (!p.fits || (p.writing || []).length > 0 || p.writers > 0 || (p.parts || []).length > 0 || (p.external || []).length > 0);
}

/** The two choices a new root offers, with the numbers a move would take. Held in `MOVE` so the plan can arrive later. */
function choiceBody(path) {
  const p = MOVE.plan;
  const plan = p
    ? (p.same_volume ? th('storage.plan_same_volume', { files: raw(p.files), size: bytesExact(p.bytes) }) : th('storage.plan_copy', { files: raw(p.files), size: bytesExact(p.bytes), free: bytesExact(p.free_bytes) }))
    : (MOVE.busy ? t('storage.plan_reading') : '');
  const writing = (p?.writing || []).join(', ');
  const parts = (p?.parts || []).join(', ');
  const external = (p?.external || []).map((e) => e.model).join(', ');
  const externalFiles = (p?.external || []).flatMap((e) => e.files || []);
  const off = (p && !p.fits) || MOVE.errCode === 'lib_move_target_not_empty' || MOVE.errCode === 'lib_move_source_missing' || moveBlocked(p);
  return `<div class="stack-sm">
    <p class="t-meta mono">${esc(path)}</p>
    ${plan ? `<p class="t-meta" id="storage-plan">${esc(plan)}</p>` : ''}
    ${p && !p.fits ? `<div class="notice" id="storage-nospace">${ico('warning')}<span>${th('storage.plan_no_space', { needed: bytesExact(p.bytes), free: bytesExact(p.free_bytes) })}</span></div>` : ''}
    ${writing ? `<div class="notice" id="storage-writing">${ico('info')}<span>${th('storage.plan_writing', { tasks: writing })}</span></div>` : ''}
    ${p?.writers > 0 ? `<div class="notice" id="storage-writers">${ico('info')}<span>${t('storage.plan_writers')}</span></div>` : ''}
    ${parts ? `<div class="notice" id="storage-parts">${ico('warning')}<span>${th('storage.plan_parts', { files: parts })}</span></div>` : ''}
    ${external ? `<div class="notice" id="storage-external">${ico('warning')}<span>${th('storage.plan_external', { models: external })}</span></div>` : ''}
    ${externalFiles.length ? `<p class="t-meta" id="storage-external-files">${esc(th('storage.plan_external_files', { files: externalFiles.slice(0, 4).join(', ') + (externalFiles.length > 4 ? ', …' : '') }))}</p>` : ''}
    ${MOVE.errCode === 'lib_move_target_not_empty' || MOVE.errCode === 'lib_move_source_missing' ? `<div class="notice" id="storage-move-off">${ico('info')}<span>${t('storage.move_not_offered')}</span></div>` : MOVE.err ? `<div class="notice" role="alert">${ico('error')}<span>${esc(MOVE.err)}</span></div>` : ''}
    <button class="btn btn-outline" data-action="storage-path-only">${ico('folder', true)}<span>${t('storage.only_change_path')}</span></button>
    <p class="t-meta">${t('storage.only_change_path_note')}</p>
    <button class="btn btn-primary" data-action="storage-move" ${off ? 'aria-disabled="true"' : ''}>${ico('disk', true)}<span>${t('storage.move_models')}</span></button>
    <p class="t-meta">${t('storage.move_models_note')}</p>
    <p class="t-meta">${t('storage.old_root_kept')}</p>
  </div>`;
}

function openMoveChoice(path) {
  if (samePath(path, activePath())) return;
  MOVE.target = path; MOVE.plan = null; MOVE.err = null; MOVE.errCode = null; MOVE.busy = true;
  const paint = () => infoDialog({ title: th('storage.choose_title', { path }), body: choiceBody(path), buttons: [] });
  paint();
  api.libraryRootPlan(path)
    .then((p) => { MOVE.plan = p; MOVE.busy = false; if (document.getElementById('dlg-info')?.open) paint(); })
    .catch((e) => { MOVE.err = e.message || String(e); MOVE.errCode = e.code || null; MOVE.busy = false; if (document.getElementById('dlg-info')?.open) paint(); });
}

/** Paths whose bytes Plinth left untouched: kept source copies, or a displaced target directory whose late writes
 *  survived cleanup. The record is shown beside every ending so nobody is told the folder was deleted. */
function moveKeptText(p) {
  const kept = Array.isArray(p?.left_behind) ? p.left_behind.filter(Boolean) : [];
  return kept.length ? t('storage.move_kept', { paths: kept.join(', ') }) : '';
}

/** A move reports itself as events: the bar follows them, and the end redraws the card from the saved settings. */
listen('library://move', (p) => {
  MOVE.run = p;
  if (p.state === 'running') {
    const bar = document.getElementById('mv-bar');
    if (bar && patchBar(bar, p.pct || 0)) {
      patchText(document.getElementById('mv-note'), moveNote(p));
      return;
    }
    notify('move');
    return;
  }
  const done = p.state === 'done', cancelled = p.state === 'cancelled';
  const kept = moveKeptText(p);
  const withKept = (text) => kept ? `${text} ${kept}` : text;
  MOVE.run = null; MOVE.target = null; MOVE.plan = null; MOVE.err = null; MOVE.errCode = null;
  if (done) { toast(withKept(t('storage.move_done'))); refresh(['settings', 'library', 'engines']).catch(() => {}); }
  else if (cancelled) toast(withKept(t('storage.move_cancelled')), 'info');
  else toast(withKept(p.message ? msgText(p.message) : t('storage.move_failed')), 'error');
  notify('move');
});

function cacheCard() {
  const s = S.settings || {}, sc = T.scan;
  const vols = S.hw?.volumes || [];
  const root = s.library_root || '';
  const here = vols.find((v) => root.toUpperCase().startsWith(v.mount.toUpperCase().slice(0, 2)));
  return `<section class="card" id="sec-cache" aria-labelledby="h-cache">
    <header><h2 class="t-card" id="h-cache">${t('settings.disk_and_cache')}</h2><span class="badge mist">${here ? th('settings.free', { slice: driveLetter(here.mount), free_gb: raw(fmtGb(here.free_gb)) }) : ''}</span></header>
    ${sc ? `<dl class="stat-grid" id="cache-stats">
      <div class="stat"><span class="t-meta">${t('settings.cache_files_that_no_model')}</span><b>${th('settings.other_can_be_freed', { count: raw(sc.blobs.count), e9: raw(fmtGb(sc.blobs.reclaim_bytes / 1e9)) })}</div>
      <div class="stat"><span class="t-meta">${t('settings.unfinished_or_unrecorded_conversion')}</span><b>${th('settings.other_can_be_freed', { count: raw(sc.derived.count), e9: raw(fmtGb(sc.derived.reclaim_bytes / 1e9)) })}</div>
      <div class="stat"><span class="t-meta">${t('settings.total_that_can_be_freed')}</span><b id="cache-total">${bytesExact(sc.reclaim_bytes)}</b></div>
    </dl>
    ${sc.busy ? `<div class="notice">${ico('info')}<span>${t('settings.a_download_or_preparation_is')}</span></div>` : ''}
    ${[...sc.blobs.items.slice(0, 5).map((i) => [i.path, i.reclaim_bytes, i.shared ? t('settings.other_links_exist_so_it') : '']), ...sc.derived.items.slice(0, 5).map((i) => [i.path, i.reclaim_bytes, i.reason === 'partial' ? t('settings.unfinished') : t('settings.unrecorded')])].length ? `<ul class="items cache-list">${[...sc.blobs.items.slice(0, 5).map((i) => [i.path, i.reclaim_bytes, i.shared ? t('settings.other_links_exist_so_it') : t('settings.cache_files')]), ...sc.derived.items.slice(0, 5).map((i) => [i.path, i.reclaim_bytes, i.reason === 'partial' ? t('settings.unfinished_conversions') : t('settings.unrecorded_conversions')])].map(([p, b, n]) => `<li>${ico('stale-cache', true)}<span class="grow"><span class="t-item mono">${esc(p)}</span><span class="t-meta">${esc(n)}</span></span><span class="badge mist">${fmtGb(b / 1e9)}</span></li>`).join('')}</ul>` : `<p class="t-meta">${ico('success', true)} ${t('settings.nothing_to_clean_up')}</p>`}` : ''}
    ${T.cleaned ? `<div class="notice ok-note" id="cache-done">${ico('success')}<span>${t('settings.cleaned_up_removed_other_and', { blobs_removed: T.cleaned.blobs_removed, derived_removed: T.cleaned.derived_removed, freed_bytes: bytesExact(T.cleaned.freed_bytes) })}</span></div>` : ''}
    ${T.cleaned?.budget_dead_records?.count ? `<div class="notice" id="cache-dead">${ico('info')}<span>${th('settings.charged_paths_that_are_gone', { count: raw(T.cleaned.budget_dead_records.count), bytes: bytesExact(T.cleaned.budget_dead_records.bytes) })}</span></div>` : ''}
    <div class="chips"><button class="btn btn-outline sm" data-action="cache-scan" ${T.scanning ? 'aria-disabled="true"' : ''}>${ico('search', true)}${sc ? t('settings.recount') : t('settings.see_how_much_can_be')}</button>${sc && sc.reclaim_bytes > 0 && !sc.busy ? `<button class="btn btn-primary sm" data-action="cache-clean">${ico('stale-cache', true)}${t('settings.clean_up')}</button>` : ''}</div>
  </section>`;
}

function diagCard() {
  const d = T.diag;
  return `<section class="card" aria-labelledby="h-diag">
    <header><h2 class="t-card" id="h-diag">${t('settings.diagnostics_bundle')}</h2></header>
    <p class="t-meta">${t('settings.packs_the_logs_settings_and')}</p>
    <label class="switch"><input type="checkbox" id="diag-engine-log" ${T.diagEngine ? 'checked' : ''}><span class="track"></span><span>${t('settings.include_the_engines_raw_log')}<span class="hint"> ${t('settings.include_the_engines_raw_log_hint')}</span></span></label>
    ${d ? `<div class="notice ok-note" id="diag-done">${ico('success')}<div class="grow"><p class="t-item">${t('common.saved')}</p><p class="t-meta mono">${esc(d.path)}</p><p class="t-meta">${t('settings.it_contains')}${d.files.map(esc).join(t('common.text_2'))}</p></div></div>` : ''}
    <div class="chips"><button class="btn btn-outline sm" data-action="diag-export" ${T.busyDiag ? 'aria-disabled="true"' : ''}>${ico('save', true)}${t('common.export_diagnostics_bundle')}</button>${d ? `<button class="btn btn-ghost sm" data-action="diag-reveal">${ico('folder', true)}${t('common.show_in_folder')}</button>` : ''}</div>
  </section>`;
}

function snippetCard() {
  const url = URL_(), rem = remoteGuide();
  if (!url) {
    // Not listening yet or failed (a busy port is the common failure): say so, in words, and offer nothing to copy.
    const why = S.gateway?.error ? msgText(S.gateway.error) : '';
    return `<section class="card" id="sec-snippets" aria-labelledby="h-snip">
      <header><h2 class="t-card" id="h-snip">${t('settings.chat_app_settings')}</h2></header>
      <div class="notice" id="snip-offline">${ico('warning')}<div class="grow"><p class="t-item">${t('app.service_not_connected')}</p>${why ? `<p class="t-meta">${esc(why)}</p>` : ''}</div></div>
    </section>`;
  }
  const [, steps, snip] = GUIDES[T.guide];
  maskKeys(remoteGuide() && !T.show.access);
  const shownSteps = steps(), shownCode = snip ? snip() : '';
  maskKeys(false);
  const code = snip ? snip() : '';
  return `<section class="card" id="sec-snippets" aria-labelledby="h-snip">
    <header><h2 class="t-card" id="h-snip">${t('settings.chat_app_settings')}</h2></header>
    <p class="t-meta">${t('settings.copies_everything_you_need_to')}${rem ? t('settings.local_network_access_is_on') : t('settings.only_this_pc_can_reach')}</p>
    <div class="api-pill">${ico('api')}<div class="grow"><span class="t-meta">${t('settings.api_address')}</span><code>${esc(url)}</code></div><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(url)}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button></div>
    <div class="tabs" role="tablist" aria-label="${ta('common.chat_apps')}">${Object.entries(GUIDES).map(([k, g]) => `<button class="tab" role="tab" aria-selected="${T.guide === k}" data-action="snip-guide" data-g="${k}">${g[0]}</button>`).join('')}</div>
    <div class="guide" role="tabpanel"><ol class="onb-list num">${shownSteps.map((x) => `<li><span>${x}</span></li>`).join('')}</ol>${code ? `<pre class="code" tabindex="0">${esc(shownCode)}</pre><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(code)}" data-snippet="${T.guide}">${ico('copy', true)}<span>${t('settings.copy_this_config')}</span></button>` : `<button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(`${t('settings.api_address_api_key_model', { url, KEY_: KEY_() })}${S.instance.name || ''}`)}" data-snippet="${T.guide}">${ico('copy', true)}<span>${t('settings.copy_address_key_and_model')}</span></button>`}</div>
  </section>`;
}

/* ---------- auto-load (the hub's /autoload settings) ---------- */
const AL = { err: null };
function autoLoadCard() {
  const a = H.auto, r = S.remote;
  if (!a) return `<section class="card" id="sec-autoload" aria-labelledby="h-al"><header><h2 class="t-card" id="h-al">${t('common.auto_load')}</h2></header><p class="t-meta">${esc(H.autoError || t('common.reading'))}</p></section>`;
  const idle = a.idle_unload_minutes || 0;
  return `<section class="card" id="sec-autoload" aria-labelledby="h-al">
    <header><h2 class="t-card" id="h-al">${t('common.auto_load')}</h2><span class="badge ${idle ? 'sand' : 'mist'}">${idle ? t('settings.unload_after_other_idle', { idle }) : t('settings.never_unloads_automatically')}</span></header>
    <p class="t-meta" id="al-note">${t('settings.to_let_a_model_be', { AUTO_NOTE })}</p>
    <div class="stack-sm">
      <div class="field"><label for="al-timeout">${t('settings.longest_wait_for_a_load')}</label><input class="input mono" id="al-timeout" type="number" min="1" max="3600" data-al="timeout_secs" value="${a.timeout_secs ?? 120}"><span class="hint">${t('settings.when_a_request_asks_for')}</span></div>
      <div class="field"><label for="al-idle">${t('settings.unload_a_model_after_this')}</label><input class="input mono" id="al-idle" type="number" min="0" max="10080" data-al="idle_unload_minutes" value="${idle}"><span class="hint">${t('settings.0_means_off_which_is')}</span></div>
      <label class="switch"><input type="checkbox" data-al="switch_on_request" ${a.switch_on_request !== false ? 'checked' : ''}><span class="track"></span><span>${t('settings.switch_models_on_request')}<span class="hint"> ${t('settings.switch_models_on_request_hint')}</span></span></label>
      ${r?.enabled ? `<label class="switch"><input type="checkbox" data-al="allow_remote" ${a.allow_remote ? 'checked' : ''}><span class="track"></span><span>${t('settings.allow_other_devices_to_trigger')}<span class="hint"> ${t('settings.off_by_default_only_devices')}</span></span></label>` : ''}
      ${AL.err ? `<div class="notice caution" id="al-err" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(AL.err)}</p></div></div>` : ''}
    </div>
  </section>`;
}

async function autoChange(box) {
  const k = box.dataset.al;
  let v = box.type === 'checkbox' ? box.checked : Math.trunc(+box.value);
  if (k === 'timeout_secs' && !(v >= 1 && v <= 3600)) return bad(box, t('settings.must_be_between_1_and'));
  if (k === 'idle_unload_minutes' && !(v >= 0 && v <= 10080)) return bad(box, t('settings.must_be_between_0_and'));
  try { await setAuto({ [k]: v }); AL.err = null; toast(k === 'allow_remote' ? (v ? t('settings.other_devices_can_now_trigger') : t('settings.other_devices_can_no_longer')) : k === 'switch_on_request' ? (v ? t('settings.switching_models_now_allowed') : t('settings.switching_models_no_longer')) : t('settings.auto_load_settings_saved'), 'bolt'); }
  catch (e) { AL.err = e.message; if (box.type === 'checkbox') box.checked = !v; await loadAuto(); }
  render();
}

// The numbers that bound a conversion and a start. 0 everywhere is Plinth's own default, worked out from this PC: half the
// installed RAM for a conversion's working set (2 GiB at least), 8 GiB of private memory, 30 minutes to become ready. They used
// to be compiled in (a flat 8 GiB ceiling, 600 s), so a PC that could give more could not (audit rows 19, 20, 71).
function engineCard() {
  const s = S.settings || {};
  const field = (id, key, label, value, hint) => `<div class="field"><label for="${id}">${label}</label><input class="input mono" id="${id}" type="number" min="0" step="1" data-s="${key}" value="${value || 0}"><span class="hint">${hint}</span></div>`;
  return `<section class="card" aria-labelledby="h-eng-limits">
    <header><h2 class="t-card" id="h-eng-limits">${t('settings.engines_and_memory')}</h2></header>
    <p class="t-meta">${t('settings.conversion_and_start_limits')}</p>
    <div class="stack-sm">
      ${field('s-conv-working-set', 'conversion_working_set_mib', t('settings.conversion_memory_ceiling'), s.conversion_working_set_mib, t('settings.zero_means_half_the_installed'))}
      ${field('s-conv-private', 'conversion_private_mib', t('settings.conversion_private_memory'), s.conversion_private_mib, t('settings.zero_means_eight_gib'))}
      ${field('s-ready-timeout', 'engine_ready_timeout_secs', t('settings.engine_ready_timeout'), s.engine_ready_timeout_secs, t('settings.zero_means_1800_seconds'))}
    </div>
  </section>`;
}

function advancedCard() {
  const s = S.settings || {};
  return `<section class="card" aria-labelledby="h-adv">
    <header><h2 class="t-card" id="h-adv">${t('settings.experimental_and_advanced')}</h2></header>
    <div class="stack-sm">
      <div class="field"><span class="lbl">${t('settings.appearance')}</span><div class="seg" role="radiogroup" aria-label="${ta('settings.appearance')}">${[['system', t('common.follow_system')], ['light', t('common.light')], ['dark', t('common.dark')]].map(([k, l]) => `<label><input type="radio" name="theme" value="${k}" ${(s.theme || 'system') === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div></div>
      <div class="field"><span class="lbl">${t('settings.language')}</span><div class="seg" role="radiogroup" aria-label="${ta('settings.language')}">${[['system', t('common.follow_system')], ['zh-CN', t('lang.zh-CN')], ['en', t('lang.en')]].map(([k, l]) => `<label><input type="radio" name="ui_language" value="${k}" ${(s.ui_language || 'system') === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div><span class="hint">${t('settings.language_note')}</span></div>
      <div class="field font-field" id="field-ui-font" aria-busy="${T.fontBusy ? 'true' : 'false'}">
        <label for="s-ui-font">${t('settings.ui_font')}</label>
        <div class="input-row">
          <input class="input" id="s-ui-font" type="text" maxlength="200" value="${esc(fontDraftValue())}" placeholder="${esc(t('settings.ui_font_placeholder'))}" autocomplete="off" spellcheck="false" aria-describedby="ui-font-hint ui-font-status" ${T.fontBusy ? 'disabled' : ''}>
          <button class="btn btn-primary sm" type="button" data-action="ui-font-apply" ${T.fontBusy ? 'disabled' : ''}>${t('settings.ui_font_apply')}</button>
          <button class="btn btn-ghost sm" type="button" data-action="ui-font-cancel" ${T.fontBusy ? 'disabled' : ''}>${t('settings.ui_font_cancel')}</button>
          <button class="btn btn-outline sm" type="button" data-action="ui-font-reset" ${T.fontBusy ? 'disabled' : ''}>${t('settings.ui_font_reset')}</button>
        </div>
        <span class="hint" id="ui-font-hint">${t('settings.ui_font_hint')}</span>
        <span class="hint" id="ui-font-status" role="status" aria-live="polite"></span>
        <div class="font-preview" id="ui-font-preview" role="group" aria-labelledby="ui-font-preview-label">
          <span class="hint" id="ui-font-preview-label">${t('settings.ui_font_preview')}</span>
          <span>${t('settings.ui_font_preview_text')}</span>
          <code class="mono">${t('settings.ui_font_preview_mono')}</code>
        </div>
      </div>
      <label class="switch"><input type="checkbox" disabled><span class="track"></span><span>${t('settings.anonymous_statistics_always_off')}</span></label>
      <details><summary class="t-meta">${t('settings.feedback_and_github_sign_in')}</summary>
        <div class="stack-sm">
          <div class="field"><label for="s-fb-repo">${t('settings.repository_for_feedback')}</label><input class="input mono" id="s-fb-repo" data-s="feedback_repo" value="${esc(s.feedback_repo || '')}" placeholder="owner/name" spellcheck="false"></div>
          <div class="field"><label for="s-fb-hf">${t('settings.repository_for_model_discussions_hugging')}</label><input class="input mono" id="s-fb-hf" data-s="hf_discussion_repo" value="${esc(s.hf_discussion_repo || '')}" spellcheck="false"></div>
          <div class="field"><label for="s-gh-id">GitHub OAuth client id <span class="hint">${t('settings.needed_for_one_click_star')}</span></label><input class="input mono" id="s-gh-id" data-s="github_client_id" value="${esc(s.github_client_id || '')}" spellcheck="false" autocomplete="off"></div>
        </div>
      </details>
      <p class="t-meta">${th('settings.settings_and_logs_are_stored', { data_dir: s.data_dir || '' })}</p>
    </div>
  </section>`;
}

// Explicit external inference service registrations: addresses only, never local instances, never contacted or given a
// key. The card reuses the same service description as the rest of the external-service code; the backend persists the
// canonical protocol/baseUrl pair in settings.json through the existing settings command (no new IPC permission).
function externalServicesCard() {
  const services = (Array.isArray(S.settings?.external_services) ? S.settings.external_services : [])
    .map((svc) => { try { return describeService(svc?.protocol, svc?.baseUrl); } catch { return null; } })
    .filter(Boolean);
  const rows = services.map((d) => `<div class="row ext-row" data-protocol="${esc(d.protocol)}" data-url="${esc(d.baseUrl)}">
    <span class="thumb th-mist">${ico('external')}</span>
    <span class="grow">
      <span class="t-item"><span class="badge mist plain">${esc(t('external_services.kind'))}</span> <span class="mono">${esc(d.protocol)}</span></span>
      <span class="t-meta mono">${esc(d.baseUrl)}</span>
      <span class="t-meta">${esc(t('external_services.models_url'))} <code class="mono">${esc(d.modelsUrl)}</code></span>
    </span>
    <span class="chips"><button class="btn btn-ghost sm" type="button" data-action="ext-remove" data-protocol="${esc(d.protocol)}" data-url="${esc(d.baseUrl)}" ${T.extBusy ? 'aria-disabled="true"' : ''}>${ico('minus', true)}${esc(t('external_services.remove'))}</button></span>
  </div>`).join('');
  return `<section class="card" id="sec-external-services" aria-labelledby="h-ext">
    <header><h2 class="t-card" id="h-ext">${esc(t('external_services.title'))}</h2><span class="badge mist">${esc(t('external_services.kind'))}</span></header>
    <p class="t-meta">${esc(t('external_services.note'))}</p>
    ${rows ? `<div class="stack-sm ext-list">${rows}</div>` : `<p class="t-meta" id="ext-empty">${esc(t('external_services.empty'))}</p>`}
    <div class="field"><label for="s-ext-protocol">${esc(t('external_services.protocol'))}</label><select class="input" id="s-ext-protocol" autocomplete="off"><option value="openai">${esc(t('external_services.protocol_openai'))}</option><option value="ollama">${esc(t('external_services.protocol_ollama'))}</option></select></div>
    <div class="field"><label for="s-ext-url">${esc(t('external_services.base'))}</label><input class="input mono" id="s-ext-url" type="text" inputmode="url" autocomplete="off" spellcheck="false" placeholder="https://example.invalid/v1"></div>
    <div class="chips"><button class="btn btn-outline sm" type="button" data-action="ext-add" ${T.extBusy ? 'aria-disabled="true"' : ''}>${ico('plus', true)}${esc(t('external_services.add'))}</button></div>
  </section>`;
}

// Keep controls mounted while navigating between groups, including unsaved input.
const groups = [
  ['updates', 'download', () => updateCard() + engUpdCard()],
  ['network', 'globe', () => networkCard() + netCheckCard() + `
    <section class="card" aria-labelledby="h-byok">
      <header><h2 class="t-card" id="h-byok">${t('byok.title')}</h2></header>
      <p class="t-meta">${t('byok.intro')}</p>
      <p class="t-meta" id="byok-next-step">${t('byok.next_step')}</p>
      <div class="chips">
        <button class="btn btn-outline sm" data-action="byok-open">${t('byok.manage')}</button>
        <button class="btn btn-ghost sm" data-action="goto" data-to="chat">${ico('chat', true)}${t('byok.open_chat')}</button>
        <button class="btn btn-ghost sm" data-action="goto" data-to="help">${ico('help', true)}${t('byok.help_steps')}</button>
      </div>
    </section>` + externalServicesCard()],
  ['remote', 'lock', () => `<section class="card" aria-labelledby="h-remote">${remoteBlock()}</section>${snippetCard()}`],
  ['storage', 'disk', () => storageCard() + cacheCard()],
  ['general', 'tuning', () => startupCard() + cliCard() + audioEntryCard() + engineCard() + autoLoadCard() + diagCard() + advancedCard()],
  ['project', 'info', () => '<div id="project-body" class="stack"></div>'],
];

let projectRevision = 0;
export function projectCacheMatches(host, settings, locale) {
  return host.dataset.locale === locale && host.dataset.repo === (settings?.feedback_repo || '');
}
async function loadProject() {
  const host = $('#project-body');
  if (!host || host.dataset.loaded) return;
  host.dataset.repo = S.settings?.feedback_repo || '';
  host.dataset.locale = getLang();
  const revision = host.dataset.loaded = String(++projectRevision);
  host.textContent = t('common.reading');
  const [about, project] = await Promise.all([api.aboutInfo().catch(() => null), projectInfo().catch(() => null)]);
  if (!host.isConnected || host.dataset.loaded !== revision) return;
  const links = project?.links || {};
  const buttons = [[links.website, t('feedback.website')], [links.repo, t('settings.repository')], [links.repo && links.repo + '/releases', t('settings.view_release_notes')]];
  host.innerHTML = `<section class="card" id="about-card" aria-labelledby="h-about">
    <header><h2 class="t-card" id="h-about">${t('help.about')}</h2>${about?.version ? `<span class="badge mist">${esc(about.version)}</span>` : ''}</header>
    <p>${t('settings.project_intro')}</p>
    ${about ? `<dl class="kv"><dt>${t('help.publisher')}</dt><dd>${esc(about.publisher)}</dd><dt>${t('help.license')}</dt><dd>${esc(about.license)}</dd></dl>
    <details id="project-notices"><summary>${t('help.show_third_party_notices')}</summary>
    <p class="t-meta">${t('help.third_party_note')}</p><pre class="mono notices" id="notices-text" tabindex="0">${esc(about.notices || t('help.notices_missing'))}</pre></details>` : ''}
    <div class="chips">${buttons.filter(([url]) => url).map(([url, label]) => `<button class="btn btn-outline sm" data-action="fb-open" data-url="${esc(url)}">${ico('external', true)}${label}</button>`).join('')}</div>
    ${!about || !project?.links ? `<p class="t-meta">${t('settings.project_missing')}</p>` : ''}
  </section>${project?.star || ''}`;
}

export function render() {
  // Keep a speech draft through unrelated status updates only while the
  // same build and model are still available. Do not persist it on disk.
  const speechFields = ['audio-host-engine-speech', 'audio-host-model-speech', 'audio-host-voice', 'audio-host-sid'];
  const draftValues = speechFields.map(id => document.getElementById(id)?.value);
  const open = new Map([...el().querySelectorAll('details[id]')].map(d => [d.id, d.open]));
  const active = el().querySelector('[aria-current="location"]')?.dataset.group || 'updates';
  const existing = $('#project-body');
  const focusGroup = document.activeElement?.closest('.preferences-group')?.id;
  const onSummary = document.activeElement?.tagName === 'SUMMARY';
  if (existing && !projectCacheMatches(existing, S.settings, getLang())) {
    delete existing.dataset.loaded;
    existing.replaceChildren();
  }
  el().innerHTML = `
  <div class="page-head">
    <div><h1 class="t-display" id="h-settings" tabindex="-1">${t('common.settings')}</h1>
    <p class="t-meta">${t('settings.updates_startup_network_disk_cleanup')}</p></div>
    <button class="btn btn-pebble sm" data-action="settings-jump" data-group="general">${t('lang.' + getLang())}</button>
  </div>
  ${legacyBanner()}
  <div class="preferences">
    <nav class="preferences-nav" aria-label="${ta('common.settings')}">${groups.map(([id, icon]) => `<button type="button" class="btn btn-ghost sm" data-action="settings-jump" data-group="${id}" aria-controls="settings-${id}" ${active === id ? 'aria-current="location"' : ''}>${ico(icon, true)}${t('settings.group_' + id)}</button>`).join('')}</nav>
    <div class="preferences-list">${groups.map(([id, , body]) => `<details class="preferences-group" id="settings-${id}" ${(open.get('settings-' + id) ?? (id !== 'project')) ? 'open' : ''}>
      <summary><span><strong class="t-card">${t('settings.group_' + id)}</strong><span class="t-meta">${t('settings.note_' + id)}</span></span>${ico('chevron-down', true)}</summary>
      ${body()}</details>`).join('')}</div>
  </div>`;
  const fields = speechFields.map(id => document.getElementById(id));
  if (fields.every(Boolean) && draftValues.every(v => v !== undefined)
      && fields.slice(0, 2).every((field, i) => [...field.options].some(o => o.value === draftValues[i]))) {
    fields.forEach((field, i) => { field.value = draftValues[i]; });
  }
  const draft = document.getElementById(customInputId());
  if (draft) draft.value = T.customDraft;
  else { T.customRole = null; T.customShow = false; T.customDraft = ''; }
  const extUrl = document.getElementById('s-ext-url');
  if (extUrl && T.extDraft) extUrl.value = T.extDraft.url;
  const extProtocol = document.getElementById('s-ext-protocol');
  if (extProtocol && T.extDraft) extProtocol.value = T.extDraft.protocol;
  if (existing) $('#project-body').replaceWith(existing);
  for (const d of el().querySelectorAll('details[id]:not(.preferences-group)')) if (open.has(d.id)) d.open = open.get(d.id);
  const project = $('#settings-project');
  project.ontoggle = () => { if (project.open) loadProject(); };
  if (project.open) loadProject();
  if (onSummary && focusGroup) document.getElementById(focusGroup)?.querySelector('summary')?.focus({ preventScroll: true });
  applyVars(el());
  paintFontField();
  if (!H.auto && !H.autoAsked) { H.autoAsked = true; loadAuto(); }
  if (S.remote?.enabled && T.fw === undefined) loadFw();
  if (T.cli === undefined) loadCli();
  if (T.audioHosts === undefined) loadAudioHosts();
}

export function update(what) {
  if (what === 'github' || (what === 'refresh' && $('#project-body')?.dataset.repo !== (S.settings?.feedback_repo || ''))) {
    const host = $('#project-body');
    if (host) delete host.dataset.loaded;
    if ($('#settings-project')?.open) loadProject();
  }
  if (what === 'engupd') { paintEngUpd(); return; }
  // An update-download tick only moves its bar (issue #70); the state change redraws the card.
  if (what === 'update' && S.update?.state === 'downloading') {
    const bar = document.getElementById('upd-dl-bar');
    if (bar && patchBar(bar, S.update.pct)) return;
  }
  // The Linux download ticks the same way, into its own bar.
  if (what === 'linux' && S.linux?.state === 'downloading') {
    const bar = document.getElementById('lin-dl-bar');
    if (bar && patchBar(bar, S.linux.pct)) return;
  }
  if (what === 'remote' || what === 'gateway' || ['update', 'linux', 'refresh', 'legacy', 'import', 'hub', 'move'].includes(what)) {
    // Do not rebuild the page under a field the user is typing in.
    const a = document.activeElement;
    if (a && el().contains(a) && /^(INPUT|TEXTAREA)$/.test(a.tagName) && a.type !== 'checkbox' && a.type !== 'radio') return;
    if (T.busy) return;
    const sy = $('#main').scrollTop; render(); $('#main').scrollTop = sy;
  }
}

function savedUiFont() {
  return normalizeUiFont(S.settings?.ui_font);
}
function fontDraftValue() {
  return T.fontDraft === null ? savedUiFont() : T.fontDraft;
}
function fontErrorText() {
  return T.fontError ? t(T.fontError.key, T.fontError.params || {}) : '';
}
function syncFontControls() {
  const disabled = !!T.fontBusy;
  const input = document.getElementById('s-ui-font');
  if (input) input.disabled = disabled;
  for (const action of ['ui-font-apply', 'ui-font-cancel', 'ui-font-reset']) {
    const button = document.querySelector(`[data-action="${action}"]`);
    if (button) button.disabled = disabled;
  }
  const field = document.getElementById('field-ui-font');
  if (field) field.setAttribute('aria-busy', disabled ? 'true' : 'false');
}
/** Paints only the local preview/status and the draft input value; the global root font changes on apply only. */
function paintFontField() {
  const raw = fontDraftValue();
  const input = document.getElementById('s-ui-font');
  const preview = document.getElementById('ui-font-preview');
  const status = document.getElementById('ui-font-status');
  const invalid = !!fontInputState(raw).error || T.fontError?.key === 'settings.ui_font_invalid';
  if (input) {
    if (input.value !== raw) input.value = raw;
    if (invalid) input.setAttribute('aria-invalid', 'true');
    else input.removeAttribute('aria-invalid');
  }
  if (preview) preview.style.fontFamily = composeFontStacks(raw).text;
  if (status) status.textContent = T.fontError ? fontErrorText() : (fontInputState(raw).error ? t('settings.ui_font_invalid') : '');
  syncFontControls();
}
function rememberFontDraft(value) {
  if (T.fontBusy) { paintFontField(); return; }
  T.fontDraft = typeof value === 'string' ? value : '';
  T.fontError = fontInputState(T.fontDraft).error ? { key: 'settings.ui_font_invalid' } : null;
  paintFontField();
}
function cancelFontDraft() {
  if (T.fontBusy) return;
  T.fontDraft = null;
  T.fontError = null;
  paintFontField();
}
async function saveUiFont(target, rawForRetry) {
  if (T.fontBusy) return false;
  T.fontBusy = true;
  T.fontDraft = rawForRetry;
  T.fontError = null;
  syncFontControls();
  try {
    const ans = await api.setSettings({ ui_font: target });
    let saved = target;
    if (ans && typeof ans === 'object' && Object.prototype.hasOwnProperty.call(ans, 'ui_font')) {
      saved = normalizeUiFont(ans.ui_font);
    }
    S.settings = { ...(S.settings || {}), ...(ans && typeof ans === 'object' ? ans : {}), ui_font: saved };
    T.fontDraft = null;
    T.fontError = null;
    T.fontBusy = false;
    applyUiFont(saved);
    paintFontField();
    toast(t('settings.settings_saved'));
    return true;
  } catch {
    try {
      const now = await api.settings();
      if (now && typeof now === 'object') S.settings = { ...(S.settings || {}), ...now };
    } catch { /* keep the previous saved snapshot for the revert */ }
    applyUiFont(S.settings?.ui_font);
    T.fontDraft = rawForRetry;
    T.fontError = { key: 'settings.ui_font_not_saved' };
    T.fontBusy = false;
    paintFontField();
    toast(t('settings.ui_font_not_saved'), 'error');
    return false;
  }
}
async function applyFontDraft() {
  if (T.fontBusy) return false;
  const input = document.getElementById('s-ui-font');
  const raw = input ? input.value : (T.fontDraft === null ? savedUiFont() : T.fontDraft);
  T.fontDraft = typeof raw === 'string' ? raw : '';
  const state = fontInputState(T.fontDraft);
  if (state.error) {
    T.fontError = { key: 'settings.ui_font_invalid' };
    paintFontField();
    toast(t('settings.ui_font_invalid'), 'error');
    return false;
  }
  return saveUiFont(state.value, T.fontDraft);
}
async function resetUiFont() {
  if (T.fontBusy) return false;
  T.fontDraft = '';
  T.fontError = null;
  paintFontField();
  return saveUiFont('', '');
}

const SOURCE_KEYS = ['endpoints', 'modelscope_endpoints', 'github_mirrors', 'source_order'];
async function patch(p, msg = lz('settings.settings_saved')) {
  // A list the person edits by hand is their own order from here on: the check's suggestion is put aside rather than
  // left on screen describing settings that no longer exist.
  // `network_source` means the patch is the check's own suggested order (an explicit click), not a hand edit.
  if (NET.report && !p.network_source && SOURCE_KEYS.some((k) => k in p)) NET.kept = true;
  let saved = true;
  try { S.settings = await api.setSettings(p); toast(msg); }
  catch (e) {
    saved = false;
    toast(e?.message || String(e), 'error');
    try { S.settings = await api.settings(); } catch { /* keep the previous snapshot; the save error was already shown */ }
  }
  // The effective source follows the setting, so the address field must not show the old one after a change.
  if (Object.prototype.hasOwnProperty.call(p, 'update_endpoint')) S.update = await api.updateStatus().catch(() => S.update);
  render();
  return saved;
}

export const actions = {
  'ui-font-apply'() { return applyFontDraft(); },
  'ui-font-cancel'() { cancelFontDraft(); },
  'ui-font-reset'() { return resetUiFont(); },
  'open-audio'() { go('audio'); },
  async 'audio-host-refresh'() {
    T.audioHostError = null;
    T.audioHosts = undefined;
    await loadAudioHosts(true);
  },
  async 'audio-host-start'(b) {
    const kind = b.dataset.kind === 'speech' ? 'speech' : 'transcriptions';
    if (T.audioHostOps.has(kind)) return;
    const engine_id = document.getElementById(`audio-host-engine-${kind}`)?.value || '';
    const model_id = document.getElementById(`audio-host-model-${kind}`)?.value || '';
    if (!engine_id || !model_id) { T.audioHostError = t('audio.host_no_candidates'); render(); return; }
    const options = kind === 'speech' ? speechHostOptions(
      document.getElementById('audio-host-voice')?.value ?? '',
      document.getElementById('audio-host-sid')?.value ?? '',
    ) : {};
    if (!options) { toast(t('audio.host_voice_invalid'), 'error'); return; }
    const operation = { starting: true };
    T.audioHostOps.set(kind, operation); T.audioHostError = null; render();
    try {
      const result = await api.audioHostStart({ kind, engine_id, model_id, ...options });
      if (T.audioHostOps.get(kind) !== operation) return;
      if (result?.[kind]?.ready) toast(t('audio.host_started'), 'success');
      else toast(result?.listening ? t('audio.host_pending') : t('audio.host_offline'));
    } catch (e) {
      if (T.audioHostOps.get(kind) !== operation) return;
      T.audioHostError = e.message || String(e); toast(T.audioHostError, 'error');
    }
    T.audioHostOps.delete(kind); await loadAudioHosts(true);
  },
  async 'audio-host-stop'(b) {
    const kind = b.dataset.kind === 'speech' ? 'speech' : 'transcriptions';
    const active = T.audioHostOps.get(kind);
    if (active?.stopping) return;
    T.audioStopErrors.delete(kind);
    T.audioHostOps.set(kind, { starting: active?.starting === true, stopping: true }); T.audioHostError = null; render();
    try { await api.audioHostStop({ kind }); toast(t('audio.host_stopped'), 'success'); }
    catch (e) { const message = e.message || String(e); T.audioStopErrors.set(kind, message); toast(message, 'error'); }
    T.audioHostOps.delete(kind); await loadAudioHosts(true);
  },
  'settings-jump'(b) {
    const d = document.getElementById('settings-' + b.dataset.group);
    d.open = true;
    for (const item of el().querySelectorAll('.preferences-nav button')) {
      if (item.dataset.group === b.dataset.group) item.setAttribute('aria-current', 'location');
      else item.removeAttribute('aria-current');
    }
    if (b.matches('.page-head button')) {
      const language = d.querySelector('[name=ui_language]:checked');
      if (language) { language.focus(); language.closest('.field').scrollIntoView({ block: 'center' }); return; }
    }
    d.querySelector('summary').focus({ preventScroll: true });
    d.scrollIntoView({ block: 'start' });
  },
  ...engUpdActions,
  ...byokActions,
  async 'ext-add'(b) {
    if (T.extBusy) return;
    const protocol = document.getElementById('s-ext-protocol')?.value || '';
    const url = (document.getElementById('s-ext-url')?.value || '').trim();
    let next;
    try {
      next = addExternalService(S.settings?.external_services || [], protocol, url);
    } catch {
      return bad(b, t('external_services.invalid'));
    }
    if (!next.added) return toast(t('external_services.exists'), 'info');
    T.extBusy = true;
    T.extDraft = { protocol, url };
    render();
    try {
      if (await patch({ external_services: next.services }, t('external_services.added'))) T.extDraft = null;
    } finally { T.extBusy = false; render(); }
  },
  async 'ext-remove'(b) {
    if (T.extBusy) return;
    let next;
    try {
      next = removeExternalService(S.settings?.external_services || [], b?.dataset?.protocol || '', b?.dataset?.url || '');
    } catch {
      return bad(b, t('external_services.invalid'));
    }
    if (!next.removed) return;
    T.extBusy = true;
    render();
    try { await patch({ external_services: next.services }, t('external_services.removed')); }
    finally { T.extBusy = false; render(); }
  },
  // ---- the network check (0.1.8): probe every source, show what answered, and apply the suggested order only
  // when the person clicks it. The report itself writes nothing.
  async 'netdiag-run'() {
    if (NET.busy) return;
    NET.busy = true; NET.error = null; render();
    await diagnose({ timeout_ms: 4500 });
    NET.busy = false; render();
  },
  async 'netdiag-apply'() {
    const rec = suggestion();
    if (!rec) return;
    // The suggestion becomes the order, so it stops being shown as one, and the patch records it as the confirmed choice
    // (`network_source: detected`), not as a hand edit.
    markApplied();
    await patch(patchOf(rec), t('netdiag.suggest.applied'));
  },
  'netdiag-keep'() { NET.kept = true; render(); toast(t('netdiag.suggest.kept')); },
  async 'netdiag-next'(b) {
    const what = b.dataset.next;
    if (what === 'import_model') { go('models'); toast(t('netdiag.next.import_hint'), 'folder'); return; }
    if (what === 'engine_import') { go('engines'); toast(t('netdiag.next.engine_hint'), 'engine-llama'); return; }
    if (what === 'copy_link') { await copyButton(b, linkText(NET.report), t('netdiag.next.copied')); return; }
    if (what === 'manual_update') {
      try { await api.openUrl('https://plinth.sc117.org/'); } catch (e) { bad(b, e.message || String(e)); }
    }
  },

  async 'upd-check'(b) {
    T.checking = true; T.notesOpen = false; render();
    try { S.update = await api.updateCheck(true); } catch (e) { S.update = { ...S.update, state: 'error', message: e.message }; }
    T.checking = false; render();
  },
  async 'upd-install'(b) { try { await api.updateDownload(true); } catch (e) { bad(b, e.message); } },
  async 'upd-later'(b) { try { await api.updateDownload(false); S.update = await api.updateStatus(); render(); } catch (e) { bad(b, e.message); } },
  'upd-notes-more'() { T.notesOpen = !T.notesOpen; render(); },
  async 'upd-release-notes'(b) { try { await api.openUrl(b.dataset.url); } catch (e) { bad(b, e.message || String(e)); } },
  async 'upd-install-pending'(b) { try { await api.updateCheck(true); await api.updateDownload(true); } catch (e) { bad(b, e.message); } },
  // ---- Linux packages (0.1.7): the AppImage replaces itself, the .deb is only downloaded and installed by the person.
  async 'linux-upd-check'(b) {
    try { S.linux = await api.linuxUpdateCheck(); } catch (e) { bad(b, e.message); S.linux = await api.linuxUpdateStatus().catch(() => S.linux); }
    render();
  },
  async 'linux-upd-download'(b) {
    try { S.linux = await api.linuxUpdateDownload(); } catch (e) { bad(b, e.message); S.linux = await api.linuxUpdateStatus().catch(() => S.linux); }
    render();
  },
  async 'linux-upd-relaunch'(b) { try { await api.linuxUpdateRelaunch(); } catch (e) { bad(b, e.message); } },
  async 'linux-upd-folder'(b) { try { await api.linuxUpdateOpenFolder(); } catch (e) { bad(b, e.message); } },
  'tok-toggle'(b) {
    T.tokShow = !T.tokShow;
    const inp = document.getElementById('s-hf-token');
    if (inp) inp.type = T.tokShow ? 'text' : 'password';
    b.setAttribute('aria-pressed', String(T.tokShow));
    b.setAttribute('aria-label', `${T.tokShow ? t('settings.hide') : t('settings.show')}${t('settings.token_2')}`);
    b.innerHTML = ico(T.tokShow ? 'eye-off' : 'eye');
  },
  async 'tok-save'(b) {
    const v = (document.getElementById('s-hf-token')?.value || '').trim();
    if (!v) return bad(b, t('settings.paste_the_token_first'));
    if (/\s/.test(v)) return bad(b, t('settings.a_token_shouldnt_contain_spaces'));
    T.tokDraft = ''; T.tokShow = false; T.tokEdit = false;
    await patch({ hf_token: v }, t('settings.token_saved'));
  },
  'tok-edit'() { T.tokEdit = true; T.tokDraft = ''; render(); document.getElementById('s-hf-token')?.focus(); },
  'tok-cancel'() { T.tokEdit = false; T.tokDraft = ''; T.tokShow = false; render(); },
  async 'tok-clear'(b) {
    if (!(await confirmDialog({ title: t('settings.clear_the_hugging_face_access'), body: t('settings.without_it_models_that_need'), ok: t('settings.clear'), cancel: t('settings.keep_it'), danger: true }))) return;
    T.tokDraft = ''; T.tokShow = false; T.tokEdit = false;
    await patch({ hf_token: '' }, t('settings.token_cleared'));
  },
  async 'tok-open'(b) { try { await api.openUrl(TOKEN_URL); } catch (e) { bad(b, e.message || String(e)); } },
  'mstok-toggle'(b) {
    T.msTokShow = !T.msTokShow;
    const inp = document.getElementById('s-ms-token');
    if (inp) inp.type = T.msTokShow ? 'text' : 'password';
    b.setAttribute('aria-pressed', String(T.msTokShow));
    b.setAttribute('aria-label', `${T.msTokShow ? t('settings.hide') : t('settings.show')}${t('settings.token_2')}`);
    b.innerHTML = ico(T.msTokShow ? 'eye-off' : 'eye');
  },
  async 'mstok-save'(b) {
    const v = (document.getElementById('s-ms-token')?.value || '').trim();
    if (!v) return bad(b, t('settings.paste_the_token_first'));
    if (/\s/.test(v)) return bad(b, t('settings.a_token_shouldnt_contain_spaces'));
    T.msTokDraft = ''; T.msTokShow = false; T.msTokEdit = false;
    await patch({ modelscope_token: v }, t('settings.token_saved'));
  },
  'mstok-edit'() { T.msTokEdit = true; T.msTokDraft = ''; render(); document.getElementById('s-ms-token')?.focus(); },
  'mstok-cancel'() { T.msTokEdit = false; T.msTokDraft = ''; T.msTokShow = false; render(); },
  async 'mstok-clear'(b) {
    if (!(await confirmDialog({ title: t('settings.clear_the_modelscope_access'), body: t('settings.without_it_modelscope_files'), ok: t('settings.clear'), cancel: t('settings.keep_it'), danger: true }))) return;
    T.msTokDraft = ''; T.msTokShow = false; T.msTokEdit = false;
    await patch({ modelscope_token: '' }, t('settings.token_cleared'));
  },
  async 'mstok-open'(b) { try { await api.openUrl(MS_TOKEN_URL); } catch (e) { bad(b, e.message || String(e)); } },  'snip-guide'(b) { T.guide = b.dataset.g; render(); },
  async 'remote-refresh'(b) { await refreshRemote(); T.fw = undefined; render(); toast(t('settings.address_refreshed'), 'refresh'); },
  'rk-toggle'(b) {
    const k = b.dataset.k, key = S.remoteKeys?.[k === 'access' ? 'access_key' : 'management_key'];
    if (!key) return bad(b, t('settings.cant_read_the_key'));
    T.show[k] = !T.show[k];
    const box = document.getElementById(`rk-${k}`);
    box.textContent = T.show[k] ? key : MASK;
    b.setAttribute('aria-pressed', String(T.show[k]));
    b.setAttribute('aria-label', `${T.show[k] ? t('settings.hide') : t('settings.show')}${k === 'access' ? t('settings.access_key') : t('settings.admin_key')}`);
    b.innerHTML = ico(T.show[k] ? 'eye-off' : 'eye');
    if (k === 'access') { const sec = document.getElementById('sec-snippets'); if (sec) sec.outerHTML = snippetCard(); }
  },
  'rk-copy'(b) {
    const k = b.dataset.k, key = S.remoteKeys?.[k === 'access' ? 'access_key' : 'management_key'];
    if (!key) return bad(b, t('settings.cant_read_the_key'));
    copyButton(b, key, t('common.copied'));
  },
  'rk-custom'(b) {
    T.customRole = b.dataset.k; T.customShow = false; T.customDraft = ''; render();
    document.getElementById(customInputId())?.focus();
  },
  'rk-custom-toggle'(b) {
    T.customShow = !T.customShow;
    const inp = document.getElementById(customInputId());
    if (inp) inp.type = T.customShow ? 'text' : 'password';
    b.setAttribute('aria-pressed', String(T.customShow));
    b.setAttribute('aria-label', `${T.customShow ? t('settings.hide') : t('settings.show')}${customLabel()}`);
    b.innerHTML = ico(T.customShow ? 'eye-off' : 'eye');
  },
  'rk-custom-cancel'() { T.customRole = null; T.customShow = false; T.customDraft = ''; render(); },
  async 'rk-custom-save'(b) {
    const v = (document.getElementById(customInputId())?.value || '').trim();
    const role = T.customRole;
    if (!role || T.busy) return;
    const admin = role === 'management';
    if (v.length < (admin ? 20 : 16) || v.length > 128 || !/^[\x21-\x7e]+$/u.test(v)) {
      return bad(b, t(admin ? 'settings.management_key_rule' : 'settings.an_access_key_needs'));
    }
    if (admin && (v === S.remoteKeys?.access_key || v === S.remoteKeys?.management_key)) return bad(b, t('settings.management_key_distinct'));
    const title = t(admin ? 'settings.replace_management_key_title' : 'settings.replace_access_key_title');
    const body = t(admin ? 'settings.replace_management_key_body' : 'settings.replace_access_key_body');
    const ok = t(admin ? 'settings.save_management_key' : 'settings.replace_access_key');
    if (!(await confirmDialog({ title, body: `<p>${body}</p>`, ok, cancel: t('settings.keep_the_old_one'), danger: true }))) return;
    T.busy = role; T.customDraft = ''; T.customShow = false; T.show[role] = false; render();
    try {
      if (admin) await api.remoteSetManagementKey(v, true);
      else await api.remoteSetAccessKey(v, true);
      T.customRole = null;
      await refreshRemote();
      toast(t(admin ? 'settings.management_key_replaced' : 'settings.access_key_replaced'), 'success');
    } catch (e) {
      await refreshRemote().catch(() => {});
      toast(admin ? t('settings.management_key_failed') : e.message || String(e), 'error');
    }
    T.busy = null; T.fw = undefined; render();
  },
  async 'rk-regen'(b) {
    const k = b.dataset.k, name = k === 'access' ? t('settings.access_key') : t('settings.admin_key');
    if (!(await confirmDialog({ title: t('settings.regenerate_2', { name }), body: `<p>${t('settings.the_old_key_stops_working', { name })}</p><p>${k === 'access' ? t('settings.plinth_on_this_pc_picks') : t('settings.the_new_admin_key_is')}</p>`, ok: t('settings.regenerate_3'), cancel: t('settings.keep_the_old_one'), danger: true }))) return;
    try { await api.remoteRegenerate(k, true); await refreshRemote(); T.show[k] = false; render(); toast(t('settings.replaced_the_old_one_no', { name }), 'refresh'); }
    catch (e) { bad(b, e.message || String(e)); }
  },
  'fw-recheck'() { T.fw = undefined; loadFw(true); },
  async 'fw-open'(b) {
    const f = T.fw;
    if (!f?.command) return bad(b, t('settings.cant_read_the_firewall_state'));
    const ok = await confirmDialog({
      title: t('settings.allow_a_local_network_port'),
      body: `<p>${th('settings.plinth_runs_the_command_below', { port: String(f.port) })}</p><pre class="code" tabindex="0">${esc(f.command)}</pre><p>${th('settings.after_you_click_continue_windows')}</p>`,
      ok: t('common.resume'),
      cancel: t('common.cancel'),
    });
    if (!ok) return;
    T.fw = { loading: true }; paintFw();
    try { T.fw = await api.firewallOpen(true); toast(T.fw.rule_exists ? t('settings.port_is_allowed') : t('settings.couldnt_add_the_rule'), T.fw.rule_exists ? 'success' : 'warning'); }
    catch (e) { T.fw = { ...(f || {}), error: undefined, loading: false }; toast(e.message || String(e), 'error'); }
    paintFw();
  },
  async 'storage-open'() {
    const p = activePath();
    if (!p) return;
    try { await api.reveal(p); } catch (e) { toast(e.message || String(e), 'error'); }
  },
  async 'storage-add'(b) {
    if (MOVE.adding) return;
    MOVE.adding = true; render();
    try {
      const dir = await api.pickFolder();
      if (dir) { S.settings = await api.libraryRootAdd(dir); toast(t('storage.added_folder'), 'success'); }
    } catch (e) { toast(e.message || String(e), 'error'); }
    MOVE.adding = false; render();
  },
  'storage-use'(b) { openMoveChoice(b.dataset.path); },
  'storage-forget'(b) {
    const path = b.dataset.path;
    if (!path) return toast(t('storage.no_target'), 'error');
    FORGET.path = path;
    infoDialog({
      title: th('storage.forget_title', { path }),
      body: `<p>${t('storage.forget_body')}</p><p>${t('storage.forget_again')}</p>`,
      buttons: [{ label: t('storage.forget'), action: 'storage-forget-ok', primary: true }],
    });
  },
  async 'storage-forget-ok'() {
    const path = FORGET.path;
    FORGET.path = null;
    closeDlg(document.getElementById('dlg-info'));
    if (!path) return;
    try { S.settings = await api.libraryRootForget(path); toast(t('storage.forgotten'), 'success'); }
    catch (e) { toast(e.message || String(e), 'error'); }
    render();
  },
  async 'storage-path-only'(b) {
    const path = MOVE.target;
    if (!path) return bad(b, t('storage.no_target'));
    closeDlg(document.getElementById('dlg-info'));
    try {
      const r = await api.libraryRootActivate(path, 'path');
      S.settings = r.settings;
      await refresh(['library', 'engines']).catch(() => {});
      toast(t('storage.path_changed'), 'success');
    } catch (e) { toast(e.message || String(e), 'error'); }
    render();
  },
  async 'storage-move'(b) {
    const path = MOVE.target;
    if (!path) return bad(b, t('storage.no_target'));
    if (MOVE.plan && !MOVE.plan.fits) return bad(b, t('storage.move_no_space'));
    if (moveBlocked(MOVE.plan)) return bad(b, t('storage.move_unavailable'));
    if (MOVE.errCode === 'lib_move_target_not_empty' || MOVE.errCode === 'lib_move_source_missing') return bad(b, t('storage.move_not_offered'));
    closeDlg(document.getElementById('dlg-info'));
    try {
      const r = await api.libraryRootActivate(path, 'move');
      S.settings = r.settings;
      MOVE.run = r.move && r.move.state === 'running' ? r.move : { state: 'running', pct: 0, files_done: 0, files_total: 0, label: '' };
      toast(t('storage.move_started'), 'disk');
    } catch (e) { toast(e.message || String(e), 'error'); }
    render();
  },
  async 'storage-move-cancel'() {
    try { await api.libraryMoveCancel(); toast(t('storage.cancelling'), 'info'); } catch (e) { toast(e.message || String(e), 'error'); }
  },
  async 'cache-scan'() { T.scanning = true; T.cleaned = null; render(); try { T.scan = await api.cacheScan(); } catch (e) { toast(e.message, 'error'); } T.scanning = false; render(); },
  'cache-clean'() {
    const sc = T.scan; if (!sc) return;
    infoDialog({
      title: t('settings.clean_up_these_files'),
      body: `<p>${th('settings.this_deletes_other_that_no', { count: raw(sc.blobs.count), count2: raw(sc.derived.count), reclaim_bytes: raw(bytesExact(sc.reclaim_bytes)), disk: driveLetter(sc.disk), free_bytes: raw(sc.free_bytes != null ? bytesExact(sc.free_bytes) : t('common.cant_read')) })}</p><p>${t('settings.only_the_items_counted_above')}</p>`,
      buttons: [{ label: t('settings.confirm_cleanup'), action: 'cache-clean-ok', primary: true }],
    });
  },
  async 'cache-clean-ok'(b) {
    closeDlg(document.getElementById('dlg-info'));
    T.cleaning = true;
    try { T.cleaned = await api.cacheClean(true); T.scan = await api.cacheScan(); await refresh(['library', 'settings']); toast(t('settings.cleaned_up')); } catch (e) { toast(e.message, 'error'); }
    T.cleaning = false; render();
  },
  async 'diag-export'(b) {
    T.busyDiag = true; render();
    try { T.diag = await api.diagnostics(!!T.diagEngine); S.diag = T.diag; toast(t('settings.diagnostics_bundle_saved'), 'save'); } catch (e) { toast(e.message, 'error'); }
    T.busyDiag = false; notify('diag'); render();
  },
  async 'diag-reveal'() { try { await api.reveal(T.diag.path); } catch (e) { toast(e.message, 'error'); } },
  async 'legacy-import'(b) {
    const paths = (S.legacy?.folders || []).filter((f) => !f.imported).map((f) => f.path);
    if (!paths.length) return;
    T.legacyBusy = true; render();
    try {
      const r = await api.legacyImport(paths);
      const bad_ = r.results.filter((x) => !x.ok);
      toast(bad_.length ? t('settings.other_couldnt_be_added', { bad_: bad_.length, message: bad_[0].message }) : t('settings.added_to_the_model_library'), bad_.length ? 'error' : 'success');
    } catch (e) { toast(e.message, 'error'); }
    T.legacyBusy = false;
    S.legacy = await api.legacyNotice().catch(() => S.legacy);
    await refresh(['library']);
    notify('legacy');
  },
  async 'legacy-dismiss'() { await api.legacyDismiss(); S.legacy = { show: false }; notify('legacy'); },
};

export function onInput(e) {
  if (e.target?.id === 's-ui-font') { rememberFontDraft(e.target.value); return; }
  if (e.target?.id === 's-hf-token') T.tokDraft = e.target.value;
  if (e.target?.id === 's-ms-token') T.msTokDraft = e.target.value;
  if (e.target?.id === customInputId()) T.customDraft = e.target.value;
  if (e.target?.id === 's-ext-url') T.extDraft = { ...(T.extDraft || { protocol: document.getElementById('s-ext-protocol')?.value || 'openai' }), url: e.target.value };
}
export function onKey(e) {
  if (e.target?.id === 's-ui-font') {
    // Leave Enter/Escape to the IME while a Chinese/Japanese composition is active, including legacy keyCode 229.
    if (e.isComposing || e.keyCode === 229) return;
    if (T.fontBusy) return;
    if (e.key === 'Enter') { e.preventDefault(); return actions['ui-font-apply'](); }
    if (e.key === 'Escape') { e.preventDefault(); cancelFontDraft(); return; }
    return;
  }
  if (e.key === 'Enter' && e.target?.id === 's-hf-token') { e.preventDefault(); actions['tok-save'](document.querySelector('[data-action="tok-save"]')); }
  if (e.key === 'Enter' && e.target?.id === 's-ms-token') { e.preventDefault(); actions['mstok-save'](document.querySelector('[data-action="mstok-save"]')); }
  if (e.key === 'Enter' && e.target?.id === customInputId()) { e.preventDefault(); actions['rk-custom-save'](document.querySelector('[data-action="rk-custom-save"]')); }
}
export async function onChange(e) {
  const box = e.target;
  if (box.id === 's-ui-font') { rememberFontDraft(box.value); return; }
  if (!el().contains(box) && !box.closest?.('[data-view=workspace]')) return;
  if (box.id === 'diag-engine-log') { T.diagEngine = box.checked; return; }
  if (box.dataset?.cli === 'path') return cliPathChange(box);
  if (box.id === 's-ext-protocol') {
    T.extDraft = { ...(T.extDraft || { url: document.getElementById('s-ext-url')?.value || '' }), protocol: box.value };
    return;
  }
  // The unified API's own default for reasoning: a request that says nothing gets no thinking (off by default).
  if (box.dataset?.api) return patch({ api: { thinking_off_by_default: box.checked } });
  if (box.dataset?.dl) return downloadChange(box);
  if (box.dataset?.r) return remoteSwitch(box);
  if (box.dataset?.al && el().contains(box)) return autoChange(box);
  if (box.name === 'update_mode') return patch({ update_mode: box.value });
  if (box.name === 'source_order') return patch({ source_order: box.value });
  if (box.type === 'checkbox' && box.dataset?.s) {
    const k = box.dataset.s;
    return patch({ [k]: box.checked }, k === 'autostart' ? (box.checked ? t('settings.added_to_startup') : t('settings.removed_from_startup')) : t('settings.settings_saved'));
  }
  if (box.dataset?.s && el().contains(box)) {
    const k = box.dataset.s;
    const NUMERIC = new Set(['gateway_port', 'conversion_working_set_mib', 'conversion_private_mib', 'engine_ready_timeout_secs']);
    const LISTS = new Set(['endpoints', 'modelscope_endpoints', 'github_mirrors']);
    const v = LISTS.has(k) ? box.value.split('\n').map((x) => x.trim()).filter(Boolean) : NUMERIC.has(k) ? (box.value.trim() === '' ? 0 : +box.value) : box.value.trim();
    if (k === 'proxy') {
      const v2 = v.trim();
      if (v2 && !/^(https?|socks5):\/\/[^\s@\/]+(:\d+)?$/i.test(v2) && !/^(https?|socks5):\/\/[^\s@]+@[^\s@\/]+(:\d+)?$/i.test(v2)) return bad(box, `${t('settings.proxy_format_hint')} http://127.0.0.1:7890`);
    }
    if (LISTS.has(k) && !v.every((x) => /^https?:\/\//.test(x))) return bad(box, t('settings.the_address_must_start_with'));
    if (k === 'gateway_port' && !(v >= 1024 && v <= 65535)) return bad(box, t('settings.the_port_must_be_between'));
    if ((k === 'conversion_working_set_mib' || k === 'conversion_private_mib') && !(v === 0 || v >= 512)) return bad(box, t('settings.zero_or_at_least_512_mib'));
    if (k === 'engine_ready_timeout_secs' && !(v === 0 || (v >= 30 && v <= 86400))) return bad(box, t('settings.zero_or_30_to_86400_seconds'));
    if (k === 'update_endpoint' && v && !/^https:\/\/[^\s@\/]+|^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?(\/|$)/.test(v)) return bad(box, t('settings.the_update_address_must_start'));
    if (k === 'update_sources' && !v.every((x) => /^https:\/\/[^\s@\/]+|^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?(\/|$)/.test(x))) return bad(box, t('settings.the_update_address_must_start'));
    if (k === 'update_package_base' && v && !/^https:\/\/[^\s@\/]+(\/[^\s]*)?$/.test(v)) return bad(box, t('settings.the_update_mirror_must_start'));
    if ((k === 'feedback_repo' || k === 'hf_discussion_repo') && v && !/^[\w.-]+\/[\w.-]+$/.test(v)) return bad(box, t('settings.the_repository_name_must_look'));
    return patch({ [k]: v });
  }
  if (box.name === 'theme') { const m = await import('../main.js'); await m.setTheme(box.value, false); }
  if (box.name === 'ui_language') { const m = await import('../main.js'); try { await m.changeLanguage(box.value); toast(t('settings.language_changed', { lang: t(`lang.${getLang()}`) })); } catch (e) { toast(e.message, 'error'); } }
}

// With remote access on and the gateway really accepting, the guides show the LAN address and the access key (the
// app on this PC needs the key too). A closed gateway has no address to copy: its old port may belong to another
// program, and neither a LAN URL nor a made-up loopback one may stand in for it.
const remoteOn = () => !!(S.remote?.enabled && S.remote?.listening !== false && S.remote.urls?.length && S.remoteKeys?.access_key);
const URL_ = () => (remoteOn() ? S.remote.urls[0] : gatewayBase(S.gateway));
let maskKey = false;
/** The settings page shows the guides with the key hidden until the key row is revealed; copy buttons still carry the real one. */
const maskKeys = (on) => { maskKey = on; };
const KEY_ = () => (remoteOn() ? (maskKey ? '••••••••••••' : S.remoteKeys.access_key) : 'plinth');
const remoteGuide = remoteOn;
const GUIDES = {
  cherry: ['Cherry Studio', () => [t('onb.open_settings_model_services_and'), t('onb.choose_openai_as_the_provider'), th('onb.enter_as_the_api_address', { URL_: raw(URL_()) }), th('onb.enter_any_api_key_for', { KEY_: raw(KEY_()) }), th('onb.click_add_model_and_enter', { name: S.instance.name || t('onb.your_model_name') })], null],
  chatbox: ['Chatbox', () => [t('onb.open_settings_model_providers_and'), t('onb.choose_openai_api_compatible_as'), th('onb.enter_as_the_api_domain', { URL_: raw(URL_()) }), th('onb.enter_as_the_api_key', { KEY_: raw(KEY_()) })], null],
  webui: ['Open WebUI', () => [t('onb.open_admin_panel_settings_connections'), th('onb.webui_add_connection', { URL_: raw(URL_()), KEY_: raw(KEY_()) }), th('onb.webui_docker')], null],
  vscode: ['VS Code', () => [t('onb.continue_add_the_block_below')], () => `- name: ${S.instance.name || 'plinth-local'}\n  provider: openai\n  model: ${S.instance.name || 'plinth-local'}\n  apiBase: ${URL_()}\n  apiKey: ${KEY_()}`],
  claude: ['Claude Code', () => [t('onb.claude_code_uses_the_anthropic'), remoteOn() ? t('onb.the_address_has_no_v1') : t('onb.the_address_has_no_v1_2'), t('onb.plinth_converts_anthropic_format')], () => `$env:ANTHROPIC_BASE_URL = "${URL_().replace(/\/v1$/, '')}"\n$env:ANTHROPIC_AUTH_TOKEN = "${KEY_()}"\nclaude --model ${S.instance.name || 'plinth-local'}`],
};
