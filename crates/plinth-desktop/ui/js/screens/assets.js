// Downloaded models: what is on disk, where, whether its fingerprint is checked, and how much space is left.
import { $, esc, ico, toast, go, tabBar, fmtGb, hint, applyVars, mediaLabel, openDlg, closeDlg, errorBlock, redrawKeepFocus, later, confirmDialog, ENGINE_NAME } from '../util.js';
import { openLastGood, targetEngineFor } from '../lastgood.js';
import { S, setCurrent, card, instanceBusy, isRunningSelection, serverLibraryRow, currentSaveMessage, realFileName } from '../store.js';
import { api } from '../api.js';
import { searchFromLibrary } from './models.js';
import { hfNotices } from './workspace.js';
import { ensureModels, rowOf, visionBadge, multimodalBadge, modelSettingsBlock, defaultProfileFor, ask, idOf } from '../hub.js';
import { libraryFamilyIcon } from '../modelfamily.js';
import { fileRoleKey, libraryIdentity, quantOf } from '../modelidentity.js';
import { t, th, ta, raw } from '../i18n.js';
import { runActive } from '../downloadbadge.js';
import { launchNotice } from '../launchcheck.js';

const el = () => $('[data-view=assets]');

/** The removal dialog: the plan of the model picked last, the source checkbox and its second confirmation. */
const RM = { plan: null, id: null, source: false, second: false, busy: false, error: null };

/** The file picker (issue #163): the library row whose files are being chosen, the file picked, and whether the choice
 *  switches the running engine (a live model is stopped first) or is simply prepared/used. */
const FP = { lib: null, file: null, switching: false, busy: false, error: null };

const isMain = (f) => (f?.kind || 'model') === 'model';
const mainFiles = (l) => (l?.files || []).filter(isMain);
const roleLabel = (f) => t(fileRoleKey(f));
const roleIcon = (f) => (isMain(f) ? 'assets' : f.kind === 'draft' ? 'bolt' : f.kind === 'ple' ? 'cache' : 'eye');
/** `name-00002-of-00005.gguf`: one part of a split model. A split is one model with one entry, never one per part. */
const SHARD = /-(\d{5})-of-(\d{5})(?=\.[a-z0-9]+$)/i;

/** The runnable entries of a row: one per model file, except a split, which is one entry (its first part, with the size
 *  of every part). A later part without its first part is not offered on its own: a start reads the first part. */
function mainEntries(l) {
  const all = mainFiles(l);
  const sizes = new Map();
  for (const f of all) {
    const m = f.name.match(SHARD);
    if (m) sizes.set(f.name.slice(0, m.index), (sizes.get(f.name.slice(0, m.index)) || 0) + (Number(f.size_gb) || 0));
  }
  const out = [];
  const seen = new Set();
  for (const f of all) {
    const m = f.name.match(SHARD);
    if (!m) { out.push({ file: f, size: Number(f.size_gb) || 0, parts: 1 }); continue; }
    if (m[1] !== '00001') continue;
    const base = f.name.slice(0, m.index);
    if (seen.has(base)) continue;
    seen.add(base);
    out.push({ file: f, size: sizes.get(base) || Number(f.size_gb) || 0, parts: Number(m[2]) });
  }
  return out;
}

/** The file a row prepares when the person has not picked one now: the saved choice for this row (desktop settings,
 *  issue #163), then the model's current selection, then the row's first model entry. */
function preferredFile(l) {
  const entries = mainEntries(l);
  if (!entries.length) return (l.files || [])[0] || null;
  const saved = S.settings?.library_files?.[l.id];
  const cur = S.current?.repo === l.repo && (!l.revision || S.current.revision === l.revision) ? S.current.file : null;
  return (entries.find((e) => e.file.name === saved) || entries.find((e) => e.file.name === cur) || entries[0]).file;
}

/** The row whose model is the one loaded now (any of its files, a companion included). */
function runningRow(l) {
  return S.instance?.state === 'running' && serverLibraryRow()?.id === l.id;
}

/** The object the right-hand context panel is about: the row picked last (kept across redraws and updates), else the
 *  running model's row, else the first row of the library. A stopped model is never a second server object: the server
 *  card is only what the engine has loaded right now, and it points at this same library row. */
const SEL = { id: null };

/** Which row the page shows in its context panel. `S.modelsFocus` is a repo another screen asked the page to open
 *  (the downloads rows' "open model"); it is read once and then dropped. */
function selectedRow() {
  if (S.modelsFocus) {
    const focused = S.library.find((l) => l.id === S.modelsFocus) || S.library.find((l) => l.repo === S.modelsFocus);
    S.modelsFocus = null;
    if (focused) SEL.id = focused.id;
  }
  const picked = S.library.find((l) => l.id === SEL.id);
  if (picked) return picked;
  const running = serverLibraryRow();
  const row = running || S.library[0] || null;
  SEL.id = row?.id || null;
  return row;
}

/** Whether this listed file is the page's current selection. A file id names its own folder; a commit names its
 *  revision; a selection saved before ids existed (repo + file) names the unpinned main-first row the backend
 *  resolves, never another folder that only shares the name. */
function selectionMatches(l, file, cur = S.current) {
  if (!cur || cur.repo !== l.repo || cur.file !== file.name) return false;
  if (cur.library_id) return cur.library_id === file.id;
  if (cur.revision) return cur.revision === l.revision;
  if (l.id === l.repo + '@main') return true;
  if (l.revision) return false;
  const rows = (S.library || []).filter((r) => r.repo === l.repo && !r.revision);
  const holds = (r) => mainEntries(r).some(({ file: f }) => f.name === cur.file);
  const picked = rows.find((r) => r.id === l.repo + '@main' && holds(r)) || rows.find(holds);
  return picked?.id === l.id;
}

/** The card and its Launch Parameters action must agree even if saving the picker preference failed. */
function rowSelection(l, entries = mainEntries(l)) {
  if (entries.length < 2) return preferredFile(l);
  const selected = entries.find(({ file }) => selectionMatches(l, file));
  const saved = entries.find(({ file }) => file.name === S.settings?.library_files?.[l.id]);
  return (selected || saved || entries[0]).file;
}

