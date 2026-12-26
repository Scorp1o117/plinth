import { TABS, TITLES, parse } from './routes.js';
import { cancelClose, closeDlg, clearDialogMotion, rememberDialogFocus, redrawKeepFocus, reduceMotion, ms, px, curve, frames, travel } from './motion.js';
export { closeDlg, redrawKeepFocus };
import { t, th, ta, lz, raw, msgText, msgParts, parseCoded, isEn, fmtNum as groupNum, fmtTime as fmtClock } from './i18n.js';
// Small DOM helpers and formatters shared by every screen.
export const $ = (s, r = document) => r.querySelector(s);
export const $$ = (s, r = document) => [...r.querySelectorAll(s)];
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
/** The unified API address only while the gateway is listening: a leftover address from a failed bind can point at another program. */
export const gatewayBase = (g) => (g?.listening && typeof g?.base_url === 'string' ? g.base_url : '');

export const ico = (n, sm) => `<svg class="icon${sm ? ' sm' : ''}" aria-hidden="true" focusable="false"><use href="vendor/sprite.svg#i-${n}"/></svg>`;

export const gb = (n, d = 1) => (n >= 100 ? n.toFixed(0) : n.toFixed(d));
export const fmtGb = (n) => (n < 1 ? `${Math.round(n * 1024)} MB` : `${gb(n, n < 10 ? 2 : 1)} GB`);
export const fmtRate = (bps) => (bps >= 1e9 ? `${(bps / 1e9).toFixed(1)} GB/s` : `${Math.round(bps / 1e6)} MB/s`);
export const fmtEta = (s) => (s < 60 ? t('common.s', { s: Math.ceil(s) }) : t('common.min', { s: Math.ceil(s / 60) }));
export const fmtTime = (ms) => fmtClock(ms);
export const fmtNum = (n) => (n >= 1e6 ? `${(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${(n / 1e3).toFixed(1)}K` : String(n));

export const ENGINE_NAME = { llama_cpp: 'llama.cpp', ninfer: 'NInfer', strata: 'Strata', polystrata: 'PolyStrata', basalt: lz('common.basalt_engine'), kvmem: 'KVMem' };
export const ENGINE_BADGE = { llama_cpp: 'sand', ninfer: 'mist', strata: 'sage', polystrata: 'lavender', basalt: 'mist', kvmem: 'sand' };
/** Badge colour for an engine name on a model card: the Qwen4 specialist engines are lavender, the rest are plain info. */
export const ENGINE_KIND = { llama_cpp: 'mist', ninfer: 'mist', strata: 'mist', polystrata: 'lavender', basalt: 'lavender', kvmem: 'sand' };
export const ENGINE_ICON = { llama_cpp: 'engine-llama', ninfer: 'engine-ninfer', strata: 'engine-strata', polystrata: 'engine-polystrata', basalt: 'engine-basalt', kvmem: 'engine-kvmem' };
export const LEVEL_ICON = { smooth: 'success', slow: 'clock', insufficient: 'warning', unsupported: 'error' };
export const LEVEL_BADGE = { smooth: 'sage', slow: 'sand', insufficient: 'sand', unsupported: 'rose' };

/** The words of a verdict: its level, or the special label the backend names (`verified`). */
/** Local imports have an empty author / quantization on the wire; the UI words them. */
export const authorLabel = (c) => c.author || t('lib.local_author');
export const quantLabel = (q) => q || t('lib.local_file');
export const mediaLabel = (m) => t(`media.${m || 'unknown'}`);
/** The bare drive letter from "D:", "D:\" or "D:\Plinth\x"; each language template adds its own marker. */
export const driveLetter = (p) => { const s = String(p ?? ''); const m = /^[A-Za-z]/.exec(s.trim()); return m ? m[0].toUpperCase() : s.replace(/[:\\/]+$/, ''); };
export const verdictLabel = (v) => t(v.level_label ? `verdict.label.${v.level_label}` : `verdict.level.${v.level}`);
/** True only for a slow verdict the backend did not label itself. An unlisted architecture, a missing estimate and an
 *  embedding model arrive as slow with `level_label: unverified`: they are not "this combination will be slower", and a
 *  page that repeats them as one would be saying something the engine did not. */
