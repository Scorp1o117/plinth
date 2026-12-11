// "Open help, close it, no dim layer remains" (issue #78), and the failure path that used to leave the grey backdrop:
// a close whose animation never settles must still close, an empty dialog must never open, and Escape always closes.
// The #104 half: a dialog reopened after a close must not keep the exit animation's end state (the old
// `fill: forwards` held it at opacity 0 under its backdrop), and `clearDialogMotion` drops whatever an
// entrance or a superseded exit left behind so the resting style is what shows.
//
// The real close/open code runs in Node against a fake dialog element (the same shape the browser gives: open,
// showModal, close, animate). The two modules under test import each other and the i18n/routes helpers, so they are
// loaded from a temp folder with their relative imports intact (Node resolves the real files; only the browser
// globals are stubbed). Run: node --test tools/test-dialog-close.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');

// --- the browser surface motion.js/util.js touch at import and at call -------------------------
const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: false });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { timers.push({ fn, ms }); return timers.length; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.document = {
  documentElement: { lang: 'zh-CN', style: { setProperty() {} } },
  addEventListener: () => {},
  querySelector: () => null,
  querySelectorAll: () => [],
  createElement: () => ({ style: {} }),
};
const TOKENS = { '--motion-fast': '120ms', '--motion-shift-sm': '6px', '--motion-shift-lg': '24px', '--motion-scale-in': '0.97' };
globalThis.getComputedStyle = (el) => (el === document.documentElement
  ? { getPropertyValue: (n) => TOKENS[n] || '' }
  : { opacity: '1', transform: 'none' });
globalThis.HTMLDialogElement = class {};

// --- load the real modules from a temp copy (relative imports intact) --------------------------
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-dlg-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js']) writeFileSync(path.join(dir, f), readFileSync(path.join(ui, 'js', f), 'utf8'));
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const motion = await import(new URL('file:///' + path.join(dir, 'motion.js').replace(/\\/g, '/')));
const util = await import(new URL('file:///' + path.join(dir, 'util.js').replace(/\\/g, '/')));

// --- a fake dialog in the browser's shape -------------------------------------------------------
function fakeAnim(mode) {
  let resolveP, rejectP;
  const finished = new Promise((res, rej) => { resolveP = res; rejectP = rej; });
  if (mode === 'resolve') queueMicrotask(() => resolveP());
  if (mode === 'reject') queueMicrotask(() => rejectP(new Error('cancelled')));
  return { finished, cancel() { rejectP(new Error('cancelled')); } };
}
function fakeDialog({ text = 'hello', animMode = 'resolve', failShow = false } = {}) {
  const d = {
    open: false,
    textContent: text,
    returnValue: '',
    closes: 0,
    shows: 0,
    anims: [],
    getBoundingClientRect: () => ({ height: 120 }),
    animate: (frames, opts) => { const a = fakeAnim(animMode); a.frames = frames; a.opts = opts; a.cancelled = false; const orig = a.cancel.bind(a); a.cancel = () => { a.cancelled = true; orig(); }; d.anims.push(a); return a; },
    getAnimations: () => d.anims.slice(),
    showModal() { if (failShow) throw new Error('already open'); d.open = true; d.shows += 1; },
    close(v) { d.open = false; d.closes += 1; if (v !== undefined) d.returnValue = v; },
  };
  return d;
}

const tick = async () => { await Promise.resolve(); await Promise.resolve(); };
const fireTimers = () => { for (const t of timers.splice(0)) t.fn(); };
const noDimLeft = (d, msg = 'the dialog (and its modal backdrop) must be gone') => assert.equal(d.open, false, msg);

test('open help, close it: no dim layer remains', async () => {
  const d = fakeDialog({ text: 'VRAM: the memory on your graphics card' });
  util.openDlg(d);
  assert.equal(d.open, true, 'the help dialog opened with its content');
  motion.closeDlg(d);
  await tick();
  noDimLeft(d);
});

test('a close whose exit animation rejects or never settles still closes (the grey-window path)', async () => {
  for (const mode of ['reject', 'never']) {
    const d = fakeDialog({ text: 'terms', animMode: mode });
    d.showModal();
    motion.closeDlg(d);
    await tick();       // a rejected `finished` lands here
    fireTimers();       // the deadline caps a never-settling animation
    await tick();
    noDimLeft(d, `${mode}: must be closed`);
  }
});

test('a dialog reopened mid-close is not closed by its last dismissal', async () => {
  const d = fakeDialog({ text: 'terms', animMode: 'never' });
  d.showModal();
  motion.closeDlg(d);   // travelling away…
  util.openDlg(d);      // …asked back at once (openDlg early-returns while open; cancelClose in closeDlg already ran)
  fireTimers();
  await tick();
  assert.equal(d.open, true, 'still open — the pending dismissal was superseded, not left to fire');
});

test('no dialog without content: an empty dialog never opens', () => {
  for (const text of ['', '   ', ' \n ']) {
    const d = fakeDialog({ text });
    util.openDlg(d);
    assert.equal(d.shows, 0, 'showModal must not be called for empty content');
    noDimLeft(d);
  }
  util.openDlg(null);
  util.openDlg(undefined);
});

test('a showModal that throws leaves nothing open', () => {
  const d = fakeDialog({ text: 'terms', failShow: true });
  util.openDlg(d);
  noDimLeft(d);
});

test('the exit animation carries no fill, so a reopen cannot inherit its invisible end state (issue #104)', async () => {
  const d = fakeDialog({ text: 'terms', animMode: 'resolve' });
  d.showModal();
  motion.closeDlg(d);
  const exit = d.anims[d.anims.length - 1];
  assert.equal(exit.opts.fill, undefined, 'a forwards fill would hold the reopened dialog at opacity 0');
  assert.equal(exit.frames[exit.frames.length - 1].opacity, 0, 'the exit still travels to transparent');
  await tick();
  noDimLeft(d);
});

test('a dialog reopened after a close has its leftover animations dropped, and reopens visibly (issue #104)', async () => {
  const d = fakeDialog({ text: 'terms', animMode: 'resolve' });
  d.showModal();
  motion.closeDlg(d);
  await tick();
  noDimLeft(d);
  const exit = d.anims[d.anims.length - 1];
  assert.equal(exit.cancelled, true, 'the settled exit is cancelled so its end state cannot linger');
  // a leftover entrance-style animation, as the CSS entrance leaves behind while paused
  const stale = fakeAnim('never');
  let staleCancelled = false;
  stale.cancel = () => { staleCancelled = true; };
  d.anims.push(stale);
  util.openDlg(d);
  assert.equal(d.open, true, 'reopened with its content');
  assert.equal(staleCancelled, true, 'openDlg drops the animations that could hold it invisible');
});

test('reopening an already-open dialog with fresh content keeps it open and visible (issue #104)', async () => {
  const d = fakeDialog({ text: 'first card', animMode: 'never' });
  d.showModal();
  motion.closeDlg(d);            // travelling away, never settles on its own
  d.textContent = 'second card'; // the caller refills before reopening (model-detail does)
  util.openDlg(d);
  assert.equal(d.open, true, 'still open with the new content');
  assert.equal(d.textContent, 'second card');
  fireTimers();
  await tick();
  assert.equal(d.open, true, 'the superseded dismissal deadline cannot close the reopen');
  const exit = d.anims[d.anims.length - 1];
  assert.equal(exit.cancelled, true, 'the superseded exit was cancelled');
});

test('closing a dialog returns focus to the control that opened it', async () => {
  const opener = { isConnected: true, focus(arg) { this.focused = (this.focused || 0) + 1; this.arg = arg; } };
  document.activeElement = opener;
  const d = fakeDialog({ text: 'terms', animMode: 'resolve' });
  util.openDlg(d);
  document.activeElement = { isConnected: true, focus() {} }; // the modal's own cancel button, in a browser
  motion.closeDlg(d);
  await tick();
  noDimLeft(d);
  assert.equal(opener.focused, 1, 'focus did not drop back to <body>');
  assert.deepEqual(opener.arg, { preventScroll: true }, 'the restore does not scroll the page behind the dialog');
});

test('a dismissal superseded by a reopen keeps the original focus return for the final close', async () => {
  const opener = { isConnected: true, focus() { this.focused = (this.focused || 0) + 1; } };
  document.activeElement = opener;
  const d = fakeDialog({ text: 'terms', animMode: 'never' });
  util.openDlg(d);
  motion.closeDlg(d);
  util.openDlg(d); // reopened before the first exit settled: the original opener is still the right return point
  motion.closeDlg(d);
  fireTimers();
  await tick();
  noDimLeft(d);
  assert.equal(opener.focused, 1, 'the final close restored the opener once, not zero times or twice');
});

test('redrawKeepFocus restores the same control by id, without scrolling, and keeps its text selection', () => {
  const before = { id: 'q', selectionStart: 2, selectionEnd: 5 };
  const after = {
    id: 'q',
    focus(arg) { this.focused = (this.focused || 0) + 1; this.arg = arg; },
    setSelectionRange(a, b) { this.selection = [a, b]; },
  };
  const root = { contains: (n) => n === before, querySelectorAll: (sel) => sel === '[id]' ? [after] : [] };
  document.activeElement = before;
  let redrawn = false;
  util.redrawKeepFocus(root, () => { redrawn = true; });
  assert.equal(redrawn, true);
  assert.equal(after.focused, 1, 'the replacement control receives focus');
  assert.deepEqual(after.arg, { preventScroll: true });
  assert.deepEqual(after.selection, [2, 5], 'the caret/selection survives the redraw');
  document.activeElement = null;
});

test('redrawKeepFocus leaves focus alone when the active control is outside the redrawn root', () => {
  const outside = { id: 'q', focus() { this.focused = (this.focused || 0) + 1; } };
  const root = { contains: () => false, querySelectorAll: () => [outside] };
  document.activeElement = outside;
  util.redrawKeepFocus(root, () => {});
  assert.equal(outside.focused, undefined, 'an outside control is not refocused or stolen');
  document.activeElement = null;
});