/** For a multi-model folder the subtitle and family mark describe the running file, then the exact selection,
 *  then a remembered picker entry. The row name, disk total, file order and actual launch selection stay untouched. */
function rowPresentation(l) {
  const id = libraryIdentity(l, S.cards.get(l.repo)?.name || '');
  const entries = mainEntries(l);
  if (entries.length < 2) return { id, icon: libraryFamilyIcon(l) };
  const live = runningRow(l) && entries.find(({ file }) => file.name === S.instance.file);
  const file = live?.file || rowSelection(l, entries);
  return { id: { ...id, secondary: file.name }, icon: libraryFamilyIcon({ ...l, files: [file] }) };
}

/** One library row: the model's own name first, the file or folder it is stored under second, and the quantization as a
 *  tag (issue #84). A folder named only after its quantization is not a model name. The row selects the object on the
 *  left and carries the one primary action at its end; the right-hand panel holds the full context. */
function targetEngine(l, file) {
  return targetEngineFor(l, file, S.current);
}

function useButton(l, primary = false) {
  const i = S.instance;
  const multi = mainEntries(l).length > 1;
  const same = runningRow(l) && !multi && targetEngine(l, i.file) === i.engine;
  const style = primary ? 'btn-primary' : 'btn-outline sm';
  if (same) return `<button class="btn ${style}" data-action="goto" data-to="chat">${ico('chat', true)}${t('studio.chat_now')}</button>`;
  const live = i?.state === 'running';
  const label = multi ? t('assets.choose_a_model_file') : live ? t('assets.switch_to_this') : t('common.use_it');
  return `<button class="btn ${style}" data-action="asset-use" data-id="${esc(l.id)}" ${['starting', 'stopping'].includes(i?.state) ? 'disabled' : ''}>${ico(live ? 'refresh' : 'start', true)}${label}</button>`;
}

function libraryRow(l, selected) {
  const { id, icon } = rowPresentation(l);
  const quant = mainEntries(l).length === 1 && id.quant ? `<span class="badge mist plain" title="${ta('glossary.quant.name')}">${esc(id.quant)}</span>` : '';
  const here = runningRow(l);
  const roles = l.files.map((f) => `<span class="badge mist plain">${esc(roleLabel(f))}</span>`).join('');
  return `<li class="library-row${selected ? ' is-selected' : ''}" data-lib-id="${esc(l.id)}">
    <button class="object-select" type="button" data-action="asset-select" data-id="${esc(l.id)}" aria-pressed="${selected}">
      <span class="thumb th-sand fam-thumb">${icon}${selected ? `<span class="selection-mark" aria-hidden="true">${ico('check', true)}</span>` : ''}</span>
      <span class="object-copy"><strong class="model-name" title="${esc(id.name)}">${esc(id.name)}</strong><span class="t-meta mono model-sub" title="${esc(l.path)}">${esc(id.secondary)}</span></span>
      <span class="row-badges">${here ? `<span class="badge ink">${t('assets.running_this')}</span>` : ''}<span class="badge mist plain">${fmtGb(id.sizeGb || l.size_gb)}</span>${quant}${mainEntries(l).length > 1 ? `<span class="badge mist plain">${th('assets.file_count', { n: raw(mainEntries(l).length) })}</span>` : ''}</span>
    </button>
    <div class="object-actions">
      ${useButton(l)}
      <button class="btn btn-ghost sm" data-action="asset-params" data-id="${esc(l.id)}" title="${ta('assets.launch_params_hint')}">${ico('tuning', true)}${t('assets.launch_params')}</button>
      <button class="btn btn-ghost sm" data-action="asset-remove" data-id="${esc(l.id)}" aria-label="${ta('assets.remove_model')}">${ico('minus', true)}${t('common.remove')}</button>
    </div>
    <div class="row-fold"><details class="model-set" data-id="${esc(l.id)}"><summary class="t-meta">${esc(roleLabel(l.files[0] || {}))} · ${th('assets.file_roles', { n: raw(l.files.length) })}${roles ? '' : ''}</summary>
      <ul class="items file-roles">${fileLines(l)}</ul>
      ${perFileTags(l)}
    </details></div>
  </li>`;
}

/** The files of one row, each with its role, size and fingerprint state (the same facts the right-hand panel lists). */
function fileLines(l) {
  return l.files.map((f) => {
    const q = quantOf(f.name);
    const role = roleLabel(f);
    return `<li>${ico(roleIcon(f), true)}<span class="grow"><span class="t-item mono">${esc(f.name)}</span><span class="t-meta">${esc(role)}${q ? ` · ${esc(q)}` : ''} · ${fmtGb(f.size_gb)} · ${f.hash_state === 'ok' ? t('assets.fingerprint_verified') : t('assets.fingerprint_pending')}</span></span></li>`;
  }).join('');
}

/** Per-file badges and the per-model gateway settings (auto-load, vision projector); unchanged behaviour, now inside the
 *  row's fold so the object line stays one line (issue #163 / #73). */
function perFileTags(l) {
  return l.files.filter(isMain).map((f) => {
    const row = rowOf(f.id);
    return `<div class="file-tags">${l.files.length > 1 ? `<span class="t-meta mono model-sub" title="${esc(f.name)}">${esc(f.name)}</span>` : ''}${multimodalBadge(row?.multimodal, null)}${visionBadge(row)}${row?.auto_load === 'allow' ? `<span class="badge mist plain">${ico('bolt', true)}${t('common.allow_auto_load')}</span>` : ''}</div>${modelSettingsBlock(f.id)}`;
  }).join('');
}

/** The server card: only the instance the engine has loaded right now. Its facts come from the instance and the row it
 *  belongs to; stopping it removes the card, not the model (that stays in 模型库). */