export const isPlainSlow = (v) => v?.level === 'slow' && !v.level_label;
/** Verdict as a word plus a glyph. Never colour alone. */
export const verdictBadge = (v) => `<span class="badge ${LEVEL_BADGE[v.level] || 'mist'} verdict" data-level="${v.level}">${ico(LEVEL_ICON[v.level], true)}${esc(verdictLabel(v))}</span>`;

/** Sets a CSS custom property through CSSOM, which a strict CSP allows (inline style attributes are not). */
export const setVar = (el, name, val) => el && el.style.setProperty(name, String(val));

/**
 * One progress number as the bar shows it: the fill fraction, the `data-p` text and the `aria-valuenow` percent.
 * Pure (no DOM), so tools/test-progress-patch.mjs can pin the rounding the screens share.
 */
export function progressParts(pct) {
  const p = Math.max(0, Math.min(1, Number(pct) || 0));
  return { p, data: p.toFixed(3), now: String(Math.round(p * 100)) };
}

/**
 * Moves one progress bar in place (issue #70): updates only `data-p`, `--p` and `aria-valuenow` on the element the
 * markup already drew, so no screen is rebuilt and no CSS animation on the page restarts on every progress tick.
 * Returns false when the bar is not on the page (the caller then redraws the whole strip, once).
 */
export function patchBar(bar, pct) {
  if (!bar) return false;
  const { p, data, now } = progressParts(pct);
  bar.dataset.p = data;
  setVar(bar, '--p', data);
  bar.setAttribute('aria-valuenow', now);
  return true;
}

/** Sets an element's text only when it changed, so a progress tick touches no node it does not have to. */
export function patchText(el, text) {
  if (el && el.textContent !== text) el.textContent = text;
}

/** "What is this?" link for a glossary term. */
export const hint = (id, text = lz('common.what_is_this')) => `<button type="button" class="hint" data-action="term" data-term="${id}">${esc(text)}</button>`;

const timers = new Set();
export const later = (fn, ms) => { const id = setTimeout(() => { timers.delete(id); fn(); }, ms); timers.add(id); return id; };

export function toast(msg, icon = 'success') {
  const el = document.createElement('div');
  el.className = 'toast';
  el.innerHTML = `<span class="draw">${ico(icon, true)}</span><span>${esc(msg)}</span>`;
  const host = $('#toasts');
  host.append(el);
  // A popover sits in the top layer, so a toast shows above an open modal dialog.
  try { if (host.matches(':popover-open')) host.hidePopover(); host.showPopover(); } catch { /* older engine: plain overlay */ }
  dropIn(el);
  later(() => {
    const gone = dropOut(el);
    gone.then(() => { el.remove(); if (!host.children.length) try { host.hidePopover(); } catch { /* ignore */ } });
  }, 2800);
}

/* A toast falls in from above and lets gravity take it away: slow as it lands, faster as it drops away. */
function dropIn(el) {
  if (!el.animate) return;
  if (reduceMotion()) return el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms('--motion-short') });
  const lift = px('--motion-shift-lg');
  const path = travel(0, lift, { dock: true, bendX: px('--motion-shift-xs') });
  return el.animate(frames(path, 0, -lift).map(k => ({ ...k, opacity: Math.min(1, k.offset * 2) })),
    { duration: ms('--motion-medium') });
}
function dropOut(el) {
  if (!el.animate) return Promise.resolve();
  const done = el.animate(reduceMotion()
    ? [{ opacity: 1 }, { opacity: 0 }]
    : [{ opacity: 1, transform: 'none' }, { opacity: 0, transform: `translateY(${px('--motion-shift-xl')}px)` }],
  { duration: ms('--motion-fast'), easing: curve('--motion-ease-exit'), fill: 'forwards' });
  return done.finished.catch(() => {});
}

export function bad(el, msg) {
  if (el) {
    el.classList.remove('shake'); void el.offsetWidth; el.classList.add('shake');
    el.addEventListener('animationend', () => el.classList.remove('shake'), { once: true });
  }
  if (msg) toast(msg, 'error');
}

