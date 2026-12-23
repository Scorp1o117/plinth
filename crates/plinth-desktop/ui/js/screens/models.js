// Models: find any Hugging Face model, see in plain words whether this PC can run it, pick a file, import your own.
import { $, $$, esc, ico, toast, bad, go, tabBar, fmtGb, fmtNum, verdictBadge, hint, openDlg, closeDlg, errorBlock, errParts, ENGINE_NAME, ENGINE_KIND, gb, importBar, applyVars, patchBar, patchText, authorLabel, quantLabel, candidateRows, setCandidateTicks } from '../util.js';
import { flip } from '../motion.js';
import { S, notify, librarySelection, setCurrent, live, refresh, realFileName } from '../store.js';
import { ensureModels, idOf, rowOf, visionBadge, multimodalBadge, modelSettingsBlock } from '../hub.js';
import { projectorNote } from '../visionstate.js';
import { packInLibrary, packLine, publishedPack } from '../nativepack.js';
import { cardFamilyIcon } from '../modelfamily.js';
import { currentPlan } from './prepare.js';
import { api, listen } from '../api.js';
import { importStorageHtml } from '../importstorage.js';
import { imeKeystroke } from '../compose.js';
import { quantOf } from '../modelidentity.js';
import { t, th, ta, lz, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=models]');
const M = { tab: 'rec', tier: null, query: '', list: [], picks: null, loading: false, error: null, loadingMore: false, next: null, moreError: null, searched: false, imp: null, detail: null, sel: null, probe: null, mtp: new Map(), mtpTask: null, mtpConfirm: null, mtpMode: 'safe' };
const TIERS = [[4, '4 GB'], [8, '8 GB'], [12, '12 GB'], [16, '16 GB'], [24, lz('models.24_gb_and_up')]];
let started = false;

let searchVersion = 0;
async function load() {
  const version = ++searchVersion;
  M.loading = true; M.error = null; M.loadingMore = false; M.next = null; M.moreError = null; M.searched = false; draw();
  try {
    const query = M.query.trim();
    const recommended = !query && M.tab === 'rec';
    if (recommended) {
      const result = await api.starters(M.tier);
      if (version !== searchVersion) return;
      M.picks = result;
      M.list = result.picks.map((p) => ({ ...p.card, _role: p.role }));
    } else {
      const page = await api.searchPage(query, !query && M.tab === 'dl' ? 'downloads' : 'trending');
      if (version !== searchVersion) return;
      M.picks = null;
      M.list = Array.isArray(page) ? page : (page?.cards || []);
      M.next = Array.isArray(page) ? null : (page?.next || null);
      M.searched = !!query;
    }
    M.list.forEach((c) => S.cards.set(c.repo, c));
  } catch (e) {
    if (version !== searchVersion) return;
    M.error = { what: t('models.no_results'), why: e.message, next: [{ label: t('models.see_recommendations'), action: 'models-reset' }] }; M.list = []; M.next = null;
  }
  M.loading = false; draw();
}

/** Load the next six cards of the current search. The cursor and query version are fixed when the
 *  click starts: a response that arrives after a new search is dropped, never appended to it. */
async function loadMore() {
  if (M.loading || M.loadingMore || !M.next) return;
  const version = searchVersion;
  const cursor = M.next;
  const keepFocus = document.activeElement?.dataset?.action === 'models-more';
  M.loadingMore = true; M.moreError = null; draw();
  if (keepFocus) el().querySelector('[data-action="models-more"]')?.focus();
  try {
    const query = M.query.trim();
    const page = await api.searchPage(query, !query && M.tab === 'dl' ? 'downloads' : 'trending', cursor);
    if (version !== searchVersion) return;
    const cards = Array.isArray(page) ? page : (page && Array.isArray(page.cards) ? page.cards : []);
    const replace = !Array.isArray(page) && page && page.replace === true;
    const seen = new Set(replace ? [] : M.list.map((c) => String(c.repo || '').toLowerCase()));
    const fresh = [];
    for (const c of cards) {
      const key = String(c.repo || '').toLowerCase();
      if (!key || seen.has(key)) continue;
      seen.add(key);
      fresh.push(c);
    }
    // A completed retry of a partial first page replaces it, so recovered cards return to their
    // ranked positions instead of being appended after lower-ranked cards. Normal pages append.
    M.list = replace ? fresh : M.list.concat(fresh);
    fresh.forEach((c) => S.cards.set(c.repo, c));
    M.next = !Array.isArray(page) && page && page.next ? page.next : null;
  } catch (e) {
    if (version !== searchVersion) return;
    M.moreError = e.message;
  }
  M.loadingMore = false; draw();
  if (keepFocus) el().querySelector('[data-action="models-more"]')?.focus();
}

/* ---------- the native Basalt pack (no conversion, and faster than converting a GGUF) ---------- */
// The words of the three states (js/nativepack.js decides which one a card is in) and of the two entries.
const PACK_TEXT = { ready: 'models.native_pack_ready', same: 'models.native_pack_same', hint: 'models.native_pack_hint' };
const PACK_LABEL = { 'pack-use': 'models.native_pack_use', 'pack-see': 'models.native_pack_see' };

/** The plan the prepare screen already made for this model file, when it offered the native pack next to it. */
function packOffer(repo, file) {
  const plan = currentPlan();
  if (plan?.repo !== repo) return null;
  const np = plan.q4?.native_pack;
  if (!np || np.selected === true) return null;
  // a plan is of one file: another file of the same repository is not proven by it
  const base = (n) => String(n || '').split('/').pop().toLowerCase();
  return base(plan.file) === base(file) ? np : null;
}

/** One line on a card whose model Basalt would convert first: the pack, that nothing is converted, and what it costs. Quiet otherwise. */
function packHtml(c) {
  const f = c.files[c.recommended];
  const p = packLine({ card: c, engines: S.engines, library: S.library, offer: packOffer(c.repo, f?.name) });
  if (!p) return '';
  return `<div class="pack-note"><span class="badge mist">${ico('download', true)}${t('models.native_pack_badge')}</span><p class="t-meta grow">${th(PACK_TEXT[p.kind], { size: p.bytes })}</p><button class="btn btn-outline sm" data-action="${p.action}" data-repo="${esc(p.repo)}">${t(PACK_LABEL[p.action])}</button></div>`;
}

/** The library row of a repository that carries a multimodal state, if its files are on this PC. */
function libraryRow(repo) {
  const l = S.library.find((x) => x.repo === repo);
  return l?.files.map((f) => rowOf(f.id)).find((r) => r?.multimodal);
}

/** The multimodal state of a card with what this PC has folded in: the card knows the repository (whether it
 *  ships a projector and which file), a library row knows which files are here. So a model downloaded without
 *  its projector still says the repository has one, and a downloaded projector clears the note. */
function cardVision(c) {
  const m = libraryRow(c.repo)?.multimodal;
  return m ? { ...c.multimodal, projector_present: m.projector_present, turned_off: m.turned_off } : c.multimodal;
}

/** The multimodal state of a repository (issue #73): 图文 when it understands images, 仅文本 otherwise, a badge
 *  for a projector the repository ships and the download will bring, and the missing-projector warning
 *  only when the repository has none. A native pack never warns. Without a state at all, an older library row's
 *  plain vision tag stands. */
function ownVision(c) {
  const state = cardVision(c);
  if (state) return multimodalBadge(state, c.task);
  return visionBadge(libraryRow(c.repo));
}

/** The line about the repository's projector on a card and in its file picker: its name and size when the
 *  card knows them, or that the repository ships one. Nothing when the projector is here already, the engine reads
 *  pictures itself, or there is none (the badge warns then). */
function projectorLine(c) {
  const n = projectorNote({ ...c, multimodal: cardVision(c) }, fmtGb);
  return n ? `<p class="t-meta">${ico('download', true)}${th(n.key, n.params)}</p>` : '';
}

// Hub card data carries the repository listing, not the pack manifest. The backend's two missing-companion
// details are filename/listing based, so show a neutral bilingual wording with the explicit missing files;
// structural sidecar-only, metadata and support details keep their original wording.
const STRATA_HUB_REQUIRES = /^Strata requires (.+) beside the pack\.$/;
const STRATA_HUB_HINTED = /^Qwen4 companion (.+) is missing beside .+\. The path or name also contains .+, which may indicate a .+ Strata native pack; if it is one, this build does not support that shape, and the Qwen4 PLE table and tokenizer files do not apply to it\. Nothing was downloaded\.$/;
function hubNativeCardReason(reason) {
  const p = reason?.params || {};
  if (reason?.code === 'hub_pack_unavailable' && p.engine === 'Strata' && typeof p.detail === 'string') {
    const simple = p.detail.match(STRATA_HUB_REQUIRES);
    const hinted = simple ? null : p.detail.match(STRATA_HUB_HINTED);
    const missing = simple?.[1] || hinted?.[1];
    if (missing) return t('msg.hub_pack_unconfirmed_companions', { file: p.file || '', engine: p.engine, missing });
  }
  return msgText(reason);
}