function serverCardHtml(l, selected) {
  const i = S.instance;
  const name = i.name || l?.name || i.repo || '';
  const engine = ENGINE_NAME[i.engine || l?.engine] || i.engine || '';
  const stateWord = t(i.state === 'starting' ? 'downloads.server_starting' : i.state === 'stopping' ? 'downloads.server_stopping' : 'downloads.server_running');
  const quant = quantOf(i.file || '') ? `<span class="badge mist plain">${esc(quantOf(i.file))}</span>` : '';
  return `<article class="server-card${selected ? ' is-selected' : ''}" data-server-id="${esc(i.repo || '')}">
    <button class="object-select" type="button" data-action="asset-select" data-id="${esc(l?.id || '')}" aria-pressed="${selected}" ${l ? '' : 'aria-disabled="true"'}>
      <span class="thumb th-sage">${ico('pulse')}</span>
      <span class="object-copy"><strong class="model-name" title="${esc(name)}">${esc(name)}</strong><span class="t-meta mono model-sub" title="${esc(i.file)}">${esc(i.file || '')}</span></span>
      <span class="row-badges"><span class="badge ink">${esc(stateWord)}</span>${i.port ? `<span class="badge mist plain">:${esc(i.port)}</span>` : ''}</span>
    </button>
    <div class="object-actions">
      <button class="btn btn-primary sm" data-action="goto" data-to="chat" ${i.state === 'running' ? '' : 'disabled'}>${ico('chat', true)}${t('studio.chat_now')}</button>
      ${l ? `<button class="btn btn-outline sm" data-action="asset-params" data-id="${esc(l.id)}" title="${ta('assets.launch_params_hint')}">${ico('tuning', true)}${t('assets.launch_params')}</button>` : ''}
      <button class="btn btn-pebble sm" data-action="asset-stop" ${i.state === 'running' ? '' : 'disabled'}>${ico('stop', true)}${t('common.stop')}</button>
    </div>
    <div class="restart-note">${ico('info')}<span>${th('assets.server_params_note', { engine })}</span>${quant}</div>
  </article>`;
}

/** The right-hand context of the selected object: what it is, its files, its state, and the actions that belong to it. */
function detailHtml(l) {
  if (!l) {
    return `<aside class="model-detail" id="model-detail" aria-live="polite" aria-label="${ta('assets.selected_model')}">
      <div class="detail-head"><span class="thumb th-mist">${ico('assets')}</span><div class="grow"><p class="t-eyebrow">${t('assets.selected_empty_eyebrow')}</p><h2 class="t-section">${t('assets.selected_empty_title')}</h2></div></div>
      <p class="t-meta">${t('assets.selected_empty_body')}</p>
      <div class="detail-actions"><button class="btn btn-primary" data-action="goto" data-to="models/find">${ico('discover', true)}${t('common.choose_a_model')}</button><button class="btn btn-outline" data-action="import-open">${ico('folder', true)}${t('common.i_already_have_model_files')}</button></div>
    </aside>`;
  }
  const { id, icon } = rowPresentation(l);
  const i = S.instance;
  const here = runningRow(l);
  const server = here && l.id === (serverLibraryRow()?.id || '');
  const engine = ENGINE_NAME[i.engine || l.engine] || i.engine || '';
  const quant = mainEntries(l).length === 1 && id.quant ? `<span class="badge mist plain" title="${ta('glossary.quant.name')}">${esc(id.quant)}</span>` : '';
  const total = (l.files || []).reduce((a, f) => a + (Number(f.size_gb) || 0), 0);
  const rows = [
    ['assets.detail_state', here ? th('assets.detail_running', { port: raw(esc(i.port || '')), engine: raw(esc(engine)) }) : t(l.source === 'import' ? 'assets.import_in_place' : 'assets.detail_stopped')],
    ['assets.detail_size', fmtGb(total || l.size_gb)],
    ['assets.detail_location', l.path || ''],
    ['assets.detail_source', l.source === 'import' ? t('assets.import_in_place') : t('common.downloaded')],
  ];
  if (l.revision) rows.push(['assets.detail_revision', l.revision]);
  if (here) rows.push(['assets.detail_file', i.file || '']);
  return `<aside class="model-detail" id="model-detail" aria-live="polite" aria-label="${ta('assets.selected_model')}">
    <div class="detail-head">
      <span class="thumb th-sand fam-thumb">${icon}</span>
      <div class="grow"><p class="t-eyebrow">${server ? t('assets.selected_server') : t('assets.selected_model')}</p><h2 class="t-section model-name" title="${esc(id.name)}">${esc(id.name)}</h2><p class="t-meta">${esc(id.secondary)}</p></div>
      ${here ? `<span class="badge ink">${t('assets.running_this')}</span>` : ''}
    </div>
    <div class="file-tags">${quant}<span class="badge mist plain">${fmtGb(id.sizeGb || l.size_gb)}</span>${mainEntries(l).length > 1 ? `<span class="badge mist plain">${th('assets.file_count', { n: raw(mainEntries(l).length) })}</span>` : ''}</div>
    <div class="kv">${rows.map(([k, v]) => `<div><span class="kv-k">${t(k)}</span><span class="kv-v mono">${esc(v)}</span></div>`).join('')}</div>
    <div class="detail-actions">
      ${useButton(l, true)}
      <button class="btn btn-outline" data-action="asset-params" data-id="${esc(l.id)}">${ico('tuning', true)}${t('assets.launch_params')}</button>
    </div>
    ${mainEntries(l).length ? `<div class="detail-actions"><button class="btn btn-outline" data-action="asset-last-good" data-id="${esc(l.id)}">${ico('reset', true)}${t('lastGood.title')}</button></div>` : ''}
    <details class="fold" open><summary>${t('assets.detail_files')}</summary><div class="fold-body"><ul class="items file-roles">${fileLines(l)}</ul></div></details>
  </aside>`;
}