export function flash(el) { if (!el) return; el.classList.remove('pulse'); void el.offsetWidth; el.classList.add('pulse'); }

export async function copyText(text) {
  try { await navigator.clipboard.writeText(text); } catch {
    const ta = document.createElement('textarea'); ta.value = text; document.body.append(ta); ta.select();
    try { document.execCommand('copy'); } catch { /* ignore */ }
    ta.remove();
  }
}

/** Marks a button as copied for a moment (drawn check, label change). */
export async function copyButton(btn, text, label = lz('common.copied')) {
  await copyText(text);
  const old = btn.innerHTML;
  btn.classList.add('copied');
  btn.innerHTML = `${ico('check', true)}<span>${esc(label)}</span>`;
  later(() => { btn.classList.remove('copied'); btn.innerHTML = old; }, 1400);
}

/**
 * A quiet line for the engine cards and the prepare page when this PC's Windows application control policy would refuse the
 * unsigned engine binaries (issue #172: Smart App Control, or a WDAC/AppLocker policy). It says what the policy does and what
 * the person can do about it, and it is never a refusal. `settings` is `S.settings`: empty when the policy is off or the probe
 * could not tell, so nothing is warned about on a guess.
 */
export function appControlNotice(settings) {
  if (!settings?.app_control?.blocks_unsigned) return '';
  return `<div class="notice caution" role="status">${ico('warning')}<div class="grow"><p class="t-item">${esc(msgText({ code: 'app_control_blocks_engines' }))}</p></div></div>`;
}

/**
 * What an error says, as two lines. `e` is a coded error ({ code, params, cause? }, from the backend or an Error made by api.js)
 * or a block the UI made itself ({ what, why }). A cause comes first: it is what went wrong underneath.
 */
export function errParts(e) {
  if (!e) return { what: '', why: '' };
  const c = e.code ? e : parseCoded(e.message);
  if (c) {
    const p = msgParts(c);
    const cause = c.cause ? msgText(c.cause) : '';
    return { what: p.what, why: [cause, p.why].filter(Boolean).join(t('sep.sentence')) };
  }
  return { what: String(e.what ?? e.message ?? e), why: String(e.why ?? '') };
}

/** Plain-words error block: what happened, why, and the button for the next step. */
export function errorBlock(e, actions = {}) {
  const { what, why } = errParts(e);
  const next = (e.next || []).map((n, i) => {
    const canonical = String(n.action || '').replaceAll('_', '-');
    const action = actions[n.action] || actions[canonical] || canonical;
    return `<button class="btn ${i === 0 ? 'btn-primary' : 'btn-outline'} sm" data-action="${esc(action)}">${esc(n.key ? t(n.key) : n.label)}</button>`;
  }).join('');
  // Every error can be reported in one click: the issue page opens pre-filled (see screens/feedback.js).
  const code = e.code ? JSON.stringify({ code: e.code, params: e.params || {} }) : '';
  const report = e.noReport ? '' : `<button class="btn btn-ghost sm" data-action="report-issue" data-what="${esc(what)}" data-why="${esc(why)}" data-code="${esc(code)}" data-step="${esc(e.step || '')}">${ico('feedback', true)}${t('common.report_this_problem')}</button>`;
  return `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-item">${esc(what)}</p>${why ? `<p class="t-meta">${esc(why)}</p>` : ''}${next || report ? `<div class="chips">${next}${report}</div>` : ''}</div></div>`;
}

/** Opens a modal dialog. The content comes first (the caller fills the element), and a failure to show it is a close,
 *  never a backdrop without a dialog (issue #78): an element that is missing or has nothing to show is left closed, and
 *  a `showModal()` that throws (already open in another stack, removed from the document) closes what it can instead
 *  of leaving the grey layer up. */