function cardHtml(c) {
  const v = c.verdict, f = c.files.find((x) => x.name === c.selected_file) || c.files[c.recommended];
  const cur = S.current?.repo === c.repo;
  const eng = v.engine || c.engines[0];
  return `<article class="mcard${cur ? ' sel' : ''}" data-repo="${esc(c.repo)}">
    ${c._role ? `<p class="t-eyebrow">${esc(t('starter.role.' + c._role))}</p>` : ''}
    <header><span class="fam-card">${cardFamilyIcon(c)}</span><div class="grow"><h3 class="t-card">${esc(c.name)}</h3><p class="t-meta">${esc(authorLabel(c))}${c.params_b > 0 ? ` · ${c.params_b}B ${hint('params', '?')}` : ''}${f.native_engine ? '' : ` · ${esc(t('task.' + c.task))}${c.moe ? t('models.mixture_of_experts') : ''}`}</p></div>${verdictBadge(v)}</header>
    <p class="t-meta">${f.native_engine ? esc(hubNativeCardReason(v.reason)) : esc(msgText(c.summary))}</p>
    ${projectorLine(c)}
    <div class="chips">
      ${eng ? `<span class="badge ${ENGINE_KIND[eng] || 'mist'}">${esc(ENGINE_NAME[eng] || eng)}</span>` : ''}
      <span class="chip line">${c.verified ? `${ico('verify', true)}${t('common.verified')}` : `${ico('flask', true)}${t('common.not_verified')}`}</span>
      ${f.native_engine ? '' : `${v.vram_gb > 0 ? `<span class="chip">${ico('gpu', true)}${t('models.vram_gb', { vram_gb: gb(v.vram_gb) })}${v.estimate ? t('common.estimate') : ''}</span>` : ''}<span class="chip">${ico('disk', true)}${t('models.disk', { size_gb: fmtGb(f.size_gb) })}</span>`}
      <span class="chip">${ico('download', true)}${fmtNum(c.downloads)}</span>
      ${c.source === 'modelscope' ? `<span class="chip">${esc(t('prepare.source_modelscope'))}</span>` : ''}
      ${ownVision(c)}
    </div>
    ${f.native_engine ? '' : packHtml(c)}
    <div class="acts-row">
      <span class="t-meta">${c.selected_file ? esc(f.name) : th('models.recommended_file', { quant: quantLabel(f.quant) })}${c.files.length > 1 ? t('models.other', { files: c.files.length }) : ''}</span>
      <span class="chips"><button class="btn btn-outline sm" data-action="model-detail" data-repo="${esc(c.repo)}">${ico('info', true)}${t('models.details_and_files')}</button>
      <button class="btn btn-primary sm" data-action="model-use" data-repo="${esc(c.repo)}">${ico(cur ? 'check' : 'start', true)}${cur ? t('models.selected') : t('models.use_this')}</button></span>
    </div>
  </article>`;
}