/** The disk card and the reuse card that used to sit beside the library: the physical facts behind every row. */
function storageCards() {
  const vols = S.hw?.volumes || [], root = S.settings?.library_root || '';
  return `<section class="card" aria-labelledby="h-vol">
    <header><h2 class="t-card" id="h-vol">${t('assets.disk')}</h2>${ico('disk')}</header>
    <ul class="items">${vols.map((v) => { const used = 1 - v.free_gb / v.total_gb; const here = root.toUpperCase().startsWith(v.mount.toUpperCase().slice(0, 2)); return `<li><span class="grow"><span class="t-item">${esc(v.mount)} ${here ? t('assets.the_model_library_is_here') : ''}</span><div class="bar" data-p="${used.toFixed(3)}" role="img" aria-label="${ta('assets.used', { used: Math.round(used * 100) })}"><i></i></div><span class="t-meta">${th('common.free', { free_gb: raw(fmtGb(v.free_gb)), total_gb: raw(fmtGb(v.total_gb)), media: mediaLabel(v.media) })}</span></span></li>`; }).join('')}</ul>
    <p class="t-meta">${th('assets.library_location_you_can_change', { root })}</p>
  </section>
  <section class="card" aria-labelledby="h-dd">
    <header><h2 class="t-card" id="h-dd">${t('assets.why_does_this_save_space')}</h2><span class="badge sage">${t('common.reuse')}</span></header>
    <p class="t-meta">${t('assets.plinth_decides_whether_two_files')}${hint('hardlink', t('common.what_is_a_hard_link'))}</p>
    <p class="t-num">${fmtGb(S.savedGb || 0)}</p><p class="t-meta">${t('assets.space_saved_by_reuse_in')}</p>
  </section>`;
}

export function render() {
  ensureModels();
  const total = S.library.reduce((a, l) => a + l.size_gb, 0);
  const query = $('#library-query')?.value || '';
  const sel = selectedRow();
  const server = serverLibraryRow();
  const live = instanceBusy();
  el().innerHTML = `
  <div class="page-head">
    <div>
      <div class="page-title-row"><h1 class="t-display" id="h-assets" tabindex="-1">${t('common.models')}</h1>
        <span class="badge mist plain">${th('assets.library_count', { n: raw(S.library.length) })}</span></div>
    </div>
    <div class="chips"><button class="btn btn-outline sm" data-action="import-open">${ico('folder', true)}${t('common.i_already_have_model_files')}</button><button class="btn btn-ghost sm" data-action="goto" data-to="models/find">${ico('discover', true)}${t('nav.find_models')}</button></div>
  </div>
  <div class="input-row grow-row library-search"><span class="si">${ico('search')}</span>
    <input class="input" id="library-query" type="search" value="${esc(query)}" placeholder="${ta('models.search_a_model_name_or')}" aria-label="${ta('common.search_models')}" autocomplete="off">
    <button class="btn btn-primary" data-action="asset-search">${t('common.search')}</button>
  </div>
  ${tabBar('models')}
  ${hfNotices()}
  <div class="model-space">
    <div class="model-index" aria-label="${ta('assets.object_list')}">
      <section class="model-index-section" aria-labelledby="h-model-servers">
        <div class="section-rule"><strong id="h-model-servers">${t('assets.model_servers')}</strong><span class="t-meta">${S.instance?.state === 'running' ? th('assets.server_count_note', { n: raw(1) }) : ''}</span></div>
        ${live ? serverCardHtml(server, !!server && sel?.id === server.id) : `<div class="empty"><p class="t-meta">${t('assets.no_server')}</p></div>`}
      </section>
      <section class="model-index-section" aria-labelledby="h-model-library">
        <div class="section-rule"><strong id="h-model-library">${t('assets.model_library')}</strong><span class="t-meta">${S.libraryIndexing ? t('assets.indexing_the_library') : th('assets.library_rule_note', { total: raw(fmtGb(total)) })}</span><button class="btn btn-ghost sm" data-action="hf-check">${ico('refresh', true)}${t('assets.check_for_new_model_versions')}</button></div>
        ${S.library.length ? `<ul class="items lib-list">${S.library.map((l) => libraryRow(l, l.id === sel?.id)).join('')}</ul>`
      : S.libraryIndexing ? `<div class="loading-row" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('assets.indexing_the_library')}</span></div>`
      : `<div class="empty"><p class="t-item">${t('assets.the_library_is_empty')}</p><p class="t-meta">${t('assets.download_one_on_the_models')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="models/find">${ico('discover', true)}${t('common.choose_a_model')}</button><button class="btn btn-outline sm" data-action="import-open">${ico('folder', true)}${t('common.i_already_have_model_files')}</button></div></div>`}
      </section>
    </div>
    <div class="stack"><div class="model-space-side">${detailHtml(sel)}</div>${storageCards()}</div>
  </div>`;
  applyVars(el());
}

export function update(what) {
  if (what === 'refresh' || what === 'current' || what === 'hub' || what === 'library' || what === 'instance') redrawKeepFocus(el(), render);
  // A switch in flight (the picker is open while the backend stops and loads): keep its busy line and the page behind
  // it current, so progress and the eventual error are seen where the choice was made (issue #163).
  if (what === 'instance' && FP.lib && $('#dlg-file')?.open) drawFiles();
}

const gbs = (n) => (n > 0 && n < 1_000_000 ? t('assets.under_1_mb') : fmtGb((n || 0) / 1e9));