export function openDlg(el) {
  if (!el) return;
  // A dialog still travelling away from a close that is being superseded: cancel that dismissal first, so its
  // deadline cannot close the dialog again underneath the reopen (issue #78).
  cancelClose(el);
  if (!el.open) rememberDialogFocus(el);
  if (el.open) {
    // Already open: the caller has just refilled it, so it only needs its resting visibility back — a
    // superseded exit or a held entrance animation may be keeping it at opacity 0 (issue #104).
    clearDialogMotion(el);
    if (!el.textContent.trim()) { try { el.close(); } catch { /* nothing was open */ } }
    return;
  }
  if (!el.textContent.trim()) { try { el.close(); } catch { /* nothing was open */ } return; }
  // A reopen must start from the resting style: drop whatever animations a previous open or close left
  // behind, so nothing can hold the freshly shown dialog at opacity 0 (issue #104). Cancelling a finished
  // entrance is a no-op visually; cancelling one still running simply ends the travel early.
  clearDialogMotion(el);
  try { el.showModal(); }
  catch {
    try { el.close(); } catch { /* nothing was open */ }
    // A dialog that was already open in the modal stack is not ours to close from here; the one we failed to show is.
    if (el.open) el.close();
  }
}

export const go = (name) => { location.hash = `#/${name}`; };

/** The tab shown now in a view with tabs (the first tab when the address is for another view). */
export const tabOf = (view) => { const r = parse(location.hash); return r.view === view ? r.tab : TABS[view][0][0]; };
/** The tab strip every panel of a view draws under its page head. A tab is a link to #/<view>/<tab>. */
export const tabBar = (view) => {
  const cur = tabOf(view);
  return `<div class="tabs view-tabs" role="tablist" aria-label="${ta('common.pages', { view: TITLES[view] })}">${TABS[view].map(([k, l]) => `<button class="tab" role="tab" id="vt-${view}-${k}" aria-selected="${cur === k}" data-action="goto" data-to="${view}/${k}">${l}</button>`).join('')}</div>`;
};

/** Ring chart (same drawing as the mockups). segs: [[class, value]], total in `unit`. */
export function ringHtml(segs, total, unit) {
  const r = 48; let start = 0;
  const used = segs.reduce((a, s) => a + s[1], 0);
  const circles = segs.map(([c, v]) => { const len = Math.max(0, v / total * 100); const el = `<circle class="${c}" cx="60" cy="60" r="${r}" pathLength="100" stroke-dasharray="${Math.max(0, len - 0.8).toFixed(2)} ${(100 - len + 0.8).toFixed(2)}" stroke-dashoffset="${(-start).toFixed(2)}"/>`; start += len; return el; }).join('');
  return `<svg viewBox="0 0 120 120" aria-hidden="true"><circle class="r-bg" cx="60" cy="60" r="${r}" pathLength="100" stroke-dasharray="100 0"/>${circles}</svg><div class="ring-c"><span class="t-num">${used.toFixed(1)}</span><span class="t-meta">/ ${total} ${unit}</span></div>`;
}
export const legendHtml = (rows) => rows.map(([c, l, v]) => `<li><i class="${c}"></i>${esc(l)}<b>${esc(v)}</b></li>`).join('');

/** Applies data-p="0..1" to --p on every progress bar under root (CSSOM, so a strict CSP allows it). */
/** Progress of a folder import (hashing the files can take minutes for a big model). */
export function importBar(p) {
  if (!p) return '';
  const pct = Math.max(0, Math.min(1, p.pct || 0));
  return `<div class="imp-prog"><div class="bar" data-p="${pct.toFixed(3)}" role="progressbar" aria-valuenow="${Math.round(pct * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="${ta('common.import_progress')}"><i></i></div><p class="t-meta">${esc(p.message ? t('store.importing', { message: msgText(p.message) }) : t('common.importing'))}</p></div>`;
}

/** Applies data-p="0..1" to --p on every progress bar under root (CSSOM, so a strict CSP allows it). A bar that was just
 *  redrawn starts from where the last one was, so the fill retargets instead of restarting at zero. */
