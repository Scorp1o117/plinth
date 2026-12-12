// Motion: the parts CSS cannot do alone. Durations, easings and distances are read from the tokens in
// vendor/tokens.css (generated from design/tokens/tokens.json) — no component writes its own timing here.
// Everything is retargetable: a second trigger moves the element from where it is now, never from the start.
const $ = (s, r = document) => r.querySelector(s);

/** The user asked for less movement: helpers change state without travel, the CSS keeps short fades. */
export const reduceMotion = () => !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);

/** A token value (read at call time, so a token change is picked up on the next call). */
const tok = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
/** Milliseconds from a duration token. */
export const ms = (name) => parseFloat(tok(name)) || 0;
/** Pixels from a distance token. */
export const px = (name) => parseFloat(tok(name)) || 0;
/** A number from a token (scale, opacity). */
export const num = (name) => parseFloat(tok(name)) || 0;
/** A raw token value (an easing or a curve), for a style that needs it as a string. */
export const curve = (name) => tok(name);

// Nothing is left filled in: a finished entrance rests on the element's own style, so nothing lingers in
// document.getAnimations() for a proof that waits for the motion to settle.
const WAAPI = {};

/* ---------- entrance, once ---------- */
// Every element that gets the `enter` class animates once. The set remembers what was on screen, so a re-rendered
// list (a filter change, a state change) does not replay the entrance of what was already there.
const seen = new WeakSet();
export function enterOnce(root, selector = '.msg, .ll, .log p') {
  if (!root) return;
  for (const el of root.querySelectorAll(selector)) {
    if (seen.has(el)) continue;
    seen.add(el);
    el.classList.add('enter');
    el.addEventListener('animationend', () => el.classList.remove('enter'), { once: true });
  }
}

export function redrawKeepFocus(root, redraw) {
  const active = document.activeElement;
  const id = active?.id;
  const inside = !!(id && root?.contains?.(active));
  const selection = inside && typeof active.selectionStart === 'number' ? [active.selectionStart, active.selectionEnd] : null;
  redraw();
  if (!inside) return null;
  const next = [...root.querySelectorAll('[id]')].find((n) => n.id === id);
  if (!next) return null;
  next.focus({ preventScroll: true });
  if (selection && typeof next.setSelectionRange === 'function') {
    try { next.setSelectionRange(selection[0], selection[1]); } catch {}
  }
  return next;
}

/* ---------- FLIP for keyed lists ---------- */
/**
 * Runs `mutate` (which replaces a list's markup) and makes the surviving rows travel from where they were to where they
 * are now. Rows that arrive are faded in; rows that left are gone (a filter is a destination, not a journey). The path
 * bows instead of running straight: x leads, then y catches up, so a reorder reads as a swoop rather than a slide.
 */
export function flip(root, selector, keyAttr, mutate) {
  const before = new Map();
  if (root && !reduceMotion()) {
    for (const el of root.querySelectorAll(selector)) {
      const k = el.getAttribute(keyAttr);
      if (k) before.set(k, el.getBoundingClientRect());
    }
  }
  redrawKeepFocus(root, mutate);
  if (!root || !before.size || reduceMotion()) return;
  const enter = curve('--motion-ease-enter'), move = curve('--motion-ease-move'), dur = ms('--motion-base');
  for (const el of root.querySelectorAll(selector)) {
    const k = el.getAttribute(keyAttr);
    if (!k || !el.animate) continue;
    const b = before.get(k), a = el.getBoundingClientRect();
    if (!b) {
      el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms('--motion-short'), easing: enter });
      continue;
    }
    const dx = b.left - a.left, dy = b.top - a.top;
    if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5) continue;
    if (Math.abs(dx) > 600 || Math.abs(dy) > 600) continue; // a different place on the page, not a reorder
    el.animate([
      { transform: `translate3d(${dx}px, ${dy}px, 0)` },
      { transform: `translate3d(${dx * 0.34}px, ${dy * 0.72}px, 0)`, offset: 0.55 },
      { transform: 'none' },
    ], { duration: dur, easing: move });
  }
}

/* ---------- screens ---------- */
// Only the scrollport participates. The live rail remains clickable, and no copies of inputs,
// ids or dialogs are inserted into the DOM. Older WebViews use the same atomic commit and slide.
let transition;
export function swapView(first, commit, wholeWindow = false) {
  transition?.skipTransition();
  if (first || reduceMotion() || !document.startViewTransition || document.hidden) return commit();
  const root = document.documentElement;
  root.classList.toggle('panel-transition', !wholeWindow);
  let next;
  try { next = document.startViewTransition(commit); }
  catch { root.classList.remove('panel-transition'); return commit(); }
  transition = next;
  next.ready.catch(() => {}); // a newer navigation may skip the capture
  const clear = () => {
    if (transition !== next) return;
    transition = null;
    root.classList.remove('panel-transition');
  };
  next.finished.then(clear, clear);
  return next.updateCallbackDone;
}