/** The removal dialog's body: what goes, what stays, the space that really comes back, and the source choice. */
function removeHtml() {
  const p = RM.plan;
  if (!p) return '';
  const stuck = !!p.blocked;
  const sources = p.sources || [];
  const second = RM.source && sources.length > 0;
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-meta mono">${esc(p.id)}</p><h2 class="t-section" id="dr-t">${t('assets.remove_model')}</h2></div><button class="icon-btn" data-action="rm-cancel" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    <div class="stack-sm">
      <ul class="items">
        <li>${ico('assets', true)}<span class="grow"><span class="t-item">${t('assets.remove_record')}</span><span class="t-meta">${th('assets.remove_record_detail', { files: raw((p.library_files || []).length), size: raw(gbs(p.library_bytes)) })}</span></span></li>
        <li>${ico('dedup', true)}<span class="grow"><span class="t-item">${t('assets.remove_blobs')}</span><span class="t-meta">${(p.blobs || []).length ? th('assets.remove_blobs_detail', { blobs: raw(p.blobs.length), size: raw(gbs(p.blob_bytes)) }) : t('assets.remove_blobs_none')}</span></span></li>
        ${p.source_folder ? `<li>${ico('folder', true)}<span class="grow"><span class="t-item">${t('assets.remove_sources')}</span><span class="t-meta">${sources.length ? th('assets.remove_sources_detail', { files: raw(sources.length), size: raw(gbs(p.source_bytes)), folder: p.source_folder }) : t('assets.remove_sources_none')}</span></span></li>` : ''}
        ${(p.shared_sources || []).length ? `<li>${ico('lock', true)}<span class="grow"><span class="t-item">${t('assets.remove_shared')}</span><span class="t-meta">${th('assets.remove_shared_detail', { files: raw(p.shared_sources.length) })}</span></span></li>` : ''}
      </ul>
      <div class="verdict-box" data-level="${stuck ? 'insufficient' : 'smooth'}">${ico(stuck ? 'warning' : 'disk')}<p class="t-item grow">${stuck ? esc(t('assets.remove_running')) : (p.frees_now_bytes ? th('assets.space_now', { size: raw(gbs(p.frees_now_bytes)) }) : t('assets.space_none'))}</p></div>
      <p class="t-meta">${t('assets.space_hardlink_note')}</p>
      ${sources.length ? `<label class="switch"><input type="checkbox" id="rm-source" ${RM.source ? 'checked' : ''}><span class="track"></span><span>${t('assets.remove_source_switch')}<span class="hint"> ${t('assets.remove_source_switch_hint')}</span></span></label>` : ''}
      ${second ? `<div class="stack-sm">
        <p class="t-item">${th('assets.remove_source_list', { files: raw(sources.length), size: raw(gbs(p.source_bytes)) })}</p>
        ${RM.second ? `<div class="notice caution"><span class="grow"><b>${t('assets.remove_source_second')}</b><span class="t-meta">${th('assets.remove_source_second_detail', { files: raw(sources.length), size: raw(gbs(p.source_bytes)) })}</span></span></div>` : ''}
        <ul class="items">${sources.map((s) => `<li>${ico('link', true)}<span class="grow"><span class="t-item mono">${esc(s.path)}</span></span><span class="t-meta">${gbs(s.size)}</span></li>`).join('')}</ul>
        <p class="t-meta">${th('assets.space_after_bin', { size: raw(gbs(p.frees_after_empty_bytes)) })}</p>
      </div>` : ''}
      ${RM.error ? errorBlock({ what: t('assets.remove_failed'), why: RM.error, next: [] }) : ''}
    </div>
    <div class="foot"><button class="btn btn-ghost" data-action="rm-cancel" ${RM.busy ? 'disabled' : ''}>${t('common.cancel')}</button>
      <button class="btn ${RM.source ? 'btn-danger' : 'btn-primary'}" data-action="rm-confirm" ${stuck || RM.busy ? 'aria-disabled="true"' : ''}>${RM.source ? (RM.second ? t('assets.remove_do') : t('assets.remove_next')) : t('common.remove')}</button></div>
  </div>`;
}

function drawRemove() {
  const dlg = $('#dlg-remove');
  if (!dlg || !RM.plan) return;
  dlg.innerHTML = removeHtml();
  applyVars(dlg);
  openDlg(dlg);
}

async function loadPlan() {
  const { id, source } = RM;
  RM.plan = null;
  RM.error = null;
  const dlg = $('#dlg-remove');
  dlg.querySelector('[data-action="rm-confirm"]')?.setAttribute('disabled', '');
  try {
    const plan = await api.removePlan(id, source);
    if (RM.id !== id || RM.source !== source) return;
    RM.plan = plan;
    drawRemove();
  } catch (e) {
    if (RM.id !== id || RM.source !== source) return;
    closeDlg(dlg);
    toast(e.message, 'error');
  }
}

/** The file picker's body: every model file (quant and size), then the family's companions with their role and size.
 *  Shards of one split stay one entry (the first part is the one a start reads; the rest are listed under it). */
function fileDlgHtml() {
  const l = FP.lib;
  if (!l) return '';
  const main = mainEntries(l);
  const extra = (l.files || []).filter((f) => !isMain(f));
  const cur = FP.file?.name;
  const replacing = FP.switching && !(runningRow(l) && S.instance.file === cur && targetEngine(l, S.instance.file) === S.instance.engine);
  const row = (e) => {
    const f = e.file;
    const q = quantOf(f.name);
    const sel = f.name === cur;
    return `<button class="row${sel ? ' sel' : ''}" role="radio" aria-checked="${sel}" data-action="fp-file" data-file="${esc(f.name)}">
      <span class="grow"><span class="t-item">${esc(q || f.name)}${e.parts > 1 ? t('models.other_2', { split: e.parts }) : ''}</span><span class="t-meta mono">${esc(f.name)}</span><span class="t-meta">${esc(roleLabel(f))} · ${fmtGb(e.size)}</span></span>
      <span class="tail"><span class="t-item">${fmtGb(e.size)}</span>${sel ? `<span class="badge sage">${ico('check', true)}${t('common.selected')}</span>` : ''}</span></button>`;
  };
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-meta mono">${esc(l.repo)}</p><h2 class="t-section" id="df-t">${t('assets.choose_a_model_file')}</h2></div><button class="icon-btn" data-action="fp-close" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    ${replacing ? `<div class="notice" id="fp-switch-note">${ico('refresh')}<div class="grow"><p class="t-item">${th('assets.switch_stops_the_running', { name: [S.instance.name || S.instance.repo, S.instance.file, S.instance.port].filter(Boolean).join(' · ') })}</p><p class="t-meta">${t('assets.the_new_model_loads_after')}</p></div></div>` : ''}
    ${FP.busy ? `<div class="notice" id="fp-busy" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="grow">${t('assets.switching_and_loading')}</span></div>` : ''}
    <p class="t-meta">${t('assets.every_file_with_its_role')}</p>
    <div class="file-list" role="radiogroup" aria-label="${ta('assets.model_files')}">${main.length ? main.map(row).join('') : `<p class="t-meta">${t('assets.no_model_file_here')}</p>`}</div>
    ${extra.length ? `<h3 class="t-card">${t('assets.attached_files')}</h3><ul class="items file-roles">${extra.map((f) => `<li>${ico(roleIcon(f), true)}<span class="grow"><span class="t-item mono">${esc(f.name)}</span><span class="t-meta">${esc(roleLabel(f))}${quantOf(f.name) ? ` · ${esc(quantOf(f.name))}` : ''} · ${fmtGb(f.size_gb)}</span></span><span class="badge mist plain">${esc(roleLabel(f))}</span></li>`).join('')}</ul>` : ''}
    ${FP.error?.code ? launchNotice(FP.error, { button: false }) : FP.error ? errorBlock({ what: t('assets.the_switch_failed'), why: FP.error, next: [] }) : ''}
    <div class="foot"><button class="btn btn-ghost" data-action="fp-close" ${FP.busy ? 'disabled' : ''}>${t('common.cancel')}</button><button class="btn btn-primary" data-action="fp-go" ${FP.busy || !FP.file ? 'aria-disabled="true"' : ''}>${ico(FP.switching ? 'refresh' : 'start', true)}${replacing ? t('assets.switch_now') : t('assets.use_this_file')}</button></div>
  </div>`;
}