const lastFill = new Map();
export function applyVars(root) {
  root.querySelectorAll('[data-p]').forEach((b) => {
    if (!b.classList.contains('bar')) { b.style.setProperty('--p', b.dataset.p); return; }
    const key = `${b.closest('[data-view]')?.dataset.view || ''}|${b.getAttribute('aria-label') || ''}|${b.id || ''}`;
    const next = Number(b.dataset.p) || 0;
    const prev = lastFill.get(key);
    lastFill.set(key, next);
    if (prev == null || prev === next || next < prev) { b.style.setProperty('--p', b.dataset.p); return; }
    b.style.transition = 'none';
    b.style.setProperty('--p', String(prev));
    void b.offsetWidth; // commit the starting fill before the transition comes back
    b.style.transition = '';
    b.style.setProperty('--p', b.dataset.p);
  });
}

/* ---------- big actions ---------- */
/** Decimal GB with the exact byte count, the way the Hub and the disk list count (not GiB). */
export const bytesExact = (n) => `${(n / 1e9).toFixed(2)} ${t('common.gb_bytes', { US: groupNum(Number(n)) })}`;
export const gbOf = (n) => (n / 1e9).toFixed(2);

/**
 * The confirm step for a big action. `c` is the plan's `confirm` block: exact bytes to download and to write, the target
 * disk and how much is free on it. Resolves true only on the explicit button; Esc, the backdrop and Cancel resolve false.
 */
export function confirmBig(c, { diskRows, title = lz('common.this_is_a_big_action'), intro = '', ok = lz('common.confirm_and_start') } = {}) {
  const dlg = $('#dlg-big');
  const after = c.free_bytes != null ? c.free_bytes - (c.download_bytes || 0) - (c.write_bytes || 0) : null;
  $('#db-t').textContent = title;
  $('#db-intro').textContent = intro || t('common.check_the_sizes_and_locations');
  const rows = [];
  if (c.download_bytes > 0) rows.push([t('common.to_download'), bytesExact(c.download_bytes)]);
  if (c.write_bytes > 0) rows.push([t('common.to_write_converted_files'), bytesExact(c.write_bytes)]);
  rows.push([t('common.location'), t('common.drive', { target_disk: driveLetter(c.target_disk), target_path: c.target_path })]);
  if (diskRows) rows.push(...diskRows);
  else {
    rows.push([t('common.free_space_on_drive', { target_disk: driveLetter(c.target_disk) }), c.free_bytes != null ? bytesExact(c.free_bytes) : t('common.cant_read')]);
    if (after != null) rows.push([t('common.free_after_finishing_approx'), after > 0 ? bytesExact(after) : t('common.not_enough_to_finish')]);
  }
  if (c.hard_limit) rows.push([t('common.safety_limit'), t('common.stops_automatically_if_exceeded', { hard_limit: bytesExact(c.hard_limit) })]);
  $('#db-kv').innerHTML = rows.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join('');
  $('#db-reasons').innerHTML = (c.reasons || []).map((r) => `<li>${ico('warning', true)}<span>${esc(msgText(r))}</span></li>`).join('');
  $('#db-ok').textContent = ok;
  return new Promise((resolve) => {
    dlg.returnValue = '';
    dlg.addEventListener('close', () => resolve(dlg.returnValue === 'ok'), { once: true });
    openDlg(dlg);
    $('#db-cancel').focus();
  });
}

/** A simple message dialog. `buttons`: [{ label, action?, primary? }] (data-action names), plus a close button. */
export function infoDialog({ title, body, buttons = [] }) {
  const dlg = $('#dlg-info');
  $('#di-t').textContent = title;
  $('#di-body').innerHTML = body;
  $('#di-foot').innerHTML = `<button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-info">${t('common.close')}</button>${buttons.map((b) => `<button class="btn ${b.primary ? 'btn-primary' : 'btn-outline'}" data-action="${esc(b.action)}">${esc(b.label)}</button>`).join('')}`;
  openDlg(dlg);
}

/* Badges: only all-Latin tags (READY, BETA, CAS) keep the tracked uppercase style.
   Han characters or digits get the .plain class (normal case, 0.3px tracking). */