let viewAnim;
export function viewPosition() {
  const prior = viewAnim?.effect?.target;
  const moving = prior && viewAnim.playState === 'running';
  return moving ? getComputedStyle(prior).transform : 'none';
}
export function slideView(el, dir, tab, start) {
  viewAnim?.cancel();
  viewAnim = null;
  if (!el?.animate || (!dir && !tab) || reduceMotion()) return;
  const x = dir * px('--motion-shift-lg');
  const y = tab ? px('--motion-shift-sm') : 0;
  const offset = tab ? `translate3d(0, ${y}px, 0)` : `translate3d(${x}px, 0, 0)`;
  viewAnim = el.animate([
    { transform: start && start !== 'none' ? start : offset },
    { transform: 'none' },
  ], { duration: ms(tab ? '--motion-short' : '--motion-base'), easing: curve('--motion-ease-standard') });
}

/* ---------- the rail ---------- */
/** The selection indicator glides between rail items (FLIP: measured, never animated through `top`). */
export function glideRail(animate = true) {
  const rail = $('.rail');
  if (!rail) return;
  let ind = rail.querySelector(':scope > .rail-ind');
  if (!ind) { ind = document.createElement('span'); ind.className = 'rail-ind'; ind.setAttribute('aria-hidden', 'true'); rail.append(ind); }
  const cur = rail.querySelector('.rail-item[aria-current="page"]');
  if (!cur) { ind.dataset.on = 'false'; return; }
  const r = rail.getBoundingClientRect(), b = cur.getBoundingClientRect();
  const h = b.height;
  ind.style.height = `${h}px`;
  if (!animate || reduceMotion()) {
    const was = ind.style.transition;
    ind.style.transition = 'none';
    ind.style.transform = `translate3d(0, ${b.top - r.top + rail.scrollTop}px, 0)`;
    void ind.offsetWidth; // commit the jump before transitions come back
    ind.style.transition = was;
  } else ind.style.transform = `translate3d(0, ${b.top - r.top + rail.scrollTop}px, 0)`;
  ind.dataset.on = 'true';
}

/* ---------- segmented controls ---------- */
/** One pill behind the labels; it glides to the chosen one instead of a background appearing under it.
 *  Only a change of selection travels. A first placement (a re-rendered panel) and a layout-only sync (resize,
 *  a language change) put the pill where it belongs at once, so a redraw never replays motion on the labels. */
function syncSeg(seg) {
  if (!seg) return;
  let pill = seg.querySelector(':scope > .seg-pill');
  const fresh = !pill;
  if (!pill) {
    pill = document.createElement('i'); // an <i>, not a <span>: .seg span is the label's own look
    pill.className = 'seg-pill';
    pill.setAttribute('aria-hidden', 'true');
    seg.prepend(pill);
  }
  const input = seg.querySelector('input:checked');
  const label = input?.closest('label');
  const box = seg.getBoundingClientRect();
  if (!label || !box.width) { pill.dataset.on = 'false'; return; }
  const lb = label.getBoundingClientRect();
  const full = seg.clientWidth;
  const key = input.value || input.id || '';
  // The key is what the seg last drew. Only a different one is a selection the pill should glide to.
  const transform = `translate3d(${lb.left - box.left}px, ${lb.top - box.top}px, 0) scale(${lb.width / full}, ${lb.height / Math.max(1, seg.clientHeight)})`;
  // A concurrent stream or a second sync must not finish an in-flight glide.
  if (!fresh && seg.dataset.segOn === key && pill.dataset.on === 'true' && pill.dataset.placement === transform && pill.style.width === `${full}px`) return;
  pill.dataset.placement = transform;
  const travel = !fresh && seg.dataset.segOn != null && seg.dataset.segOn !== key;
  pill.style.width = `${full}px`;
  pill.style.transform = transform;
  if (travel) pill.dataset.on = 'true';
  else {
    // No travel: commit the position and the presence with transitions off, so nothing fades or slides in.
    const was = pill.style.transition;
    pill.style.transition = 'none';
    pill.dataset.on = 'true';
    void pill.offsetWidth;
    pill.style.transition = was;
  }
  seg.dataset.segOn = key;
}
export const syncSegs = (root = document) => root.querySelectorAll?.('.seg').forEach(syncSeg);

/* A panel re-renders its markup (innerHTML): the first segmented control that appears gets its pill here, and the pill
   is kept in place while the labels move (resize, language, wrapped rows). */
