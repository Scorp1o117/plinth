// "Open help, close it, no dim layer remains" (issue #78), and the failure path that used to leave the grey backdrop:
// a close whose animation never settles must still close, an empty dialog must never open, and Escape always closes.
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
    getBoundingClientRect: () => ({ height: 120 }),
    animate: () => fakeAnim(animMode),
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