/* ---------- MTP updates of a local GGUF shard (item 112) ---------- */
/** The path of a file of the library: the revision folder and the file's name. */
function pathOf(repo, file) {
  const l = S.library.find((x) => x.repo === repo); if (!l) return null;
  if (!l.files.some((x) => x.name === file)) return null;
  return l.path + '\\' + file.replace(/\//g, '\\');
}

/** The cheap MTP status of a repository's local shard files (name, size and the recorded digest; no file is read). */
async function loadMtp(repo) {
  const l = S.library.find((x) => x.repo === repo); if (!l) return;
  const paths = l.files.filter((f) => f.kind !== 'mmproj').map((f) => pathOf(repo, f.name)).filter(Boolean);
  if (!paths.length) return;
  try {
    const r = await api.mtpStatus(paths);
    r.files.forEach((f) => M.mtp.set(f.path, f));
  } catch { /* no notice without an answer */ }
  redrawDetail();
}

function redrawDetail() {
  if (M.detail && $('#dlg-model').open) { const open = $('#dlg-model details')?.open; drawDetail(); if (open) $('#dlg-model details').open = true; }
}

/** The notice of one file: the update, the one-time check, the confirm block or the running job. */
function mtpHtml(c, f) {
  const path = pathOf(c.repo, f.name); if (!path) return '';
  const s = M.mtp.get(path); if (!s) return '';
  const task = M.mtpTask && M.mtpTask.path === path ? M.mtpTask : null;
  if (task) {
    return `<div class="mtp-notice"><p class="t-item" id="mtp-msg">${esc(task.message || t('models.mtp_working'))}</p>
      <div class="bar" id="mtp-bar" data-p="${(task.pct || 0).toFixed(3)}" role="progressbar" aria-valuenow="${Math.round((task.pct || 0) * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('models.mtp_working')}"><i></i></div>
      <div class="acts-row"><button class="btn btn-ghost sm" data-action="mtp-cancel">${t('common.cancel')}</button></div></div>`;
  }
  if (M.mtpConfirm && M.mtpConfirm.path === path) return mtpConfirmHtml(path, s);
  if (s.state === 'old' && !s.dismissed) {
    return `<div class="mtp-notice"><p class="t-item">${t('models.mtp_new_weights')}</p>
      <p class="t-meta">${t('models.mtp_patch_replaces_download', { patch_gb: fmtGb(s.patch_bytes / 1e9), shard_gb: fmtGb(s.size_bytes / 1e9) })}</p>
      ${s.running ? `<p class="t-meta">${t('models.mtp_running')}</p>` : ''}
      <div class="acts-row"><button class="btn btn-primary sm" data-action="mtp-upgrade" data-path="${esc(path)}" ${s.running ? 'aria-disabled="true"' : ''}>${ico('download', true)}${t('models.mtp_upgrade')}</button><button class="btn btn-ghost sm" data-action="mtp-not-now" data-path="${esc(path)}">${t('models.mtp_not_now')}</button></div></div>`;
  }
  if (s.state === 'unknown' && !s.dismissed) {
    return `<div class="mtp-notice"><p class="t-meta">${t('models.mtp_unknown')}</p>
      <div class="acts-row"><button class="btn btn-outline sm" data-action="mtp-check" data-path="${esc(path)}">${ico('search', true)}${t('models.mtp_check')}</button></div></div>`;
  }
  return '';
}

/** The confirm block: what is downloaded, the two routes with their space, and the user's yes. */
function mtpConfirmHtml(path, s) {
  const p = M.mtpConfirm.plan, mode = M.mtpMode;
  const safe = p.safe_available, inplace = p.in_place_available;
  const opt = (m, label, needs, on, warn) => `<button class="row${mode === m ? ' sel' : ''}" role="radio" aria-checked="${mode === m}" data-action="mtp-mode" data-mode="${m}" ${on ? '' : 'aria-disabled="true"'}>
      <span class="grow"><span class="t-item">${label}</span><span class="t-meta">${t('models.mtp_needs_free', { gb: fmtGb(needs / 1e9) })}${warn ? ' ' + t('models.mtp_in_place_warning') : ''}</span></span></button>`;
  return `<div class="mtp-notice"><p class="t-item">${t('models.mtp_confirm_title')}</p>
    <p class="t-meta mono">${esc(p.patch_path)} · ${fmtGb(p.patch_bytes / 1e9)}</p>
    <div class="file-list" role="radiogroup" aria-label="${ta('models.mtp_mode')}">
      ${opt('safe', t('models.mtp_mode_safe'), p.safe_needs_bytes, safe, false)}
      ${opt('in-place', t('models.mtp_mode_in_place'), p.in_place_needs_bytes, inplace, true)}
    </div>
    <p class="t-meta">${t('models.mtp_free_now', { gb: fmtGb(p.free_bytes / 1e9) })}</p>
    ${p.in_place_refused && !inplace ? `<p class="t-meta">${esc(p.in_place_refused)}</p>` : ''}
    <div class="acts-row"><button class="btn btn-ghost sm" data-action="mtp-close">${t('common.cancel')}</button><button class="btn btn-primary sm" data-action="mtp-go" ${mode === 'safe' && !safe ? 'aria-disabled="true"' : mode === 'in-place' && !inplace ? 'aria-disabled="true"' : ''}>${t('models.mtp_start')}</button></div></div>`;
}

function mtpChip(c, f) {
  const path = pathOf(c.repo, f.name); if (!path) return '';
  const s = M.mtp.get(path);
  return s && s.state === 'old' && !s.dismissed ? `<span class="chip">${ico('download', true)}${t('models.mtp_update')}</span>` : '';
}
/* ---------- explicit shared companions in the preview (never guessed or preselected) ---------- */
const SHARED_ROLES = [
  { id: 'draft', kind: 'draft', key: 'models.shared_role_draft' },
  { id: 'vision', kind: 'mmproj', key: 'models.shared_role_vision' },
  { id: 'ple', kind: 'ple', key: 'models.shared_role_ple' },
];
const SHARED_STATE_KEYS = {
  bound: 'models.shared_state_bound',
  already_bound: 'models.shared_state_already_bound',
  kept_existing: 'models.shared_state_kept_existing',
  refused: 'models.shared_state_refused',
};
function newShared() {
  return {
    draft: { on: false, companion: '', models: [], profile: 'Shared MTP' },
    vision: { on: false, companion: '', models: [] },
    ple: { on: false, companion: '', models: [] },
  };
}
function sharedState(i) { if (!i.shared) i.shared = newShared(); return i.shared; }
function sharedCatalog(i) {
  const selected = new Set(i.selected || []);
  const files = [];
  for (const c of i?.candidates || []) {
    if (!selected.has(c.id)) continue;
    for (const f of c.files || []) {
      // Rust preview is authoritative for shared-binding eligibility (relative .gguf and not a
      // later split shard, including downloader-renamed copies such as "…-00002-of-00002 (1).gguf").
      if (typeof f?.name !== 'string' || f.bindable !== true) continue;
      files.push({ candidate: c.id, file: f.name, kind: f.kind || 'model', size_gb: f.size_gb });
    }
  }
  return { files, models: files.filter((f) => f.kind === 'model') };
}
const sharedRefValue = (r) => JSON.stringify({ candidate: r.candidate, file: r.file });
const sharedKey = (r) => `${r.candidate}\u0000${r.file}`;
function parseSharedRef(value) {
  if (!value) return null;
  try {
    const o = JSON.parse(value);
    if (o && typeof o.candidate === 'string' && typeof o.file === 'string') return { candidate: o.candidate, file: o.file };
  } catch { /* not a selection */ }
  return null;
}
function sharedRefFromKey(key) {
  const text = String(key || '');
  const at = text.indexOf('\u0000');
  if (at < 0) return parseSharedRef(text);
  return { candidate: text.slice(0, at), file: text.slice(at + 1) };
}
function hasSelectedModel(i) {
  return i?.candidates?.some((c) => !c.companion_only && i.selected?.includes(c.id));
}
function sharedIncomplete(i) {
  const st = i?.shared;
  if (!st) return false;
  for (const role of SHARED_ROLES) {
    const s = st[role.id];
    if (!s?.on) continue;
    const ref = parseSharedRef(s.companion);
    if (!ref || !i.selected.includes(ref.candidate) || !s.models?.length ||
        s.models.some((key) => !i.selected.includes(sharedRefFromKey(key)?.candidate))) return true;
    if (role.id === 'draft' && !String(s.profile || '').trim()) return true;
  }
  return false;
}
function sharedPayload(i) {
  const st = i?.shared;
  if (!st) return [];
  const out = [];
  for (const role of SHARED_ROLES) {
    const s = st[role.id];
    if (!s?.on) continue;
    const companion = parseSharedRef(s.companion);
    if (!companion) continue;
    const models = (s.models || []).map(sharedRefFromKey).filter(Boolean);
    if (!models.length) continue;
    const item = { role: role.id, companion, models };
    if (role.id === 'draft') item.profile = String(s.profile || '').trim();
    out.push(item);
  }
  return out;
}
function sharedPreviewHtml(i) {
  if (!i?.candidates || i.added || i.error || i.conflict || i.shared_failure) return '';
  const st = sharedState(i);
  const { files, models: liveModels } = sharedCatalog(i);
  const roles = SHARED_ROLES.filter((role) => files.some((f) => f.kind === role.kind));
  if (!roles.length || !liveModels.length) return '';
  const label = (r) => `${r.candidate} · ${r.file}`;
  const blocks = roles.map((role) => {
    const s = st[role.id];
    const companions = files.filter((f) => f.kind === role.kind);
    const options = `<option value="">${t('models.shared_choose_companion')}</option>` + companions
      .map((f) => `<option value="${esc(sharedRefValue(f))}"${s.companion === sharedRefValue(f) ? ' selected' : ''}>${esc(label(f))}</option>`).join('');
    const modelRows = liveModels.map((m) => {
      const key = sharedKey(m);
      return `<label class="check"><input type="checkbox" data-shared-model="${role.id}" data-shared-candidate="${esc(m.candidate)}" data-shared-file="${esc(m.file)}"${(s.models || []).includes(key) ? ' checked' : ''}><span class="mono">${esc(label(m))}</span></label>`;
    }).join('');
    const profile = role.id === 'draft'
      ? `<div class="input-row"><input class="input" data-shared-profile="draft" value="${esc(s.profile || '')}" placeholder="${ta('models.shared_profile_placeholder')}" aria-label="${ta('models.shared_profile')}" autocomplete="off"></div>`
      : '';
    return `<div class="stack" data-shared-role-box="${role.id}">
      <label class="check"><input type="checkbox" data-shared-role="${role.id}"${s.on ? ' checked' : ''}><span class="t-item">${t(role.key)}</span></label>
      ${s.on ? `<div class="stack" id="imp-shared-${role.id}">
        <div class="input-row"><select class="input" data-shared-companion="${role.id}" aria-label="${ta(role.key)}">${options}</select></div>
        ${profile}
        <p class="t-meta">${t('models.shared_models')}</p>
        <div class="stack">${modelRows}</div>
      </div>` : ''}
    </div>`;
  }).join('');
  return `<div class="stack" id="imp-shared">
    <div><p class="t-item">${ico('link', true)} ${t('models.shared_title')}</p><p class="t-meta">${t('models.shared_help')}</p></div>
    ${blocks}
    ${sharedIncomplete(i) ? `<p class="t-meta" id="imp-shared-incomplete" role="status">${ico('info', true)} ${t('models.shared_incomplete')}</p>` : ''}
  </div>`;
}
function sharedResultHtml(i) {
  const reports = Array.isArray(i?.shared_bindings) ? i.shared_bindings : [];
  if (!reports.length) return '';
  const roleName = (id) => { const r = SHARED_ROLES.find((x) => x.id === id); return r ? t(r.key) : id; };
  const blocks = reports.map((report) => {
    const comp = report.companion || {};
    const rows = (report.models || []).map((m) => {
      const state = SHARED_STATE_KEYS[m.state] ? t(SHARED_STATE_KEYS[m.state]) : String(m.state || '');
      const detail = m.detail ? `: ${esc(String(m.detail))}` : '';
      return `<li class="t-meta"><span class="mono">${esc(m.id || `${m.candidate || ''} · ${m.file || ''}`)}</span> — ${esc(state)}${detail}</li>`;
    }).join('');
    return `<div class="stack" data-shared-result="${esc(report.role || '')}">
      <p class="t-item">${esc(roleName(report.role))} · <span class="mono">${esc(comp.id || `${comp.candidate || ''} · ${comp.file || ''}`)}</span></p>
      <ul class="items">${rows}</ul>
    </div>`;
  }).join('');
  const kept = reports.flatMap((report) => Array.isArray(report.recovery_files) ? report.recovery_files : []);
  const recovery = kept.length ? `<div data-shared-recovery="1"><p class="t-meta">${t('models.shared_recovery_files')}</p><ul>${kept.map((p) => `<li class="mono">${esc(String(p))}</li>`).join('')}</ul></div>` : '';
  return `<div class="stack" id="import-shared-result" role="status"><p class="t-item">${t('models.shared_result_title')}</p>${blocks}${recovery}</div>`;
}
const SHARED_REASON_KEYS = {
  lock_failed: 'models.shared_reason_lock_failed',
  write_failed: 'models.shared_reason_write_failed',
  not_attempted: 'models.shared_reason_not_attempted',
  rolled_back: 'models.shared_reason_rolled_back',
  conflict_preserved: 'models.shared_reason_conflict_preserved',
  rollback_failed: 'models.shared_reason_rollback_failed',
  uncertain: 'models.shared_reason_uncertain',
  kept_existing: 'models.shared_reason_kept_existing',
  refused: 'models.shared_reason_refused',
};
const SHARED_CONFLICT_KEYS = {
  external_modified: 'models.shared_conflict_external_modified',
  external_removed: 'models.shared_conflict_external_removed',
  external_replaced: 'models.shared_conflict_external_replaced',
  uncertain: 'models.shared_conflict_uncertain',
  restore_failed: 'models.shared_conflict_restore_failed',
};
function sharedRoleName(id) { const r = SHARED_ROLES.find((x) => x.id === id); return r ? t(r.key) : String(id || ''); }
function sharedRefLabel(m) {
  if (m?.candidate && m?.file) return `${m.candidate} · ${m.file}`;
  return String(m?.model || m?.id || '');
}
function sharedCompanionLabel(m) {
  if (m?.companion_candidate && m?.companion_file) return `${m.companion_candidate} · ${m.companion_file}`;
  return String(m?.companion || '');
}
function sharedFailureHtml(i) {
  const f = i?.shared_failure;
  if (!f) return '';
  const applied = Array.isArray(f.applied) ? f.applied : [];
  const unapplied = Array.isArray(f.unapplied) ? f.unapplied : [];
  const conflicts = Array.isArray(f.conflicts) ? f.conflicts : [];
  const appliedItems = applied.map((m) => {
    const state = m.state === 'already_bound' ? t('models.shared_state_already_bound') : t('models.shared_state_bound');
    const comp = m.companion ? ` · ${sharedCompanionLabel(m)}` : '';
    const profile = m.profile ? ` · ${String(m.profile)}` : '';
    return `<li class="t-meta"><span class="mono">${esc(sharedRefLabel(m))}</span> — ${esc(sharedRoleName(m.role))} · ${esc(state)}${esc(comp)}${esc(profile)}</li>`;
  }).join('');
  const unappliedItems = unapplied.map((m) => {
    let label;
    if (m.state === 'kept_existing') label = t('models.shared_state_kept_existing');
    else if (m.state === 'refused') label = t('models.shared_state_refused');
    else label = t(SHARED_REASON_KEYS[m.reason] || 'models.shared_reason_not_applied');
    const comp = m.companion ? ` · ${sharedCompanionLabel(m)}` : '';
    const profile = m.profile ? ` · ${String(m.profile)}` : '';
    const detail = m.detail ? `: ${String(m.detail)}` : '';
    return `<li class="t-meta"><span class="mono">${esc(sharedRefLabel(m))}</span> — ${esc(sharedRoleName(m.role))} · ${esc(label)}${esc(detail)}${esc(comp)}${esc(profile)}</li>`;
  }).join('');
  const conflictItems = conflicts.map((c) => {
    const label = t(SHARED_CONFLICT_KEYS[c.kind] || c.kind || 'models.shared_conflict_uncertain');
    const detail = c.detail ? `: ${String(c.detail)}` : '';
    return `<li class="t-meta"><span class="mono">${esc(c.folder || '')}</span> — ${esc(label)}${esc(detail)}</li>`;
  }).join('');
  const recovery = [];
  if (conflicts.length) recovery.push('models.shared_recovery_conflicts');
  if (conflicts.some((c) => c.kind === 'restore_failed')) recovery.push('models.shared_recovery_rollback');
  if (applied.length && unapplied.some((m) => m.state === 'not_applied')) recovery.push('models.shared_recovery_partial');
  if (!recovery.length) recovery.push('models.shared_recovery_nothing');
  return `<div class="err-block" id="import-shared-failure" role="alert" data-shared-reread="${i.shared_reread ? '1' : '0'}">${ico('warning')}<div class="grow">
    <p class="t-item">${t('models.shared_failure_title')}</p>
    ${f.detail ? `<p class="t-meta" id="import-shared-detail">${esc(String(f.detail))}</p>` : ''}
    <p class="t-item">${t('models.shared_applied')}</p>
    ${applied.length ? `<ul class="items">${appliedItems}</ul>` : `<p class="t-meta">${t('models.shared_none_applied')}</p>`}
    <p class="t-item">${t('models.shared_unapplied')}</p>
    ${unapplied.length ? `<ul class="items">${unappliedItems}</ul>` : `<p class="t-meta">${t('models.shared_none_unapplied')}</p>`}
    ${conflicts.length ? `<p class="t-item">${t('models.shared_conflicts')}</p><ul class="items">${conflictItems}</ul>` : ''}
    ${recovery.map((k) => `<p class="t-meta" data-shared-recovery="1">${ico('info', true)} ${t(k)}</p>`).join('')}
    <p class="t-meta" id="import-shared-reread">${ico('refresh', true)} ${t('models.shared_reread')}</p>
    <div class="chips"><button class="btn btn-outline sm" data-action="imp-scan">${ico('search', true)}${t('models.shared_reread_action')}</button></div>
  </div></div>`;
}

const IMPORT_WEIGHT_EXT = /\.(gguf|strata|basalt|ninfer)$/i;
// Standard lowercase `-NNNNN-of-NNNNN` is what the existing scanner groups together; other
// split-looking names still count as shard signs for the conservative hint below.
const IMPORT_SPLIT_KEY = /^(.*?)-(\d{5})-of-(\d{5})(?:[- .(_].*)?$/;
const SHARD_OFF = /\d+-of-\d+/i;
const SHARD_WORD = /(^|[-_. ])(part|shard)[-_. ]?\d+($|[-_. ])/i;
const looksLikeShardStem = (stem) => SHARD_OFF.test(stem) || SHARD_WORD.test(stem);
const fileBase = (file) => String(file?.name || '').split('/').pop();
const importWeightKey = (file) => {
  const raw = typeof file?.name === 'string' ? file.name : '';
  const base = raw.split('/').pop();
  if (!base || !IMPORT_WEIGHT_EXT.test(base)) return null;
  if (file?.kind === 'mmproj' || file?.kind === 'draft' || file?.kind === 'ple') return null;
  if (/\.gguf$/i.test(base) && /lora/i.test(base)) return null;
  const stem = base.replace(IMPORT_WEIGHT_EXT, '');
  if (!looksLikeShardStem(stem)) return `file:${raw}`;
  const part = stem.match(IMPORT_SPLIT_KEY);
  return part ? `split:${part[1].toLowerCase()}:${part[3]}` : `shard:${stem.toLowerCase()}`;
};
/**
 * Refine the existing backend mixed_weights hint using only preview metadata already returned.
 * `kind: 'model'` and a filename do not prove a header-level single model, so this never confirms
 * independence: it only chooses between a "may be standalone" hint and a conservative shard hint.
 * Returns null when the data is insufficient, so the caller keeps the fixed generic message.
 */
function mixedWeightsHint(candidates) {
  if (!Array.isArray(candidates) || !candidates.length) return null;
  const mixed = [];
  for (const c of candidates) {
    const files = Array.isArray(c?.files) ? c.files : null;
    if (!files || !files.length || files.some((f) => !f || typeof f.name !== 'string' || typeof f.kind !== 'string')) return null;
    const groups = new Set();
    for (const f of files) {
      const key = importWeightKey(f);
      if (key) groups.add(key);
    }
    if (groups.size > 1) mixed.push(c);
  }
  if (!mixed.length) return null;
  const mayBeStandaloneGguf = (c) => {
    if (c.files.some((f) => f.kind === 'mmproj' || f.kind === 'draft' || f.kind === 'ple')) return false;
    const weights = c.files.filter((f) => IMPORT_WEIGHT_EXT.test(fileBase(f)));
    if (weights.length < 2) return false;
    return weights.every((f) => {
      const base = fileBase(f);
      const stem = base.replace(/\.gguf$/i, '');
      return f.kind === 'model' && /\.gguf$/i.test(base) && !/lora/i.test(base) && !looksLikeShardStem(stem);
    });
  };
  return mixed.every(mayBeStandaloneGguf) ? 'models.import_mixed_weights_independent' : 'models.import_mixed_weights_shards';
}

const STANDARD_SHARD_NAME = /^(.+)-(\d{5})-of-(\d{5})\.gguf$/;
const MISSING_SHARD_LIMITS = { candidates: 8, files: 256, total: 64, groups: 2, parts: 4, base: 64 };
/**
 * Name-only missing shard part numbers for standard canonical `-NNNNN-of-NNNNN.gguf` sequences in
 * already-returned preview candidates. This only says which parts the preview did not list, never
 * that files are absent on disk. Returns null when the metadata is insufficient or ambiguous, a
 * non-canonical shard-like or backslash-path name is present, duplicate part entries or
 * case-sensitive directory prefixes conflict, the same displayed basename occurs in distinct
 * preview entries, or output/computation limits would be exceeded; the caller then keeps the
 * existing generic shard advice.
 */
function mixedWeightsMissingShards(candidates) {
  if (!Array.isArray(candidates) || !candidates.length || candidates.length > MISSING_SHARD_LIMITS.candidates) return null;
  let scanned = 0;
  const mixed = [];
  for (const c of candidates) {
    const files = Array.isArray(c?.files) ? c.files : null;
    if (!files || !files.length) return null;
    scanned += files.length;
    if (scanned > MISSING_SHARD_LIMITS.files) return null;
    if (files.some((f) => !f || typeof f.name !== 'string' || typeof f.kind !== 'string')) return null;
    const groups = new Set();
    for (const f of files) {
      const key = importWeightKey(f);
      if (key) groups.add(key);
    }
    if (groups.size > 1) mixed.push(c);
  }
  if (!mixed.length) return null;
  // The single global paragraph has no candidate label: if two preview entries carry the same
  // displayed canonical shard basename (missing or complete), its detail cannot be attributed to
  // one entry without guessing. Fall back to the existing generic shard advice instead.
  const seenBases = new Set();
  for (const c of candidates) {
    const basesHere = new Set();
    for (const f of c.files) {
      if (f.kind !== 'model' || f.name.includes('\\')) continue;
      const base = fileBase(f);
      if (!base || !/\.gguf$/i.test(base) || /lora/i.test(base)) continue;
      const m = STANDARD_SHARD_NAME.exec(base);
      if (!m) continue;
      const baseName = m[1];
      const part = Number(m[2]);
      const total = Number(m[3]);
      if (!baseName || baseName.length > MISSING_SHARD_LIMITS.base || total < 2 || total > MISSING_SHARD_LIMITS.total || part < 1 || part > total) continue;
      const key = baseName.toLowerCase();
      if (seenBases.has(key)) return null;
      basesHere.add(key);
    }
    for (const key of basesHere) seenBases.add(key);
  }
  const found = [];
  for (const c of mixed) {
    const groups = new Map();
    for (const f of c.files) {
      if (f.kind !== 'model') continue;
      const base = fileBase(f);
      if (!base || !/\.gguf$/i.test(base) || /lora/i.test(base)) continue;
      if (f.name.includes('\\')) return null;
      const m = STANDARD_SHARD_NAME.exec(base);
      if (!m) {
        // Renamed/uppercase/non-standard shard-like names make the omitted-part list unreliable.
        if (looksLikeShardStem(base.replace(/\.gguf$/i, ''))) return null;
        continue;
      }
      const baseName = m[1];
      const part = Number(m[2]);
      const total = Number(m[3]);
      if (!baseName || baseName.length > MISSING_SHARD_LIMITS.base || total < 2 || total > MISSING_SHARD_LIMITS.total || part < 1 || part > total) return null;
      const slash = f.name.lastIndexOf('/');
      const dir = slash >= 0 ? f.name.slice(0, slash) : '';
      const key = baseName.toLowerCase();
      let g = groups.get(key);
      if (!g) {
        g = { base: baseName, bases: new Set(), totals: new Set(), dirs: new Set(), partsByTotal: new Map() };
        groups.set(key, g);
      }
      g.bases.add(baseName);
      g.totals.add(total);
      g.dirs.add(dir);
      if (!g.partsByTotal.has(total)) g.partsByTotal.set(total, new Set());
      const have = g.partsByTotal.get(total);
      if (have.has(part)) return null;
      have.add(part);
    }
    for (const g of groups.values()) {
      if (g.bases.size !== 1 || g.totals.size !== 1 || g.dirs.size !== 1) return null;
      const total = [...g.totals][0];
      const have = g.partsByTotal.get(total);
      const missing = [];
      for (let p = 1; p <= total; p += 1) if (!have.has(p)) missing.push(p);
      if (!missing.length) continue;
      if (missing.length > MISSING_SHARD_LIMITS.parts) return null;
      found.push({ base: g.base, parts: missing, total });
      if (found.length > MISSING_SHARD_LIMITS.groups) return null;
    }
  }
  if (!found.length) return null;
  found.sort((a, b) => {
    const ak = a.base.toLowerCase();
    const bk = b.base.toLowerCase();
    if (ak !== bk) return ak < bk ? -1 : 1;
    if (a.total !== b.total) return a.total - b.total;
    return a.base < b.base ? -1 : a.base > b.base ? 1 : 0;
  });
  return found;
}

/**
 * Single-candidate name-only evidence already returned by the backend's completed scan. Accepts only
 * one non-companion candidate and bounded unique integer part numbers; legacy absent, malformed, or
 * multi-candidate payloads fall back to no hint. Never asserts files are missing on disk.
 */
function singleGroupNotListed(candidates) {
  if (!Array.isArray(candidates) || candidates.length !== 1) return null;
  const c = candidates[0];
  if (!c || c.companion_only === true) return null;
  const raw = c.not_listed_shard_parts;
  if (raw === undefined || raw === null || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const total = raw.total;
  const parts = raw.not_listed_parts;
  if (!Number.isInteger(total) || total < 2 || total > MISSING_SHARD_LIMITS.total) return null;
  if (!Array.isArray(parts) || parts.length === 0 || parts.length > MISSING_SHARD_LIMITS.parts) return null;
  const seen = new Set();
  const clean = [];
  for (const part of parts) {
    if (!Number.isInteger(part) || part < 1 || part > total || seen.has(part)) return null;
    seen.add(part);
    clean.push(part);
  }
  clean.sort((a, b) => a - b);
  return { total, parts: clean };
}

/** Local import preview only: the folder scan has file names/sizes but no pack manifest, so keep the explicit
 *  missing-file evidence from the backend without asserting a family or that those files are required companions. */
const STRATA_PREVIEW_UNCERTAIN = new Set(['import_strata_companions', 'strata_shape_unsupported']);
function importPreviewWarningText(candidate, warning, result, imported) {
  if (!(candidate.format === 'strata' && warning && STRATA_PREVIEW_UNCERTAIN.has(warning.code))) return msgText(warning);
  const missing = String(warning.params?.missing || warning.params?.files || '').trim();
  if (!missing) return msgText(warning);
  const key = !result?.added ? 'models.import_strata_unconfirmed_companions'
    : imported.has(candidate.id) ? 'models.import_strata_unconfirmed_imported'
    : 'models.import_strata_unconfirmed_unticked';
  return t(key, { missing });
}

function importHtml() {
  const i = M.imp;
  const path = $('#imp-path')?.value ?? i?.path ?? '';
  const sel = i?.selected || [];
  // After confirmation the backend lists the entries it really imported; fall back to the ticks only for older responses.
  const imported = new Set(Array.isArray(i?.imported) ? i.imported.map((r) => r?.id || r?.repo).filter(Boolean) : sel);
  const rowSelection = i?.added ? [...imported] : sel;
  const notImported = i?.added ? (i?.candidates || []).filter((c) => !imported.has(c.id)) : [];
  const total = i?.candidates?.length || 0;
  const all = total > 0 && sel.length === total;
  const hasMixedWeights = i?.folder_hint === 'mixed_weights';
  const folderHint = hasMixedWeights ? (mixedWeightsHint(i?.candidates) || 'models.import_mixed_weights')
    : i?.folder_hint === 'multiple_folders' ? 'models.import_multiple_folders' : null;
  const insideLibraryHint = i?.source_inside_library === true && !i.added && !i.error && !i.conflict;
  const topLevelSignal = i?.local_model_top_level;
  const topLevelHint = i?.source_inside_library === true
    && topLevelSignal?.status === 'unconfirmed'
    && Number.isInteger(topLevelSignal.file_count)
    && topLevelSignal.file_count > 0
    && !i.added && !i.error && !i.conflict
    ? th('models.import_local_model_top_level', { files: raw(topLevelSignal.file_count) })
    : null;
  const standardSplitParts = topLevelSignal?.standard_split_parts;
  const standardSplitHint = i?.source_inside_library === true
    && topLevelSignal?.status === 'unconfirmed'
    && Number.isInteger(topLevelSignal.file_count)
    && topLevelSignal.file_count > 0
    && Number.isInteger(standardSplitParts)
    && standardSplitParts >= 2
    && standardSplitParts <= topLevelSignal.file_count
    && !i.added && !i.error && !i.conflict
    ? th('models.import_local_model_top_level_standard_split', { parts: raw(standardSplitParts) })
    : null;
  const localRegistration = i?.local_registration;
  const singleCandidate = Array.isArray(i?.candidates)
    && i.candidates.length === 1
    && !!i.candidates[0]
    && i.candidates[0].companion_only !== true;
  const localRegistrationStatus = i?.source_inside_library === true
    && singleCandidate
    && localRegistration !== null
    && typeof localRegistration === 'object'
    && !Array.isArray(localRegistration)
    && localRegistration.verification === 'not_performed'
    && (localRegistration.status === 'clue' || localRegistration.status === 'no_clue' || localRegistration.status === 'unknown')
    ? localRegistration.status : null;
  const localRegistrationText = !i?.added && !i?.error && !i?.conflict
    ? (localRegistrationStatus === 'clue'
        ? t('models.import_local_registration_clue')
        : localRegistrationStatus === 'no_clue'
          ? t('models.import_local_registration_no_clue')
          : localRegistrationStatus === 'unknown'
            ? t('models.import_local_registration_unknown')
            : null)
    : null;
  const missingShardGroups = hasMixedWeights && folderHint === 'models.import_mixed_weights_shards' && !i?.added && !i?.error && !i?.conflict
    ? mixedWeightsMissingShards(i?.candidates) : null;
  const missingShardHint = missingShardGroups
    ? t('models.import_mixed_weights_missing_shards', {
        groups: missingShardGroups.map((g) => th('models.import_mixed_weights_missing_group', { base: g.base, parts: g.parts.map(String), total: g.total })).join(t('sep.list')),
      })
    : null;
  const notListedSignal = singleGroupNotListed(i?.candidates);
  const notListedHint = notListedSignal && !i?.added && !i?.error && !i?.conflict
    ? th('models.import_single_group_not_listed', { parts: notListedSignal.parts.map(String), total: notListedSignal.total })
    : null;
  const totalLabel = hasMixedWeights || i?.candidates?.some((c) => c.companion_only) ? th('models.import_entries', { n: raw(total) })
    : total === 1 ? t('models.one_model_in_this_folder') : th('models.models_in_this_folder', { n: raw(total) });
  return `<section class="card" aria-labelledby="h-imp">
    <header><h2 class="t-card" id="h-imp">${t('common.i_already_have_model_files')}</h2>${ico('folder')}</header>
    <p class="t-meta">${t('models.choose_the_folder_that_holds')}${hint('hardlink', t('common.what_is_a_hard_link'))}</p>
    <p class="t-meta" id="import-folder-guidance">${t('models.import_folder_guidance')}</p>
    <div class="input-row"><input class="input mono" id="imp-path" placeholder="${ta('common.d_models_some_model')}" value="${esc(path)}" aria-label="${ta('models.model_folder_path')}" autocomplete="off"><button class="btn btn-outline" id="imp-pick" data-action="imp-pick">${ico('folder', true)}${t('models.choose_folder')}</button><button class="btn btn-primary" id="imp-scan" data-action="imp-scan">${ico('search', true)}${t('common.check')}</button></div>
    ${insideLibraryHint ? `<p class="t-meta" id="import-inside-library-hint" role="status">${ico('info', true)} ${esc(t('msg.lib_import_inside'))}</p>` : ''}
    ${topLevelHint ? `<p class="t-meta" id="import-local-model-top-level-hint" role="status">${ico('info', true)} ${topLevelHint}</p>` : ''}
    ${standardSplitHint ? `<p class="t-meta" id="import-local-model-standard-split-hint" role="status">${ico('info', true)} ${standardSplitHint}</p>` : ''}
    ${localRegistrationText ? `<p class="t-meta" id="import-local-registration-hint" role="status">${ico('info', true)} ${esc(localRegistrationText)}</p>` : ''}
    ${i?.error ? errorBlock({ what: t('common.this_folder_cant_be_used'), why: i.error, next: [{ label: t('models.choose_again'), action: 'imp-pick' }] }) : ''}
    ${i?.conflict ? `<div class="err-block" role="alert">${ico('warning')}<div class="grow"><p class="t-item">${esc(i.conflict.what)}</p><p class="t-meta">${esc(i.conflict.why)}</p><div class="chips"><button class="btn btn-primary sm" data-action="imp-replace" ${S.importing ? 'aria-disabled="true"' : ''}>${ico('refresh', true)}${t('models.replace_existing')}</button><button class="btn btn-ghost sm" data-action="imp-conflict-back">${t('common.cancel')}</button></div></div></div>` : ''}
    ${total ? `<div class="imp-res">
      <div class="acts-row"><p class="t-item">${totalLabel}${i.guess_repo ? th('models.looks_like', { guess_repo: i.guess_repo }) : ''}</p>
        ${total > 1 && !i?.added ? `<button class="btn btn-ghost sm" data-action="imp-toggle" data-mode="${all ? 'none' : 'all'}">${ico(all ? 'check' : 'plus', true)}${all ? t('models.select_none') : t('models.select_all')}</button>` : ''}</div>
      ${folderHint && !i.added && !i.error && !i.conflict ? `<p class="t-meta" id="import-folder-hint" role="status">${ico('info', true)} ${t(folderHint)}</p>` : ''}
      ${missingShardHint ? `<p class="t-meta" id="import-missing-shards-hint" role="status">${ico('info', true)} ${missingShardHint}</p>` : ''}
      ${notListedHint ? `<p class="t-meta" id="import-single-group-not-listed-hint" role="status">${ico('info', true)} ${notListedHint}</p>` : ''}
      <ul class="items imp-cands">${candidateRows(i.candidates, rowSelection, (c, w) => importPreviewWarningText(c, w, i, imported), { readOnly: !!i?.added })}</ul>
      ${sharedPreviewHtml(i)}
      ${i.depth_limited ? `<p class="t-meta">${ico('info', true)} ${t('models.scan_depth_limited')}</p>` : ''}
      ${importStorageHtml(i)}
      ${sharedFailureHtml(i)}
      ${sharedResultHtml(i)}
      ${importBar(S.importing)}
      <div class="foot-row">${i.added ? `<span class="badge sage">${ico('success', true)}${i.refreshed ? t('models.already_in_library') : t('models.added_to_the_model_library')}</span>${notImported.length ? `<span class="t-meta" id="import-receipt-unticked">${esc(t('models.import_receipt_unticked', { n: notImported.length }))}</span>` : ''}<button class="btn btn-primary sm" data-action="imp-use">${ico('start', true)}${t('models.use_it_to_prepare')}</button>` : `<button class="btn btn-ghost sm" data-action="imp-cancel" ${S.importing ? 'disabled' : ''}>${t('common.cancel')}</button><button class="btn btn-primary sm" data-action="imp-add" ${S.importing || !hasSelectedModel(i) || sharedIncomplete(i) || !!i.shared_failure ? 'aria-disabled="true"' : ''}>${ico('plus', true)}${t('models.add_to_library')}</button>`}</div></div>` : ''}
  </section>`;
}

function draw() {
  if (!started) return;
  // In a single column the recommendations grow above the form. Preserve the row's position
  // while flip restores its focused control, without pulling someone back after they tab away.
  const row = document.activeElement?.closest?.('[aria-labelledby=h-imp] .input-row');
  const top = row?.getBoundingClientRect().top;
  const tabs = [['rec', t('models.recommended_for_this_pc')], ['trend', t('models.trending')], ['dl', t('models.most_downloaded')]];
  const gpu = S.hw?.gpus?.[0];
  const tierNow = M.tier ?? S.hw?.gpus?.[0]?.vram_gb ?? 16;
  // A new search reorders the same cards: the ones that survive glide to their new slot instead of jumping.
  flip(el(), '.mcard', 'data-repo', () => {
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${t('models.hugging_face_will_it_run')}</p><h1 class="t-display" id="h-models" tabindex="-1">${t('common.models')}</h1></div>
    <p class="t-meta">${t('models.search_any_hugging_face_model')}</p>
  </div>
  ${tabBar('models')}
  <div class="search-row">
    <div class="input-row grow-row"><span class="si">${ico('search')}</span><input class="input" id="q" type="search" placeholder="${ta('models.search_a_model_name_or')}" value="${esc(M.query)}" aria-label="${ta('common.search_models')}" autocomplete="off"><button class="btn btn-primary" data-action="models-search">${t('common.search')}</button></div>
  </div>
  <div class="split">
    <div class="tabs" role="tablist" aria-label="${ta('models.model_list')}">${tabs.map(([k, l]) => `<button class="tab" role="tab" aria-selected="${!M.query && M.tab === k}" data-action="models-tab" data-tab="${k}">${l}</button>`).join('')}</div>${S.gateway?.mock ? '' : `<button class="btn btn-ghost sm" data-action="catalog-refresh">${t('models.update_model_catalog')}</button>`}
    <p class="t-meta">${gpu ? `${th('models.this_pc_gb_vram', { GeForce: gpu.name.replace('NVIDIA GeForce ', ''), vram_gb: raw(gpu.vram_gb) })} ${hint('vram', '?')}` : ''}</p>
  </div>
  ${!M.query && M.tab === 'rec' ? `<div class="tier-row" role="group" aria-label="${ta('models.see_recommendations_by_vram_tier')}"><span class="t-meta">${t('models.try_another_vram_tier')}</span>${TIERS.map(([v, l]) => `<button class="chip tier${Math.min(24, tierNow) === v || (tierNow > 20 && v === 24) ? ' on' : ''}" data-action="models-tier" data-v="${v}" aria-pressed="${Math.abs(tierNow - v) < 3 && (v === 24 ? tierNow > 20 : true)}">${l}</button>`).join('')}${M.picks ? `<span class="t-meta">· ${esc(t('tier.' + M.picks.tier))}</span>` : ''}</div>` : ''}
  <div class="grid g-8-4 models-grid">
    <div class="stack" id="models-results" aria-live="polite" aria-busy="${M.loading || M.loadingMore}">
      ${M.loading ? `<div class="loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('models.reading_model_info')}</span></div>` : ''}
      ${M.error ? `${errorBlock(M.error, { 'models-reset': 'models-reset' })}` : ''}
      ${!M.loading ? M.list.map(cardHtml).join('') : ''}
      ${!M.loading && !M.error && !M.list.length ? t('models.nothing_here') : ''}
      ${!M.loading && M.moreError ? `<p class="t-meta load-more-error" role="alert">${esc(t('models.load_more_failed', { why: M.moreError }))}</p>` : ''}
      ${!M.loading && M.next ? `<div class="load-more-row"><button type="button" class="btn btn-outline" data-action="models-more" aria-controls="models-results" aria-label="${ta('models.load_more')}" aria-busy="${M.loadingMore}" ${M.loadingMore ? 'aria-disabled="true"' : ''}>${M.loadingMore ? `${ico('loader').replace('class="icon', 'class="icon spin')}${t('models.loading_more')}` : t('models.load_more')}</button></div>` : ''}
      ${!M.loading && !M.loadingMore && !M.next && !M.error && M.list.length && M.searched ? `<p class="t-meta" role="status">${t('models.no_more_results')}</p>` : ''}
    </div>
    <div class="stack">${importHtml()}
      <section class="card"><header><h2 class="t-card">${t('models.how_is_the_verdict_made')}</h2></header><p class="t-meta">${t('models.runs_smoothly_will_be_slower')}${hint('verified', t('models.description'))}</p></section>
    </div></div>`;
  });
  applyVars(el());
  if (row) $('#main').scrollTop += $('#imp-path').closest('.input-row').getBoundingClientRect().top - top;
}

let mtpWired = false;
function wireMtp() {
  if (mtpWired) return;
  mtpWired = true;
  listen('task://progress', (p) => {
    if (!M.mtpTask || p.task_id !== M.mtpTask.id) return;
    const t0 = M.mtpTask;
    if (p.state === 'done') {
      M.mtpTask = null;
      if (p.check) M.mtp.set(t0.path, { ...p.check, path: t0.path, dismissed: false, running: false });
      refresh(['library']);
      loadMtp(M.detail);
      toast(t('models.mtp_done'), 'success');
      return;
    }
    if (p.state === 'error') {
      M.mtpTask = null;
      toast(t('models.mtp_failed', { why: msgText(p.message || p.error) }), 'error');
      loadMtp(M.detail);
      return;
    }
    if (p.state === 'cancelled') { M.mtpTask = null; loadMtp(M.detail); return; }
    M.mtpTask = { ...t0, pct: p.pct ?? t0.pct, message: p.message || t0.message };
    // A tick that only moves the bar stays in place (issue #70); the dialog redraws on a state change.
    const bar = document.getElementById('mtp-bar');
    if (bar && patchBar(bar, M.mtpTask.pct)) { patchText(document.getElementById('mtp-msg'), M.mtpTask.message || t('models.mtp_working')); return; }
    drawDetail();
  });
}
export function searchFromLibrary(query) {
  M.query = query.trim();
  M.tab = 'rec';
  M.list = [];
  M.next = null; M.loadingMore = false; M.moreError = null; M.searched = false;
  if (M.loading) { searchVersion++; M.loading = false; }
  go('models/find');
}

export function render() { started = true; wireMtp(); ensureModels(); if (!M.list.length && !M.loading) load(); else draw(); }
export function update(what) {
  if (what === 'engine-discovery') {
    // Only this action depends on the late engine list. Leave focus, scroll and
    // the expanded explanation in the already open dialog alone.
    const dlg = $('#dlg-model'), slot = dlg?.open && dlg.querySelector('[data-detail-pack]');
    if (!slot) return;
    const card = S.cards.get(M.detail);
    const rec = card?.files?.[card.recommended] || card?.files?.[0];
    const html = rec && M.sel === rec.name ? packHtml(card) : '';
    if (html || !slot.hidden) slot.innerHTML = html;
    slot.hidden = !html;
    return;
  }
  // The library is read in the background (issue #137): when it lands, the pack line, the vision state and the per-file
  // settings of the cards drawn before it are correct, so redraw the list and the open dialog.
  if (what === 'hub' || what === 'library') {
    if (started) draw();
    const dlg = $('#dlg-model');
    if (dlg.open) { const open = $('#dlg-model details.how')?.open; drawDetail(); if (open) $('#dlg-model details.how').open = true; }
  } else if (what === 'current' || what === 'refresh') draw();
  else if (what === 'import' && started) draw();
}

/* ---------- detail dialog ---------- */
/** The per-model settings (auto-load, vision) of a file that is in the library. */
function ownSettings(repo, file, revision) {
  const id = idOf(repo, file, revision);
  if (!id || !rowOf(id)) return '';
  return `<div class="own-set"><h3 class="t-card">${t('models.this_file_on_this_pc')}</h3>${modelSettingsBlock(id)}</div>`;
}

/** What the detail dialog shows when its card has nothing usable to draw (issue #104 item 4): a real message
 *  inside the dialog — never an empty open dialog. `M.detail` names the repository; `why` says which piece is
 *  missing ('card' | 'files' | 'sel'), for the log and the next person. */
function detailMissingHtml(why) {
  return `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-eyebrow">${esc(M.detail || '')}</p><h2 class="t-section" id="dm-t">${t('models.no_results')}</h2></div><button class="icon-btn" data-action="dlg-close" data-dlg="dlg-model" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    <p class="t-meta">${t('models.reading_file_header')}</p>
    <p class="t-meta" hidden>${esc(why)}</p>
    <div class="foot"><button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-model">${t('models.not_now')}</button></div>
  </div>`;
}
function detailHtml() {
  const c = S.cards.get(M.detail); if (!c) return detailMissingHtml('card');
  const files = Array.isArray(c.files) ? c.files : [];
  const rec = files[c.recommended] || files[0];
  if (!rec) return detailMissingHtml('files');
  const f = files.find((x) => x.name === M.sel) || rec, v = f.verdict || {}, p = M.probe;
  const nativePack = M.sel === rec.name ? packHtml(c) : '';
  return `<div class="in">
    <header class="dm-head"><span class="fam-card">${cardFamilyIcon(c, false)}</span><div class="grow"><p class="t-eyebrow">${esc(c.repo)}</p><h2 class="t-section" id="dm-t">${esc(c.name)}</h2></div><button class="icon-btn" data-action="dlg-close" data-dlg="dlg-model" aria-label="${ta('common.close')}">${ico('close')}</button></header>
    <div class="verdict-box" data-level="${v.level}">${verdictBadge(v)}<p class="t-item">${esc(hubNativeCardReason(v.reason))}</p></div>
    <h3 class="t-card">${t('models.pick_a_file')} ${hint('quant', t('models.what_is_quantization'))}</h3>
    <div class="file-list" role="radiogroup" aria-label="${ta('models.file_version')}">${c.files.map((x) => `<button class="row${x.name === f.name ? ' sel' : ''}" role="radio" aria-checked="${x.name === f.name}" data-action="model-file" data-file="${esc(x.name)}">
      <span class="grow"><span class="t-item">${esc(quantLabel(x.quant))}${x.recommended ? t('models.recommended') : ''}</span><span class="t-meta mono">${esc(x.name)}${x.split > 1 ? t('models.other_2', { split: x.split }) : ''}</span></span>
      <span class="tail"><span class="t-item">${fmtGb(x.size_gb)}</span>${mtpChip(c, x)}${verdictBadge(x.verdict)}</span></button>`).join('')}</div>
    <div data-detail-pack${nativePack ? '' : ' hidden'}>${nativePack}</div>
    ${projectorLine(c)}
    ${mtpHtml(c, f)}
    <dl class="stat-grid">
      ${f.native_engine || !(v.vram_gb > 0) ? '' : `<div class="stat"><span class="t-meta">${t('models.estimated_vram')}${v.estimate ? t('common.estimate') : ''}</span><b>${gb(v.vram_gb)} GB</b></div>
      <div class="stat"><span class="t-meta">${t('models.estimated_memory')}</span><b>${gb(v.ram_gb)} GB</b></div>`}
      <div class="stat"><span class="t-meta">${t('models.disk_usage')}</span><b>${fmtGb(f.size_gb)}</b></div>
      <div class="stat"><span class="t-meta">${f.native_engine ? t('common.engine') : `${t('models.engine_context')} ${hint('context', '?')}`}</span><b>${esc(ENGINE_NAME[v.engine] || t('common.none'))}${f.native_engine ? '' : ` · ${v.ctx}`}</b></div>
    </dl>
    ${v.engine_note ? `<p class="t-meta">${v.verified ? ico('verify', true) : ico('flask', true)} ${esc(msgText(v.engine_note))} · ${v.verified ? t('common.verified') : t('models.not_verified_estimated_from_the')}</p>` : ''}
    ${ownSettings(c.repo, f.name, f.revision)}
    <details class="how"><summary class="t-meta">${t('models.how_was_this_decided')}</summary>${p ? `<ul class="items"><li>${ico('globe', true)}<span class="grow">${th('models.source_took_ms', { endpoint: p.endpoint === 'local' ? t('lib.local_endpoint') : p.endpoint, took_ms: raw(p.took_ms) })}</span></li><li>${ico('verify', true)}<span class="grow">${th('models.read_mb_of_file_header', { header_bytes_read: raw((p.header_bytes_read / 1048576).toFixed(0)), weights_downloaded_bytes: raw(p.weights_downloaded_bytes) })}</span></li><li>${ico('cpu', true)}<span class="grow">${th('models.architecture_layers_kv_heads_trained', { arch: p.arch, layers: raw(p.layers), kv_heads: raw(p.kv_heads), ctx_train: raw(p.ctx_train) })}${p.experts ? t('models.of_experts', { experts: p.experts[0], experts2: p.experts[1] }) : ''}</span></li><li>${ico('info', true)}<span class="grow">${th('models.engine_support_list', { support_source: p.support_source })}${p.supported ? '' : t('models.without_this_structure')}</span></li></ul>` : t('models.reading_file_header')}</details>
    <div class="foot"><button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-model">${t('models.not_now')}</button><button class="btn btn-primary" data-action="model-pick">${ico('start', true)}${t('models.choose_this_and_prepare')}</button></div>
  </div>`;
}
function drawDetail() {
  const dlg = $('#dlg-model'); if (!dlg) return;
  try { dlg.innerHTML = detailHtml(); }
  catch (e) { console.error('model detail failed to draw', e); dlg.innerHTML = detailMissingHtml('draw'); }
  applyVars(dlg);
}
const closeModelDlg = () => { const d = $('#dlg-model'); if (d.open) closeDlg(d); };

async function useModel(repo, file, then = 'prepare', engine = null) {
  const c = await live(repo);
  const files = Array.isArray(c.files) ? c.files : [];
  const chosen = file || c.selected_file;
  const exact = files.find((x) => x.name === chosen || x.variant_id === chosen || realFileName(c, x) === chosen);
  // A file the person named is the selection: it is never answered by another quantisation or by the recommendation.
  // A live card of a local model lists one file (the recommended one), while the library row lists every file of the
  // model: the row that holds the named file supplies its identity, and a file neither the card nor a row holds is
  // refused (issue #291). The recommendation remains the answer only when the person named no file (the models page ask).
  const row = file ? S.library.find((l) => l.repo === repo && (l.files || []).some((x) => x.name === chosen)) : null;
  const rowFile = row?.files.find((x) => x.name === chosen);
  const pack = file && chosen?.match(/\.(strata|basalt|ninfer)$/i)?.[1].toLowerCase();
  const base = files[c.recommended] || files[0] || {};
  const f = exact || (rowFile ? {
    ...base,
    name: chosen,
    variant_id: chosen,
    size_gb: rowFile.size_gb ?? base.size_gb,
    split: 1,
    native_engine: pack,
    revision: row.revision,
    // The card's numbers describe the file it listed, not necessarily this one: a start the row names is described
    // by its own probe, so the selection carries no borrowed verdict.
    verdict: { level: 'slow', level_label: 'unverified', engine: row.engine || base.verdict?.engine || 'llama_cpp' },
  } : null) || (file ? null : (files[c.recommended] || files[0] || null));
  if (!f) return false;
  // An engine already chosen for this exact file is remembered and wins; otherwise the card's recommended default (the shared order:
  // the card class and the model family decide, e.g. PolyStrata for a plain GGUF on an RTX 50 and Basalt for its native pack; llama.cpp
  // is last). `verdict.engine` only names the engine the numbers came from. `engine` is what a caller that starts a named path asks
  // for (the native pack's entry asks for Basalt).
  const revision = f.revision;
  // The selection names a real file, never an offline card's variant id (issue #76): a live card's names
  // are already real; a catalog card's id gains its `.gguf` and its first-shard suffix here.
  const fileName = realFileName(c, f);
  // A local card names a repo/file, not an imported folder. Save the exact file id only
  // when that choice unambiguously names one unpinned entry in this library.
  let libraryId = null;
  if (c.local && !revision) {
    const matches = S.library.filter((l) => l.repo === repo && !l.revision)
      .flatMap((l) => (l.files || []).filter((x) => x.name === fileName).map((x) => ({ row: l, file: x })));
    if (matches.some(({ row }) => row.source === 'import')) {
      if (matches.length !== 1 || !matches[0].file.id) return false;
      libraryId = matches[0].file.id;
    }
  }
  const remembered = S.current?.repo === repo && (S.current.file === fileName || S.current.file === f.name)
    && S.current.revision === revision && (!S.current.library_id || !libraryId || S.current.library_id === libraryId)
    ? S.current.engine : null;
  // A file that is not in the library yet is fetched through llama.cpp's plan: a specialist engine's plan answers
  // `plan_needs_files` until the GGUF is here, because those engines read the model files from the library. So the
  // download is planned by llama.cpp, and the engine the card recommends (or the choice remembered for this file) is
  // offered again on Prepare once the files have arrived. When that is not what was saved, the page says so: a choice is
  // never replaced without a word. A live ordinary search card is unpinned (its files carry no revision); the library
  // lookup still decides the first download, never the presence of a pinned revision (issue #374). The bundled offline
  // catalog card keeps its saved recommendation (#76): it is a fallback snapshot, not a live search result.
  const firstDownload = !c.offline && !f.native_engine && !librarySelection({ repo, file: fileName, revision });
  const recommended = f.native_engine || remembered || c.engine_default || f.verdict.engine || c.engines[0];
  const selectedEngine = f.native_engine || engine || (firstDownload ? 'llama_cpp' : recommended) || 'llama_cpp';
  // The card's registry is metadata unless the address explicitly named it: only an explicit registry
  // choice (or a card without the automatic marker) is saved as the selection's source, so an automatic
  // bare ID keeps following the current source order whether Smart Source is on or off.
  const saved = await setCurrent({ repo, file: fileName, engine: selectedEngine, ...(revision ? { revision } : libraryId ? { library_id: libraryId } : {}), ...(c.source && !(c.source_explicit === false && !revision) ? { source: c.source } : {}) });
  // A refused save is already worded by setCurrent; the page stays where it was, so `null` says "reported" and
  // the callers must not add their own "this model cannot be used" note (false is only a real refusal of the card).
  if (!saved.ok) return null;
  toast(t('models.selected_2', { name: c.name, quant: quantLabel(f.quant || quantOf(f.name)) }), 'success');
  if (firstDownload && !engine && recommended && recommended !== selectedEngine) toast(t('models.download_engine_note', { engine: ENGINE_NAME[recommended] || recommended }), 'info');
  if (then) go(then);
  return true;
}
export const pick = useModel;

export const actions = {
  'models-search'() { M.query = $('#q').value; M.tab = 'rec'; load(); },
  'models-more'() { loadMore(); },
  'models-reset'() { M.query = ''; M.tab = 'rec'; load(); },
  async 'catalog-refresh'(b) { b.setAttribute('aria-disabled', 'true'); try { const r = await api.catalogRefresh(); toast(t('models.model_catalog_updated_other', { count: r.count })); M.tab = 'rec'; load(); } catch (e) { toast(e.message, 'error'); bad(b); } finally { b.removeAttribute('aria-disabled'); } },
  'models-tab'(b) { M.tab = b.dataset.tab; M.query = ''; load(); },
  'models-tier'(b) { M.tier = +b.dataset.v; load(); },
  'model-detail'(b) {
    M.detail = b.dataset.repo; const c = S.cards.get(M.detail);
    // A card without usable files has no detail to show: say so in place (issue #104) instead of throwing
    // outside the dialog on `.name` and leaving whatever backdrop was up with nothing in it.
    if (!c) { drawDetail(); openDlg($('#dlg-model')); return; }
    const files = Array.isArray(c.files) ? c.files : [];
    const rec = files[c.recommended] || files[0];
    M.sel = c.selected_file || (S.current?.repo === M.detail ? S.current.file : null) || rec?.name || '';
    M.probe = null;
    drawDetail(); openDlg($('#dlg-model'));
    api.probe(M.detail, c.revision, c.source).then((p) => { if (M.detail === b.dataset.repo && S.cards.get(M.detail) === c) { M.probe = p; const d = $('#dlg-model details'); const open = d?.open; drawDetail(); if (open) $('#dlg-model details').open = true; } }).catch(() => {});
  },
  // The entry of the native pack: choose the pack that is already in the library, or take this model to the prepare screen with
  // Basalt chosen, whose offer block holds the pack's size, its relation to this GGUF and the button that starts the download
  // (`prep-get-pack`). Neither entry converts anything by itself.
  async 'pack-use'() {
    const p = packInLibrary(S.library, publishedPack(S.engines));
    if (!p) { draw(); return; }          // the pack left the library since the card was drawn
    closeModelDlg();
    const saved = await setCurrent({ repo: p.repo, file: p.file, engine: 'basalt' });
    if (saved.ok) go('prepare');
  },
  async 'pack-see'(b) {
    const repo = b.dataset.repo, c = S.cards.get(repo), f = c?.files[c.recommended];
    closeModelDlg();
    if ((await useModel(repo, f?.name || null, 'prepare', 'basalt')) === false) bad(b, t('models.this_model_cant_be_used'));
  },
  'model-file'(b) { M.sel = b.dataset.file; const open = $('#dlg-model details')?.open; drawDetail(); if (open) $('#dlg-model details').open = true; $(`#dlg-model [data-file="${CSS.escape(M.sel)}"]`)?.focus(); },
  async 'model-pick'(b) { const used = await useModel(M.detail, M.sel); if (used === false) return bad(b, t('models.this_model_cant_be_used')); if (used) closeDlg($('#dlg-model')); },
  async 'model-use'(b) { if ((await useModel(b.dataset.repo, null)) === false) bad(b, t('models.this_model_cant_be_used')); },
  async 'imp-pick'() { if (S.importing) return; const p = await api.pickFolder(); if (p && !S.importing) { $('#imp-path') && ($('#imp-path').value = p); M.imp = { path: p }; await scan(); } },
  async 'imp-scan'() { if (S.importing) return; M.imp = { path: $('#imp-path').value.trim() }; await scan(); },
  // Select all / none: the boxes already on screen tick or untick in place (no redraw), so the check animates.
  'imp-toggle'(b) {
    if (S.importing || M.imp?.added || !M.imp?.candidates) return;
    const all = M.imp.candidates.map((c) => c.id);
    M.imp.selected = b.dataset.mode === 'all' ? all : [];
    if (M.imp.candidates.some((c) => c.files?.some((f) => SHARED_ROLES.some((role) => role.kind === f.kind)))) {
      if (!M.imp.selected.length) M.imp.shared = newShared();
      draw();
      return;
    }
    setCandidateTicks(el(), M.imp.selected);
    const none = !M.imp.selected.length;
    b.dataset.mode = none ? 'all' : 'none';
    b.innerHTML = `${ico(none ? 'plus' : 'check', true)}${none ? t('models.select_all') : t('models.select_none')}`;
    el().querySelector('[data-action="imp-add"]')?.setAttribute('aria-disabled', String(none));
  },
  async 'mtp-check'(b) {
    try {
      const r = await api.mtpCheck(b.dataset.path);
      M.mtpConfirm = null;
      M.mtpTask = { id: r.task_id, path: b.dataset.path, pct: 0, message: t('models.mtp_checking') };
      loadMtp(M.detail);
    } catch (e) { toast(e.message, 'error'); }
  },
  async 'mtp-upgrade'(b) {
    try {
      const r = await api.mtpPlan(b.dataset.path, false);
      if (r.refused) { toast(r.refused, 'info'); return; }
      // the safe route is the default; in place only when the plan says it fits (a second copy does not)
      M.mtpMode = r.plan.safe_available ? 'safe' : 'in-place';
      M.mtpConfirm = { path: b.dataset.path, plan: r.plan };
      loadMtp(M.detail);
    } catch (e) { toast(e.message, 'error'); }
  },
  'mtp-mode'(b) { M.mtpMode = b.dataset.mode; loadMtp(M.detail); },
  'mtp-close'() { M.mtpConfirm = null; loadMtp(M.detail); },
  async 'mtp-go'() {
    const c = M.mtpConfirm; if (!c) return;
    try {
      const r = await api.mtpUpgrade(c.path, M.mtpMode, true);
      M.mtpConfirm = null;
      M.mtpTask = { id: r.task_id, path: c.path, pct: 0, message: t('models.mtp_working') };
      loadMtp(M.detail);
    } catch (e) { toast(e.message, 'error'); }
  },
  async 'mtp-cancel'() {
    if (!M.mtpTask) return;
    try { await api.mtpCancel(M.mtpTask.id); } catch (e) { toast(e.message, 'error'); }
  },
  async 'mtp-not-now'(b) {
    const s = M.mtp.get(b.dataset.path); if (!s?.digest) return;
    try { await api.mtpNotNow(s.digest, true); M.mtp.set(b.dataset.path, { ...s, dismissed: true }); loadMtp(M.detail); }
    catch (e) { toast(e.message, 'error'); }
  },
  async 'imp-add'() { await doImport(false); },
  'imp-cancel'() { if (S.importing) return; M.imp = null; draw(); },
  // The conflict was shown with the model that is already there, and this is the person's explicit yes to replacing it.
  async 'imp-replace'() { await doImport(true); },
  'imp-conflict-back'() { M.imp = { ...M.imp, conflict: null }; draw(); },
  async 'imp-use'() {
    let c = null;
    for (const repo of [M.imp.repo, M.imp.local_repo, M.imp.guess_repo]) { if (repo && (c = await live(repo).catch(() => null))) break; }
    if (c) { const f = c.files[c.recommended]; const saved = await setCurrent({ repo: c.repo, file: f.name, engine: c.engine_default || f.verdict.engine || 'llama_cpp', ...(f.revision ? { revision: f.revision } : {}), ...(c.source && !(c.source_explicit === false && !f.revision) ? { source: c.source } : {}) }); if (saved.ok) go('prepare'); }
    else { toast(t('models.this_model_wasnt_found_search'), 'info'); }
  },
};

/**
 * Import the ticked models. `replace` is the answer to a conflict (issue #145): the folder picked holds other files than
 * the model already in the library, and the person chose to replace that entry. Same files are never a conflict: the
 * backend refreshes the record and says so (`refreshed`), and the screen ends on a success message either way.
 */
async function doImport(replace) {
  if (S.importing || !M.imp?.path || M.imp.added || M.imp.shared_failure || !hasSelectedModel(M.imp) || sharedIncomplete(M.imp)) return;
  S.importing = { pct: 0, message: null };
  if (replace) M.imp = { ...M.imp, conflict: null };
  draw();
  try {
    const { path, shared: choices } = M.imp;
    // Keep the receipt's first import launchable even when a projector was ticked first.
    const extras = new Set(M.imp.candidates.filter((c) => c.companion_only).map((c) => c.id));
    const selected = [...M.imp.selected].sort((a, b) => Number(extras.has(a)) - Number(extras.has(b)));
    const shared = sharedPayload(M.imp);
    const r = await api.importFolder(path, true, selected, replace, shared);
    M.imp = { ...r, path, selected, conflict: null, error: null, shared: choices, shared_failure: null };
    await import('../store.js').then((m) => m.refresh(['library']));
    notify('import-complete');
    toast(r.refreshed ? t('models.already_in_library') : t('models.added_to_the_model_library'));
  } catch (e) {
    // The id is already a model in the library with other files: name it, and let the person replace it or cancel.
    if (e.code === 'import_conflict' || e.code === 'import_conflict_legacy') {
      const p = errParts(e);
      M.imp = { ...M.imp, error: null, conflict: { what: p.what, why: p.why } };
    } else if (e.params?.shared_binding) {
      // The binding transaction failed. Show the engine's fresh re-read of applied/unapplied/conflicting
      // items and the safe recovery, re-read the library, and do not offer a blind retry of the same click.
      M.imp = { ...M.imp, error: null, shared_failure: { ...e.params.shared_binding, detail: e.message }, shared_reread: false };
      await import('../store.js').then((m) => m.refresh(['library'])).catch(() => {});
      if (M.imp) M.imp = { ...M.imp, shared_reread: true };
    } else {
      M.imp = { ...M.imp, error: e.message };
    }
  } finally { S.importing = null; draw(); }
}

/** The ticks of the import preview: the screen keeps which candidates will be imported (issue #39). */
export function onChange(e) {
  if (S.importing) return;
  const box = e.target;
  if (M.imp?.added && (box?.dataset?.imp || box?.dataset?.sharedRole || box?.dataset?.sharedCompanion || box?.dataset?.sharedModel || box?.dataset?.sharedProfile)) return;
  if (box?.dataset?.sharedRole && M.imp) {
    const s = sharedState(M.imp)[box.dataset.sharedRole];
    if (s) { s.on = !!box.checked; draw(); }
    return;
  }
  if (box?.dataset?.sharedCompanion && M.imp) {
    const s = sharedState(M.imp)[box.dataset.sharedCompanion];
    if (s) { s.companion = box.value || ''; draw(); }
    return;
  }
  if (box?.dataset?.sharedModel && M.imp) {
    const s = sharedState(M.imp)[box.dataset.sharedModel];
    if (s) {
      const key = sharedKey({ candidate: box.dataset.sharedCandidate || '', file: box.dataset.sharedFile || '' });
      const has = (s.models || []).includes(key);
      if (box.checked && !has) s.models = [...(s.models || []), key];
      if (!box.checked && has) s.models = (s.models || []).filter((k) => k !== key);
      draw();
    }
    return;
  }
  if (box?.dataset?.sharedProfile && M.imp) {
    const s = sharedState(M.imp).draft;
    if (s) s.profile = box.value;
    return;
  }
  if (!box?.dataset?.imp || !M.imp?.candidates) return;
  const has = M.imp.selected.includes(box.dataset.imp);
  if (box.checked && !has) M.imp.selected.push(box.dataset.imp);
  if (!box.checked && has) M.imp.selected = M.imp.selected.filter((x) => x !== box.dataset.imp);
  const all = M.imp.selected.length === M.imp.candidates.length;
  const toggle = el().querySelector('[data-action="imp-toggle"]');
  if (toggle) { toggle.dataset.mode = all ? 'none' : 'all'; toggle.innerHTML = `${ico(all ? 'check' : 'plus', true)}${all ? t('models.select_none') : t('models.select_all')}`; }
  el().querySelector('[data-action="imp-add"]')?.setAttribute('aria-disabled', String(!M.imp.selected.length || sharedIncomplete(M.imp) || !!M.imp.shared_failure));
  if (M.imp.shared) {
    const selected = new Set(M.imp.selected);
    const { files, models } = sharedCatalog(M.imp);
    for (const role of SHARED_ROLES) {
      const s = M.imp.shared[role.id];
      if (!s) continue;
      s.models = (s.models || []).filter((key) => selected.has(String(key).split('\u0000')[0]));
      const ref = parseSharedRef(s.companion);
      if (ref && !selected.has(ref.candidate)) s.companion = '';
      if (!models.length || !files.some((f) => f.kind === role.kind)) s.on = false;
    }
    draw();
  }
}

/** The draft profile name is kept while typing; no other field uses this input. */
export function onInput(e) {
  if (M.imp?.added) return;
  if (e.target?.dataset?.sharedProfile && M.imp) {
    const s = sharedState(M.imp).draft;
    if (s) s.profile = e.target.value;
    const btn = el().querySelector('[data-action="imp-add"]');
    if (btn) btn.setAttribute('aria-disabled', String(S.importing || !(M.imp.selected || []).length || sharedIncomplete(M.imp) || !!M.imp.shared_failure));
  }
}

async function scan() {
  const p = M.imp.path;
  if (!p) { M.imp = { path: '', error: t('models.enter_a_folder_path_first') }; return draw(); }
  try { const r = await api.importFolder(p, false); M.imp = { ...r, path: p, selected: (r.candidates || []).filter((c) => !c.companion_only).map((c) => c.id), shared: newShared() }; } catch (e) { M.imp = { path: p, error: e.message }; bad($('#h-imp')?.closest('section')); }
  draw();
}
export function onKey(e) { if (e.key === 'Enter' && imeKeystroke(e)) return; if (e.key === 'Enter' && e.target.id === 'q') actions['models-search'](); if (e.key === 'Enter' && e.target.id === 'imp-path') actions['imp-scan'](); }