let segQueued = false;
const queueSegs = () => {
  if (segQueued) return;
  segQueued = true;
  requestAnimationFrame(() => { segQueued = false; syncSegs(); });
};
if (typeof MutationObserver === 'function') {
  new MutationObserver((list) => {
    for (const m of list) {
      for (const n of m.addedNodes) {
        if (n.nodeType !== 1 || n.matches('.seg-pill')) continue;
        if (n.closest('.seg') || n.querySelector('.seg')) { queueSegs(); return; }
      }
    }
  }).observe(document.documentElement, { childList: true, subtree: true });
}
window.addEventListener('resize', queueSegs, { passive: true });
document.addEventListener('change', (e) => { if (e.target.closest?.('.seg')) queueSegs(); }, true);

// Settings saves can replace the whole form before the first frame of a switch or pill glide.
// Hand the old visual position to the replacement without changing its value or dispatching input.
export function followControl(input, save) {
  const panel = input.closest('[data-view]');
  const seg = input.closest('.seg');
  const track = input.closest('.switch')?.querySelector('.track');
  const old = seg?.querySelector('.seg-pill') || track;
  if (!panel || !old || (!input.name && !input.dataset.s && !input.id)) return save();
  const focused = document.activeElement === input;
  const start = getComputedStyle(old, track ? '::after' : null).transform;
  const then = performance.now();
  return Promise.resolve(save()).then(() => {
    if (input.isConnected || panel.hidden) return;
    const next = [...panel.querySelectorAll('.seg input, .switch input')].find(n =>
      input.id ? n.id === input.id : input.name ? n.name === input.name && n.value === input.value : n.dataset.s === input.dataset.s);
    if (!next || next.checked !== input.checked) return;
    if (focused && document.activeElement === document.body) next.focus({ preventScroll: true });
    if (reduceMotion()) return;
    const duration = ms('--motion-base') - (performance.now() - then);
    if (duration <= 0) return;
    const group = next.closest('.seg');
    if (group) syncSeg(group);
    const part = group?.querySelector('.seg-pill') || next.closest('.switch')?.querySelector('.track');
    if (!part?.animate) return;
    const end = getComputedStyle(part, track ? '::after' : null).transform;
    if (start === end) return;
    const options = { duration, easing: curve('--motion-ease-standard') };
    if (track) {
      if (!window.KeyframeEffect || !('pseudoElement' in KeyframeEffect.prototype)) return;
      options.pseudoElement = '::after';
    }
    part.animate([{ transform: start }, { transform: end }], options);
  });
}

/* ---------- dialogs ---------- */
const closing = new WeakMap();
const focusBack = new WeakMap();
/** Remembers what opened a modal dialog, so Esc or a close can return focus there instead of dropping it on <body>. */
export function rememberDialogFocus(el) {
  if (el && !focusBack.has(el)) focusBack.set(el, document.activeElement);
}
function restoreDialogFocus(el) {
  const back = focusBack.get(el);
  focusBack.delete(el);
  if (back?.isConnected && typeof back.focus === 'function') back.focus({ preventScroll: true });
}
/** A surface that covers most of the window travels down; a small one settles in place. */
const moving = (el) => el.getBoundingClientRect().height > window.innerHeight * 0.8;
/** Closes a dialog on the path it opened from; the state change still happens at once, only the surface travels.
 *  The close is unconditional (issue #78): the travelling animation is only dressing, so it is capped by a deadline
 *  and a rejected `finished` still closes. Nothing may leave a modal dialog open with its backdrop up and its content
 *  gone — that grey, stuck window is exactly what an animation that never settles used to leave (an interrupted exit,
 *  a Web Animations promise rejected by a cancel, a document the compositor stopped painting). */