function drawFiles() {
  const dlg = $('#dlg-file');
  if (!dlg || !FP.lib) return;
  dlg.innerHTML = fileDlgHtml();
  applyVars(dlg);
  openDlg(dlg);
}

/** Opens the picker for one row; `switching` says the choice replaces the running model. */
export function chooseFiles(l, switching) {
  FP.lib = l;
  FP.file = preferredFile(l);
  FP.switching = !!switching;
  FP.target = { ...S.instance };
  FP.busy = false;
  FP.error = null;
  drawFiles();
}

/** Closes the picker and forgets the row: a late `instance://state` event must not redraw a picker that was dismissed
 *  (or already used), which would leave it open over the page it just navigated to. */
function closeFiles() {
  FP.lib = null;
  closeDlg($('#dlg-file'));
}

/** Persists the row's chosen file in the desktop settings, so the next "use" or switch opens with the same file.
 *  The writes are queued like the model selection: two quick picks cannot lose the first row's addition, and the
 *  map is built when the write runs, from the settings the previous answer left. A failure is answered, not
 *  thrown: the file is a convenience, the model choice below is the one that decides what the page does. */
let libraryFilesWrite = Promise.resolve();
async function rememberFile(l, name) {
  const write = libraryFilesWrite.then(() => {
    const map = { ...(S.settings?.library_files || {}), [l.id]: name };
    return api.setSettings({ library_files: map });
  });
  libraryFilesWrite = write.catch(() => {});
  try {
    const saved = await write;
    if (saved && typeof saved === 'object') S.settings = { ...(S.settings || {}), ...saved };
    return { ok: true };
  } catch (error) {
    return { ok: false, error };
  }
}

let filePickTicket = 0;

/** Prepares (or switches to) one file of a library row. A live engine is stopped by the backend first; the page then
 *  shows the switch's own progress and error on the Studio's slab. */
export async function useFile(l, w, switching) {
  if (!w) return;
  const target = FP.target;
  if (!switching && instanceBusy()) { closeFiles(); toast(t('assets.changed'), 'info'); return; }
  if (switching && !stillRunning(target)) { closeFiles(); toast(t('assets.changed'), 'info'); return; }
  if (runActive(S.run)) { closeFiles(); toast(t('downloads.busy'), 'info'); go('downloads'); return; }
  const revision = l.revision || null;
  // The row's own file id is the identity that names *this folder*: `main` and `v2` can hold a file with the same name,
  // and the old lookup without an identity reads `main` (or the first folder) for both. The listed entry supplies the id
  // (the picker passes the entry, a caller may pass only the name); a row without one cannot be told apart, so the action
  // stops here: nothing is written and no other folder is named.
  const entry = (l.files || []).find((x) => x.name === w.name) || w;
  const library_id = revision ? null : (entry.id || w.id || null);
  if (!revision && !library_id) {
    closeFiles();
    toast(t('assets.row_not_identified'), 'info');
    return;
  }
  const ticket = ++filePickTicket;
  await rememberFile(l, w.name);
  if (ticket !== filePickTicket) return;
  const previous = S.current;
  let engine = targetEngine(l, w.name);
  const sel = { repo: l.repo, file: w.name, engine, ...(revision ? { revision } : { library_id }) };
  // The running row and the running file of the picker land here too: go to the Studio and start nothing.
  if (isRunningSelection(sel)) {
    closeFiles();
    go('workspace');
    return;
  }
  if (switching) {
    FP.busy = true;
    FP.error = null;
    drawFiles();
    try {
      if (/\.gguf$/i.test(w.name)) {
        const id = entry.id || library_id || idOf(l.repo, w.name, revision);
        // A saved launch file is authoritative for this exact target, not a repository card or the old process.
        const bound = await launchEngineFor(id);
        if (bound) sel.engine = engine = bound;
      }
      if (ticket !== filePickTicket) return;
      if (!stillRunning(target)) { closeFiles(); toast(t('assets.changed'), 'info'); return; }
      if (S.current !== previous) { FP.busy = false; drawFiles(); return; }
      // A launch binding can turn the provisional engine choice into the exact running selection.
      if (isRunningSelection(sel)) {
        closeFiles();
        go('workspace');
        return;
      }
      const preset = S.settings?.presets?.[l.repo]?.[w.name] ?? null;
      const profile = await defaultProfileFor(l.repo, w.name, engine, revision, library_id);
      if (ticket !== filePickTicket) return;
      if (!stillRunning(target)) { closeFiles(); toast(t('assets.changed'), 'info'); return; }
      if (S.current !== previous) { FP.busy = false; drawFiles(); return; }
      const saved = await setCurrent(sel, { report: false });
      if (!saved.ok) {
        // The selection is still the saved one; the dialog stays open with the reason, so the same button retries.
        FP.busy = false;
        FP.error = currentSaveMessage(saved.error);
        drawFiles();
        return;
      }
      if (!stillRunning(target)) { closeFiles(); toast(t('assets.changed'), 'info'); return; }
      await api.switchTo(l.repo, w.name, engine, preset, profile, revision, library_id);
      closeFiles();
      go('workspace');
      toast(t('assets.switched_to', { name: w.name }), 'success');
    } catch (e) {
      FP.busy = false;
      FP.error = e.code === 'already_loading' ? e.message : e.coded || e.message;
      drawFiles();
    }
    return;
  }
  closeFiles();
  // Resolve only the engine. A card may recommend a different quant or omit this file entirely.
  const sameFile = previous?.repo === l.repo && previous.file === w.name
    && (previous.revision || null) === revision && selectionMatches(l, entry, previous);
  if (!sameFile && /\.gguf$/i.test(w.name)) {
    const id = entry.id || library_id || idOf(l.repo, w.name, revision);
    if (id) sel.engine = await paramsEngineFor(l, entry, revision, id);
    if (ticket !== filePickTicket || S.current !== previous || instanceBusy() || runActive(S.run)) return;
  }
  const saved = await setCurrent(sel, { loadCard: false });
  if (saved.ok) {
    // The confirmation the models page made for the rows that came through it; a main row or a pinned row was saved
    // directly before and stays quiet, as it was.
    if (!revision && l.id !== `${l.repo}@main`) toast(t('models.selected_2', { name: l.name || l.repo, quant: quantOf(w.name) }), 'success');
    go('workspace');
  }
}

