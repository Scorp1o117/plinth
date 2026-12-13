// The number boxes a person types into (the conversation cache, the threads, the reserved video memory ...): what is
// being typed is a draft, and the screen must not redraw, re-estimate or ask the engine anything for a draft.
//
// The 0.1.8 report on the prepare page said it plainly: typing 1024 into the conversation cache redrew the page on every
// digit. A redraw replaces the box, so the caret went back to the start and the digits landed in reverse (1024 was
// saved as 4201), a fit was asked for every half-typed number, and a redraw that landed between a pointer press and its
// click swallowed the click. The rules are here so both parameter screens share one answer:
//
//   * a draft is the text in the box: nothing is written to the screen's values, no redraw, no resource check;
//   * the draft commits once — when the box is left (blur), on Enter, or when an action (Save, Start, Copy, a profile)
//     asks for the values — and it commits the last legal value: digits (spaces and commas between them are nothing),
//     `auto` where the engine takes that word, and an empty box is Plinth's default;
//   * text that is none of those is not committed at all: the box goes back to the last legal value it had;
//   * a redraw never lands while a pointer is down: the button under the pointer would be replaced and its click lost.
//
// The context length is not here: it has its own two controls and its own rules (js/ctxlen.js), and the slider commits
// on every move exactly as it did.

/** The attribute a box carries while its text is an uncommitted draft, and the token of the model it belongs to. */
const DRAFT = 'draft';

/**
 * A box a person types a number into: an `input` that carries a `data-p` and is a number box or a text box asking for
 * digits. A slider, a switch, a menu, the context field and the extra arguments are not one of these — each already
 * has its own rule.
 */
export function isTypedNumber(el) {
  if (!el || el.tagName !== 'INPUT' || !el.dataset || !el.dataset.p) return false;
  if (el.id === 'ctx-num' || el.id === 'p-extra_args') return false;
  if (el.type === 'number') return true;
  return el.type === 'text' && el.inputMode === 'numeric';
}

/**
 * The text of a draft as a value the screen can keep, by the rule the save itself uses (`tuningOf`): digits, the word
 * `auto` for the conversation cache, and an empty box is Plinth's default (`''`, never 0). `{ ok: false }` for anything
 * else — the caller keeps the value it had.
 */
export function parseDraft(text, key) {
  const raw = String(text ?? '').trim();
  if (raw === '') return { ok: true, value: '' };
  if (key === 'conversation_cache_mib' && raw.toLowerCase() === 'auto') return { ok: true, value: 'auto' };
  const digits = raw.replace(/[\s,]/g, '');
  if (/^\d+$/.test(digits)) return { ok: true, value: Number(digits) };
  return { ok: false, value: null };
}

/** Two values of one field as the same choice (a number and the same digits written as text are one value). */
export function sameValue(a, b) {
  if (a === b) return true;
  if (a === '' || a == null || b === '' || b == null) return false;
  return String(a) === String(b);
}

/** Marks the box as holding an uncommitted draft for the model named by `token`. */
export function markDraft(el, token) {
  if (el) el.dataset[DRAFT] = String(token ?? '');
}

/**
 * Calls `fn(box)` whenever a typed number box loses its focus. The browser's own `change` does not fire when the text
 * was typed back to what it was, so without this a draft would stay behind and the page would keep refusing to redraw
 * for it (a slider moved afterwards would change nothing on screen).
 */
export function watchFocusOut(fn, target = document) {
  if (!target) return;
  target.addEventListener('focusout', (e) => { if (isTypedNumber(e.target)) fn(e.target); }, true);
}

/** True when this box holds a draft that belongs to the model named by `token`. */
export function isDraft(el, token) {
  return !!el && el.dataset?.[DRAFT] !== undefined && el.dataset[DRAFT] === String(token ?? '');
}

/** The box has no draft any more (it committed, or the model changed under it). */
export function clearDraft(el) {
  if (el && el.dataset) delete el.dataset[DRAFT];
}

/** Every box of `root` whose text is still an uncommitted draft of the model named by `token`. */
export function draftsIn(root, token) {
  if (!root) return [];
  return [...root.querySelectorAll(`input[data-${DRAFT}]`)].filter((el) => isDraft(el, token));
}

/** True when `root` holds a draft at all — a redraw must not replace a box someone is typing in. */
export const hasDraft = (root) => !!root?.querySelector(`input[data-${DRAFT}]`);

/* ---------- a redraw never lands between a pointer press and its click ---------- */
let pressed = false;
const held = new Set();
const watched = new WeakSet();

/** Watches the pointer once: while a button is down, a redraw that is due waits for the click to be delivered. */
export function watchPointer(target = document) {
  if (!target || watched.has(target)) return;
  watched.add(target);
  target.addEventListener('pointerdown', () => { pressed = true; }, true);
  const up = () => {
    if (!pressed) return;
    pressed = false;
    // after the click this press belongs to: the click handlers have already run by the time these do
    for (const job of [...held]) { held.delete(job); setTimeout(() => { if (!job.dead) job.fn(); }, 0); }
  };
  target.addEventListener('pointerup', up, true);
  target.addEventListener('pointercancel', up, true);
}

/** Runs `fn` after `ms`, unless a pointer is down — it then runs right after that press's click. Returns a handle. */
export function afterPress(ms, fn) {
  const job = { fn, dead: false, id: null };
  job.id = setTimeout(() => { if (job.dead) return; if (pressed) { held.add(job); return; } fn(); }, ms);
  job.cancel = () => { job.dead = true; clearTimeout(job.id); held.delete(job); };
  return job;
}