export function autoPlainBadges(rootEl = document.body) {
  const TAG = /^[A-Za-z .\-\/_]+$/;
  const mark = (b) => { const s = b.textContent.trim(); if (s) b.classList.toggle('plain', isEn() || !TAG.test(s)); };
  const scan = (n) => {
    if (n.nodeType === 3) n = n.parentElement;
    if (!n || n.nodeType !== 1) return;
    const own = n.closest('.badge');
    if (own) mark(own);
    n.querySelectorAll?.('.badge').forEach(mark);
  };
  scan(rootEl);
  new MutationObserver((list) => {
    for (const m of list) { if (m.type === 'characterData') scan(m.target); else { scan(m.target); m.addedNodes.forEach(scan); } }
  }).observe(rootEl, { childList: true, characterData: true, subtree: true });
}

/** A yes/no dialog. `body` is HTML built by the caller (escape what you insert). Resolves true only on the explicit button; Esc, the backdrop and Cancel resolve false. */
export function confirmDialog({ title, body, ok = lz('common.confirm'), cancel = lz('common.cancel'), danger = false }) {
  const dlg = $('#dlg-confirm');
  $('#dc-t').textContent = title;
  $('#dc-body').innerHTML = body;
  const okb = $('#dc-ok');
  okb.textContent = ok;
  okb.className = `btn ${danger ? 'btn-danger' : 'btn-primary'}`;
  $('#dc-cancel').textContent = cancel;
  return new Promise((resolve) => {
    dlg.returnValue = '';
    okb.onclick = () => closeDlg(dlg, 'ok');
    dlg.addEventListener('close', () => resolve(dlg.returnValue === 'ok'), { once: true });
    openDlg(dlg);
    $('#dc-cancel').focus();
  });
}

/** Tool-tip free number formats for the monitor (tabular figures come from CSS). */
export const fmtMs = (ms) => (ms == null ? '—' : ms < 1000 ? t('common.ms', { ms: Math.round(ms) }) : ms < 60000 ? `${(ms / 1000).toFixed(ms < 10000 ? 2 : 1)} ${t('common.s_2')}` : t('common.min_s', { ms: Math.floor(ms / 60000), ms2: Math.round((ms % 60000) / 1000) }));
export const fmtTps = (v) => (v == null ? '—' : v >= 100 ? v.toFixed(0) : v.toFixed(1));
/* ---------- import candidates (issue #39) ---------- */

/** The models a scanned folder holds, one row each: its manifest id, file count, size and format or family. Every row
 *  carries its tick (`data-imp` = the candidate id); the screen keeps the selection and sends it with the import.
 *  `warningText(candidate, warning)` lets a call site word a warning in its own context; by default every warning
 *  keeps `msgText(warning)` so shared/future callers retain the existing wording. `readOnly` renders the ticks as
 *  disabled checkboxes for a successful receipt, while the default keeps the ordinary selectable preview rows. */
export function candidateRows(cands, selected, warningText = (_candidate, warning) => msgText(warning), { readOnly = false } = {}) {
  return cands.map((c) => {
    const kind = c.companion_only ? t('models.shared_role_vision') : c.family ? `${t(`models.kind_${c.format}`)} · ${c.family}` : t(`models.kind_${c.format}`);
    // What a native Strata package still lacks (issues #75 and #94): the import is allowed, and the warning names the files
    // and the folder they belong in, so it is shown on the candidate itself unless the call site words it differently.
    const warns = (c.warnings || []).map((w) => `<span class="t-meta">${ico('warning', true)}${esc(warningText(c, w))}</span>`).join('');
    const checked = selected.includes(c.id) ? ' checked' : '';
    const locked = readOnly ? ' disabled' : '';
    return `<li class="imp-cand"><label class="check"><input type="checkbox" data-imp="${esc(c.id)}"${checked}${locked}>
      <span class="grow"><span class="t-item mono">${esc(c.id)}</span><span class="t-meta">${th('models.candidate_meta', { files: raw(c.file_count), size: raw(fmtGb(c.size_gb)), kind })}</span>${warns}</span></label></li>`;
  }).join('');
}

/** Select all or none, with the ticks animating on the checkboxes that are already on screen (no redraw). */
export function setCandidateTicks(root, selected) {
  $$('.imp-cands input[data-imp]', root).forEach((i) => { i.checked = selected.includes(i.dataset.imp); });
}