async function launchEngineFor(id) {
  if (!id) return null;
  try {
    const r = await ask('GET', '/models/params', null, `model=${encodeURIComponent(id)}`);
    if (r?.exists !== false && r?.file?.engine) return r.file.engine;
  } catch { /* The backend still validates malformed launch files before starting. */ }
  return null;
}

/** The engine this row's file is bound to when it is not the current selection. Explicit bindings come first: the
 *  file's own launch file (the same value the Parameters page reads), a native pack row's engine, and the engine an
 *  instance is already serving. Without one, the card's own recommendation decides (the same order a model pick
 *  uses: the card's default, the file's verdict, then the first engine the card lists). Another model's selection is
 *  never borrowed, and a `.gguf` never picks an engine from its extension. */
async function paramsEngineFor(l, f, revision, id) {
  const pack = /\.(strata|basalt|ninfer)$/i.exec(String(f?.name || ''))?.[1]?.toLowerCase();
  if (pack) return pack;
  const bound = await launchEngineFor(id);
  if (bound) return bound;
  if (l.engine) return l.engine;
  if (S.instance?.repo === l.repo && S.instance.file === f.name && S.instance.engine) return S.instance.engine;
  const c = S.cards.get(l.repo) || await card(l.repo).catch(() => null);
  const cf = c ? (c.files || []).find((x) => x.name === f.name || x.variant_id === f.name || realFileName(c, x) === f.name) : null;
  if (cf?.native_engine) return cf.native_engine;
  if (c?.engine_default) return c.engine_default;
  if (cf?.verdict?.engine) return cf.verdict.engine;
  if (c?.engines?.[0]) return c.engines[0];
  return targetEngineFor(l, f.name, null);
}

/** Opens the one launch-parameter surface (`#/models/params/<id>`) for a library row. The selection is changed first, because
 *  that surface draws the model that is selected. Changing it while a download is still going cancels that task
 *  (store.js `abandonRun`), so that case asks — never silently. */
async function openParamsFor(l) {
  const f = runningRow(l) ? l.files.find(x => x.name === S.instance.file) : rowSelection(l);
  const revision = l.revision || null;
  // The clicked row's own file id is the identity this page writes under: `v2` and `main` can hold the same file name,
  // and only the id says which folder the page, the save and the start mean. Without one the operation is stopped and
  // nothing is written — an id is never invented from repo/file/revision (that is the old `main`-first lookup).
  const id = f ? (f.id || (revision ? idOf(l.repo, f.name, revision) : '')) : '';
  if (!f || !id) {
    toast(t('assets.row_not_identified'), 'info');
    return;
  }
  const isTarget = () => !!f && (S.current?.revision || null) === revision && selectionMatches(l, f);
  const pack = /\.(strata|basalt|ninfer)$/i.exec(String(f?.name || ''))?.[1]?.toLowerCase();
  if (!isTarget()) {
    if (S.run && runActive(S.run)) {
      const yes = await confirmDialog({ title: t('assets.params_stops_download'), body: t('assets.params_stops_download_body'), ok: t('assets.params_stops_download_ok') });
      if (!yes) return;
    }
    // A click on another model's row must not write another model's engine into this one. Resolve the target's own
    // binding (or its card's recommendation), and leave the current selection alone if it has become this one while
    // the card was read.
    if (!isTarget()) {
      const engine = await paramsEngineFor(l, f, revision, id);
      // The current selection became this one while the engine was read: it is the person's choice and is kept.
      if (!isTarget()) {
        const saved = await setCurrent({ repo: l.repo, file: f.name, engine, ...(revision ? { revision } : { library_id: f.id }) }, { loadCard: false });
        if (!saved.ok) return;
      }
    }
  } else if (pack && S.current?.engine !== pack) {
    // A native pack names its own engine. A selection remembered by an older build may still say llama.cpp.
    const saved = await setCurrent({ ...S.current, engine: pack }, { loadCard: false });
    if (!saved.ok) return;
  }
  // The one launch-parameter page has its own model-level address (issue #219); `#/prepare/config` stays the
  // Prepare entry to the same page for the current model.
  go(f ? `models/params/${encodeURIComponent(id)}` : 'prepare/config');
}

