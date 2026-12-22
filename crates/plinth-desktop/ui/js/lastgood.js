// Only an explicit button click can stage or undo a restore. The backend owns
// the preview and the confirmation token. No parameters travel back on Apply.
import { api } from './api.js';
import { t, ta, th, fmtDateTime } from './i18n.js';
import { closeDlg, ENGINE_NAME, esc, ico, openDlg } from './util.js';

const fields = {
  context: 'tuning.context_length', gpu_layers: 'lastGood.layers', cpu_experts: 'lastGood.experts', cache_type: 'tuning.chat_cache_precision',
  flash_attn: 'lastGood.flash', batch: 'tuning.batch_size', threads: 'tuning.cpu_threads',
  parallel: 'tuning.requests_at_once', vram_reserve_mib: 'tuning.reserved_video_memory',
};
const label = (value, key) => key === 'cpu_experts' && value != null
  ? value === 'all' ? t('lastGood.all') : value === 'none' ? t('tuning.off') : th('lastGood.first', { count: value.first })
  : value == null ? t('tuning.plinths_default')
  : typeof value === 'boolean' ? t(value ? 'tuning.on' : 'tuning.off') : esc(String(value));

export function comparison(p) {
  if (!p.saved) return '';
  const keys = Object.keys(fields);
  const absent = keys.filter((k) => p.saved[k] == null);
  const changed = keys.filter((k) => p.saved[k] != null && (k === 'cpu_experts'
    ? JSON.stringify(p.saved[k]) !== JSON.stringify(p.current[k]) : p.saved[k] !== p.current[k]));
  return `<p class="t-meta">${th('lastGood.ready', { time: fmtDateTime(p.ready_ms) })}</p>
    ${changed.length ? `<table><thead><tr class="t-meta"><th>${t('lastGood.field')}</th><th>${t('lastGood.current')}</th><th>${t('lastGood.saved')}</th></tr></thead>
    <tbody>${changed.map((k) => `<tr><th scope="row" class="t-item">${t(fields[k])}</th><td class="mono">${label(p.current[k], k)}</td><td class="mono">${label(p.saved[k], k)}</td></tr>`).join('')}</tbody></table>` : ''}
    ${absent.length ? `<p class="t-meta">${th('lastGood.missing', { names: absent.map((k) => t(fields[k])).join(' · ') })}</p>` : ''}`;
}

export function targetEngineFor(row, file, current) {
  const pack = file?.match(/\.(strata|basalt|ninfer)$/i)?.[1].toLowerCase();
  return pack || row.engine || (current?.repo === row.repo && current.engine) || 'llama_cpp';
}

export function openLastGood(row, files, preferred, current, root) {
  if (!files.length || document.getElementById('dlg-last-good')) return;
  const dlg = document.createElement('dialog');
  dlg.id = 'dlg-last-good';
  dlg.className = 'wide';
  dlg.setAttribute('aria-labelledby', 'last-good-title');
  const initial = targetEngineFor(row, preferred?.name || files[0].name, current);
  dlg.innerHTML = `<div class="in">
    <header class="dm-head"><div class="grow"><p class="t-meta mono">${esc(row.id)}</p><h2 class="t-section" id="last-good-title">${t('lastGood.title')}</h2></div>
    <button class="icon-btn" aria-label="${ta('common.close')}" data-dismiss>${ico('close')}</button></header>
    <p class="t-meta mono">${esc(root || row.path || '')}</p>
    <div class="choices">
      <label class="field"><span class="t-meta">${t('lastGood.file')}</span><select class="input" name="file">${files.map((f, i) =>
        `<option value="${i}"${f.name === preferred?.name ? ' selected' : ''}>${esc(f.name)}</option>`).join('')}</select></label>
      <label class="field"><span class="t-meta">${t('common.engine')}</span><select class="input" name="engine">${Object.entries(ENGINE_NAME).map(([key, name]) =>
        `<option value="${key}"${key === initial ? ' selected' : ''}>${esc(String(name))}</option>`).join('')}</select></label>
    </div>
    <div class="step-notes" aria-live="polite" data-preview></div>
    <div class="foot"><button class="btn btn-ghost" data-dismiss>${t('common.close')}</button><button class="btn btn-primary" data-confirm hidden></button></div>
  </div>`;
  const file = dlg.querySelector('[name=file]'), engine = dlg.querySelector('[name=engine]');
  const panel = dlg.querySelector('[data-preview]'), confirm = dlg.querySelector('[data-confirm]');
  for (const b of dlg.querySelectorAll('[data-dismiss]')) b.onclick = () => closeDlg(dlg);
  dlg.addEventListener('close', () => dlg.remove(), { once: true });
  document.body.append(dlg);
  openDlg(dlg);
  let seq = 0;
  async function load(action = 'preview', token) {
    const ticket = ++seq;
    const model = files[file.value]?.id;
    file.disabled = engine.disabled = action !== 'preview';
    confirm.hidden = true;
    panel.textContent = t('lastGood.reading');
    let p;
    try {
      if (!model) throw new Error();
      p = await api.lastGood({ library: root, model, engine: engine.value, action, token });
    } catch { p = { status: 'unavailable' }; }
    if (seq !== ticket || !dlg.open) return;
    file.disabled = engine.disabled = false;
    const undo = !!p.pending;
    const status = p.status || 'unavailable';
    const note = status === 'preview' ? 'scope' : status;
    panel.innerHTML = `${comparison(p)}<div class="notice${['changed', 'damaged', 'extras'].includes(status) ? ' caution' : ''}">
      ${ico(status === 'staged' || status === 'undone' ? 'success' : 'info')}<span class="grow">${t('lastGood.' + note)}</span></div>`;
    if (undo || (status === 'preview' && p.token)) {
      confirm.textContent = t(undo ? 'lastGood.undo' : 'lastGood.apply');
      confirm.onclick = () => load(undo ? 'undo' : 'apply', undo ? p.pending : p.token);
      confirm.hidden = false;
    }
  }
  engine.onchange = () => load();
  file.onchange = () => {
    engine.value = targetEngineFor(row, files[file.value]?.name, current);
    return load();
  };
  return load();
}
