// Downloaded models: what is on disk, where, whether its fingerprint is checked, and how much space is left.
import { $, esc, ico, toast, tabBar, fmtGb, hint, applyVars, mediaLabel, openDlg, closeDlg, errorBlock } from '../util.js';
import { S } from '../store.js';
import { api } from '../api.js';
import { hfNotices } from './workspace.js';
import { ensureModels, rowOf, visionBadge, multimodalBadge, modelSettingsBlock } from '../hub.js';
import { weightFiles } from '../modelfiles.js';
import { openFileChooser, useLibraryEntry, switchBusy } from '../modeluse.js';
import { libraryFamilyIcon } from '../modelfamily.js';
import { libraryIdentity } from '../modelidentity.js';
import { t, th, ta, raw, msgText } from '../i18n.js';

const el = () => $('[data-view=assets]');

/** The removal dialog: the plan of the model picked last, the source checkbox and its second confirmation. */
const RM = { plan: null, id: null, source: false, second: false, busy: false, error: null };

/** One library row: the model's own name first, the file or folder it is stored under second, and the
 *  quantization as a tag (issue #84). A folder named only after its quantization is not a model name. */
function libraryRow(l) {
  const id = libraryIdentity(l, S.cards.get(l.repo)?.name || '');
  const quant = id.quant ? `<span class="badge mist plain" title="${ta('glossary.quant.name')}">${esc(id.quant)}</span>` : '';
  const files = l.files.map((f) => `${esc(f.name)} · ${fmtGb(f.size_gb)} · ${f.hash_state === 'ok' ? t('assets.fingerprint_verified') : t('assets.fingerprint_pending')}${f.kind === 'mmproj' ? t('assets.vision_projector_file') : ''}`).join('<br>');
  const perFile = l.files.filter((f) => f.kind !== 'mmproj').map((f) => {
    const row = rowOf(f.id);
    return `<span class="file-tags">${l.files.length > 1 ? `<span class="t-meta mono model-sub" title="${esc(f.name)}">${esc(f.name)}</span>` : ''}${multimodalBadge(row?.multimodal, null)}${visionBadge(row)}${row?.auto_load === 'allow' ? `<span class="badge mist plain">${ico('bolt', true)}${t('common.allow_auto_load')}</span>` : ''}</span>${modelSettingsBlock(f.id)}`;
  }).join('');
  return `<li><span class="thumb th-sand fam-thumb">${libraryFamilyIcon(l)}</span>
    <span class="grow"><span class="t-item model-name" title="${esc(id.name)}">${esc(id.name)}</span><span class="t-meta mono model-sub" title="${esc(l.path)}">${esc(id.secondary)}</span>
    <span class="file-tags">${quant}<span class="badge mist plain">${fmtGb(id.sizeGb || l.size_gb)}</span>${l.mtp_draft ? `<span class="badge mist plain" title="${esc(l.mtp_draft)}">${ico('bolt', true)}${t('modeluse.mtp_draft')}</span>` : ''}</span>
    <span class="t-meta">${files}</span>
    ${perFile}</span>
    <span class="tail"><span class="badge mist">${l.source === 'import' ? t('assets.import_in_place') : t('common.downloaded')}</span><button class="btn btn-outline sm" data-action="asset-use" data-id="${esc(l.id)}">${ico('start', true)}${t('common.use_it')}</button><button class="btn btn-ghost sm" data-action="asset-remove" data-id="${esc(l.id)}" aria-label="${ta('assets.remove_model')}">${ico('minus', true)}${t('common.remove')}</button></span></li>`;
}