function stillRunning(i) {
  return S.instance.state === 'running' && ['repo', 'file', 'engine', 'pid', 'port'].every((key) => S.instance[key] === i[key]);
}

export function onKey(e) {
  if (e.target.id === 'library-query' && e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) actions['asset-search']();
}

export const actions = {
  'asset-search'() { searchFromLibrary($('#library-query').value); },
  // The object on the left is what the right-hand panel describes. A row that is still there keeps the selection when
  // the library is redrawn, so an update does not jump the panel to another model.
  'asset-select'(b) {
    const row = S.library.find((x) => x.id === b.dataset.id);
    if (!row) return;
    SEL.id = row.id;
    render();
    $(`[data-lib-id="${CSS.escape(row.id)}"] [data-action="asset-select"]`)?.focus();
  },
  'asset-last-good'(b) {
    const row = S.library.find((x) => x.id === b.dataset.id);
    if (row) openLastGood(row, mainEntries(row).map((e) => e.file), preferredFile(row), S.current, S.settings?.library_root);
  },
  // The one launch-parameter surface (0.1.9): `#/prepare/config`. It shows the selection the row stands for; switching
  // the selection away from a download that is still going cancels it, so that asks first (a deliberate, visible stop).
  async 'asset-params'(b) {
    const row = S.library.find((x) => x.id === b.dataset.id);
    if (row) await openParamsFor(row);
    else go('prepare/config');
  },
  async 'asset-stop'() {
    const i = { ...S.instance };
    if (i.state !== 'running') return;
    const yes = await confirmDialog({ title: t('assets.stop_title'), body: th('assets.stop_body', { name: i.file || i.name, engine: ENGINE_NAME[i.engine] || i.engine, port: i.port }), ok: t('common.stop'), danger: true });
    if (!yes || !stillRunning(i)) return;
    try { await api.stop(); } catch (e) { toast(e.message, 'error'); }
  },
  'import-open'() {
    go('models/find');
    const started = Date.now();
    const focusWhenReady = () => {
      const input = $('[data-view=models]:not([hidden]) #imp-path');
      if (input) {
        input.closest('.input-row').scrollIntoView({ block: 'center' });
        input.focus({ preventScroll: true });
      } else if (Date.now() - started < 2000) later(focusWhenReady, 50);
    };
    later(focusWhenReady, 0);
  },
  async 'hf-check'(b) {
    try { await api.hfCheck(); S.settings = await api.settings(); render(); toast((S.settings.hf_updates || []).length ? t('assets.some_models_have_been_updated') : t('assets.all_downloaded_models_are_up')); } catch (e) { toast(e.message, 'error'); }
  },
  // Use or switch to a library model (issue #163). A row with several model files opens the picker, which lists every
  // file with its role, size and quantization; a companion (a GGUF projector, an MTP draft layer) is never the model.
  async 'asset-use'(b) {
    const l = S.library.find((x) => x.id === b.dataset.id);
    if (!l || ['starting', 'stopping'].includes(S.instance?.state)) return;
    const switching = S.instance?.state === 'running';
    const main = mainEntries(l);
    if (main.length > 1 || (switching && !(runningRow(l) && targetEngine(l, S.instance.file) === S.instance.engine))) { chooseFiles(l, switching); return; }
    if (switching) { go('workspace'); return; }
    await useFile(l, main[0]?.file || preferredFile(l), switching);
  },
  'fp-file'(b) {
    const f = (FP.lib?.files || []).find((x) => x.name === b.dataset.file);
    if (!f) return;
    FP.file = f;
    FP.error = null;
    drawFiles();
    $(`#dlg-file [data-file="${CSS.escape(f.name)}"]`)?.focus();
  },
  'fp-close'() { if (!FP.busy) closeFiles(); },
  async 'fp-go'() {
    if (FP.busy || !FP.lib || !FP.file) return;
    await useFile(FP.lib, FP.file, FP.switching);
  },
  'asset-remove'(b) {
    RM.id = b.dataset.id; RM.source = false; RM.second = false; RM.busy = false; RM.error = null;
    loadPlan();
  },
  'rm-cancel'() { closeDlg($('#dlg-remove')); },
  async 'rm-confirm'(b) {
    if (RM.busy || !RM.plan || RM.plan.blocked) return;
    // The source deletion asks once more, with the list on screen: the first press only takes it to that step.
    if (RM.source && !RM.second) { RM.second = true; drawRemove(); $('#dlg-remove .notice.caution')?.scrollIntoView({ block: 'nearest' }); return; }
    RM.busy = true; RM.error = null; drawRemove();
    try {
      const r = await api.removeModel(RM.plan.id, RM.source, RM.source ? RM.plan.sources : []);
      closeDlg($('#dlg-remove'));
      if ((r.cleared || []).includes('current_model')) S.current = null;
      await import('../store.js').then((m) => m.refresh(['library', 'settings']));
      const cleared = (r.cleared || []).map((k) => t(k === 'current_model' ? 'assets.ref_current_model' : 'assets.ref_tutorial_choice'));
      const name = r.plan.id;
      toast(r.recycled.length ? t('assets.removed_and_recycled', { name, files: r.recycled.length }) : t('assets.removed', { name }));
      if (cleared.length) toast(t('assets.cleared_references', { what: cleared.join(t('sep.list')) }), 'info');
    } catch (e) {
      RM.busy = false; RM.error = e.message; drawRemove();
    }
  },
};

/** The source checkbox of the removal dialog: its own state, then the plan is asked again for the new numbers. */
export function onChange(e) {
  if (e.target?.id !== 'rm-source') return;
  RM.source = e.target.checked;
  RM.second = false;
  loadPlan();
}
