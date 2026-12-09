// Downloaded models: what is on disk, where, whether its fingerprint is checked, and how much space is left.
import { $, esc, ico, toast, go, tabBar, fmtGb, hint, applyVars, mediaLabel } from '../util.js';
import { S, setCurrent, card } from '../store.js';
import { api } from '../api.js';
import { pick } from './models.js';
import { hfNotices } from './workspace.js';
import { ensureModels, rowOf, visionBadge, modelSettingsBlock } from '../hub.js';
import { t, th, ta, raw } from '../i18n.js';

const el = () => $('[data-view=assets]');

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
      <header><h2 class="t-card" id="h-lib">${t('assets.model_library')}</h2><span class="badge mist">${t('assets.other', { library: S.library.length, total: fmtGb(total) })}</span><button class="btn btn-ghost sm" data-action="hf-check">${ico('refresh', true)}${t('assets.check_for_new_model_versions')}</button></header>
      ${S.library.length ? `<ul class="items lib-list">${S.library.map((l) => `<li><span class="thumb th-sand">${ico('assets')}</span>
        <span class="grow"><span class="t-item">${esc(l.name)}</span><span class="t-meta mono">${esc(l.path)}</span>
        <span class="t-meta">${l.files.map((f) => `${esc(f.name)} · ${fmtGb(f.size_gb)} · ${f.hash_state === 'ok' ? t('assets.fingerprint_verified') : t('assets.fingerprint_pending')}${f.kind === 'mmproj' ? t('assets.vision_projector_file') : ''}`).join('<br>')}</span>
        ${l.files.filter((f) => f.kind !== 'mmproj').map((f) => { const row = rowOf(f.id); return `<span class="file-tags">${l.files.length > 1 ? `<span class="t-meta mono">${esc(f.name)}</span>` : ''}${visionBadge(row)}${row?.auto_load === 'allow' ? `<span class="badge mist plain">${ico('bolt', true)}${t('common.allow_auto_load')}</span>` : ''}</span>${modelSettingsBlock(f.id)}`; }).join('')}</span>
        <span class="tail"><span class="badge mist">${l.source === 'import' ? t('assets.import_in_place') : t('common.downloaded')}</span><button class="btn btn-outline sm" data-action="asset-use" data-id="${esc(l.id)}">${ico('start', true)}${t('common.use_it')}</button></span></li>`).join('')}</ul>`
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

export function update(what) { if (what === 'refresh' || what === 'current' || what === 'hub') render(); }

export const actions = {
  async 'hf-check'(b) {
    try { await api.hfCheck(); S.settings = await api.settings(); render(); toast((S.settings.hf_updates || []).length ? t('assets.some_models_have_been_updated') : t('assets.all_downloaded_models_are_up')); } catch (e) { toast(e.message, 'error'); }
  },
  async 'asset-use'(b) {
    const l = S.library.find((x) => x.id === b.dataset.id);
    try {
      // The model file of the entry, never its vision projector: a native pack is the only file, a GGUF folder may hold an mmproj.
      const w = l.files.find((f) => f.kind !== 'mmproj') || l.files[0];
      if (l.revision && w) {
        const remembered = S.current?.repo === l.repo && S.current.file === w.name && S.current.revision === l.revision ? S.current.engine : null;
        await setCurrent({ repo: l.repo, file: w.name, engine: l.engine || remembered || 'llama_cpp', revision: l.revision });
        go('workspace');
        return;
      }
      await card(l.repo);
      await pick(l.repo, w?.name, 'workspace');
    } catch { toast(t('assets.plinth_couldnt_tell_which_model'), 'info'); go('models'); }
  },
};