export function render() {
  ensureModels();
  const vols = S.hw?.volumes || [], root = S.settings?.library_root || '';
  const total = S.library.reduce((a, l) => a + l.size_gb, 0);
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">Files · Library</p><h1 class="t-display" id="h-assets" tabindex="-1">${t('common.models')}</h1></div>
    <p class="t-meta">${t('assets.models_youve_downloaded_or_imported')}${hint('hash', t('common.what_is_a_fingerprint'))}</p>
  </div>
  ${tabBar('models')}
  ${hfNotices()}
  <div class="grid g-7-5">
    <section class="card" aria-labelledby="h-lib">
      <header><h2 class="t-card" id="h-lib">${t('assets.model_library')}</h2><span class="badge mist">${S.libraryIndexing ? t('assets.indexing_the_library') : t('assets.other', { library: S.library.length, total: fmtGb(total) })}</span><button class="btn btn-ghost sm" data-action="hf-check">${ico('refresh', true)}${t('assets.check_for_new_model_versions')}</button></header>
      ${S.library.length ? `<ul class="items lib-list">${S.library.map(libraryRow).join('')}</ul>`
      : S.libraryIndexing ? `<div class="loading-row" role="status">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('assets.indexing_the_library')}</span></div>`
      : `<div class="empty"><p class="t-item">${t('assets.the_library_is_empty')}</p><p class="t-meta">${t('assets.download_one_on_the_models')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="models">${ico('discover', true)}${t('common.choose_a_model')}</button></div></div>`}
    </section>
    <div class="stack">
      <section class="card" aria-labelledby="h-vol">
        <header><h2 class="t-card" id="h-vol">${t('assets.disk')}</h2>${ico('disk')}</header>
        <ul class="items">${vols.map((v) => { const used = 1 - v.free_gb / v.total_gb; const here = root.toUpperCase().startsWith(v.mount.toUpperCase().slice(0, 2)); return `<li><span class="grow"><span class="t-item">${esc(v.mount)} ${here ? t('assets.the_model_library_is_here') : ''}</span><div class="bar" data-p="${used.toFixed(3)}" role="img" aria-label="${ta('assets.used', { used: Math.round(used * 100) })}"><i></i></div><span class="t-meta">${th('common.free', { free_gb: raw(fmtGb(v.free_gb)), total_gb: raw(fmtGb(v.total_gb)), media: mediaLabel(v.media) })}</span></span></li>`; }).join('')}</ul>
        <p class="t-meta">${th('assets.library_location_you_can_change', { root })}</p>
      </section>
      <section class="card" aria-labelledby="h-dd">
        <header><h2 class="t-card" id="h-dd">${t('assets.why_does_this_save_space')}</h2><span class="badge sage">${t('common.reuse')}</span></header>
        <p class="t-meta">${t('assets.plinth_decides_whether_two_files')}${hint('hardlink', t('common.what_is_a_hard_link'))}</p>
        <p class="t-num">${fmtGb(S.savedGb || 0)}</p><p class="t-meta">${t('assets.space_saved_by_reuse_in')}</p>
      </section>
    </div>
  </div>`;
  applyVars(el());
}

export function update(what) { if (what === 'refresh' || what === 'current' || what === 'hub' || what === 'library') render(); }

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

export const actions = {
  async 'hf-check'(b) {
    try { await api.hfCheck(); S.settings = await api.settings(); render(); toast((S.settings.hf_updates || []).length ? t('assets.some_models_have_been_updated') : t('assets.all_downloaded_models_are_up')); } catch (e) { toast(e.message, 'error'); }
  },
  async 'asset-use'(b) {
    const l = S.library.find((x) => x.id === b.dataset.id);
    if (!l) return;
    // One model file: the button is the one step it always was. Several (two quants, or a base model and its MTP draft
    // layer): ask which one, then prepare that one (issue #163). A running model is stopped only after a confirmation.
    if (switchBusy()) { toast(t('modeluse.switch_running'), 'info'); return; }
    const files = weightFiles(l);
    if (files.length > 1) {
      openFileChooser(l, { then: 'prepare' });
      return;
    }
    await useLibraryEntry(l, files[0] || l.files[0], 'workspace');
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