export function closeDlg(el, value) {
  if (!el || !el.open) { if (el?.close) el.close(value); restoreDialogFocus(el); return; }
  cancelClose(el);
  if (reduceMotion() || !el.animate) { el.close(value); restoreDialogFocus(el); return; }
  // the exit continues from wherever the dialog is right now (it may still be arriving)
  const cs = getComputedStyle(el);
  const move = moving(el) ? `translateY(${px('--motion-shift-lg')}px)` : `scale(${num('--motion-scale-in')}) translateY(${px('--motion-shift-sm')}px)`;
  const anim = el.animate([
    { opacity: cs.opacity, transform: cs.transform === 'none' ? 'none' : cs.transform },
    { opacity: 0, transform: move },
  ], { duration: ms('--motion-fast'), easing: curve('--motion-ease-exit') });
  closing.set(el, anim);
  let settled = false;
  const finish = () => {
    // A dismissal superseded by a reopen (cancelClose ran) must not close the dialog that took its place.
    if (settled || closing.get(el) !== anim) return; settled = true;
    closing.delete(el);
    if (el.open) el.close(value);
    restoreDialogFocus(el);
    // Nothing of the exit may outlive the close: the next open starts from the resting style (issue #104).
    clearDialogMotion(el);
  };
  // A cancelled or rejected animation, and the deadline below, all end the same way: closed. The deadline is a little
  // longer than the exit itself, so it only ever fires when the animation did not (hidden window, no compositor frame).
  // No fill: the exit ends at opacity 0 for its own duration, and a reopen that supersedes the dismissal must find
  // nothing left behind — a `forwards` fill would keep the reopened dialog invisible under its backdrop (issue #104).
  anim.finished.then(finish, finish).catch(() => {});
  setTimeout(finish, ms('--motion-fast') + 150);
}
/** A dialog that is opening again must not be closed by the animation of the last dismissal. */
export function cancelClose(el) {
  const a = closing.get(el);
  if (!a) return;
  closing.delete(el);
  a.cancel();
}
/** Drops every animation a dialog still carries (open or closed) so nothing can hold it at opacity 0: the CSS
 *  entrance's end state and a superseded exit alike (issue #104). Called on open (see util.js openDlg) and after
 *  a close settles. The dialog's own style is the resting state, so cancelling returns it there at once. */
export function clearDialogMotion(el) {
  if (!el?.getAnimations) return;
  for (const a of el.getAnimations()) a.cancel();
}

/* ---------- numbers ---------- */
const tweens = new WeakMap();
const NUM = /^(\D*?)(-?\d[\d.,]*?)(\D*)$/;
/** Splits "3.42 GB" into prefix, number and suffix; null when the text holds no number. */
function parts(text) {
  const m = NUM.exec(String(text ?? ''));
  if (!m) return null;
  const raw = m[2].replace(/,/g, '');
  const v = Number(raw);
  if (!Number.isFinite(v)) return null;
  const dec = raw.includes('.') ? raw.split('.')[1].length : 0;
  return { pre: m[1], post: m[3], v, dec };
}
/**
 * Moves a number from what is on screen to the new value, monotonically (a value channel never overshoots) and ending
 * exactly on the new text. Unchanged text, different units or a non-number change at once.
 */
export function tweenText(el, next) {
  if (!el) return;
  next = String(next);
  if (el.dataset.mv === next) return;
  el.dataset.mv = next;
  const run = tweens.get(el);
  if (run) { cancelAnimationFrame(run); tweens.delete(el); }
  if (el.textContent === next) return;
  const a = parts(el.textContent), b = parts(next);
  if (reduceMotion() || !a || !b || a.pre !== b.pre || a.post !== b.post) { el.textContent = next; return; }
  const from = a.v, dur = ms('--motion-slow');
  // The clock starts on the first frame: a requestAnimationFrame timestamp can be earlier than the moment the tween was
  // asked for, and a negative progress would throw the value the wrong way (a number must only move toward its target).
  let t0 = null;
  const tick = (now) => {
    if (t0 == null) t0 = now;
    const p = Math.min(1, Math.max(0, (now - t0) / dur));
    const e = 1 - (1 - p) ** 3; // ease-out on the way to the value, never past it
    if (p >= 1) { el.textContent = next; tweens.delete(el); return; }
    const shown = `${b.pre}${(from + (b.v - from) * e).toFixed(b.dec)}${b.post}`;
    if (shown !== el.textContent) el.textContent = shown; // a frame that would draw the same text is not written
    tweens.set(el, requestAnimationFrame(tick));
  };
  tweens.set(el, requestAnimationFrame(tick));
}

/* ---------- swaps ---------- */
/** A surface whose content was replaced: it lands (opacity only — a chart is read, so it does not travel). */
export function fadeIn(el) {
  if (!el?.animate || reduceMotion() || el.dataset.chartShown) return;
  el.dataset.chartShown = 'true';
  el.animate([{ opacity: num('--motion-hover-opacity') }, { opacity: 1 }], { duration: ms('--motion-fast'), easing: curve('--motion-ease-enter'), ...WAAPI });
}

/** A value or a badge the app replaced: it lands instead of blinking into place. */
export function swapIn(el, from = null) {
  if (!el?.animate || reduceMotion()) return;
  const y = from === 'above' ? -px('--motion-shift-xs') : px('--motion-shift-xs');
  el.animate([
    { opacity: 0, transform: `translateY(${y}px)` },
    { opacity: 1, transform: 'none' },
  ], { duration: ms('--motion-short'), easing: curve('--motion-ease-enter'), ...WAAPI });
}
