// The Help page's "resume the guide" button must follow the guide's progress while the page stays on screen.
//
// Two ways the guide moves under the page, and both are covered here:
//   1. a store event (main.js dispatches `SCREENS[current]?.update?.(what)`; the repaint fallback for screens without an
//      `update` is gone, and help.js had none) — after "Later", after a reset that arrives from the backend, or after a
//      save that lands once the page is already drawn, the button stayed as it was until the user navigated away;
//   2. the guide's own save (`onboarding.save`), which lands with no store event at all: an idle app sends only metrics
//      samples, which main.js answers without touching a screen, so the button stayed wrong for good.
// help.js patches only that one slot, so the search field, the open rows, the focus and the scroll survive; the save
// announces itself with a `guide` event that main.js hands to the Help page alone.
//
// The real ui/js modules run in Node; the panel is a string-backed stand-in that records every write, and the real
// main.js subscription body is lifted out of the source and driven against them.
// Run: node --test tools/test-help-update.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const jsDir = path.join(here, '..', 'ui', 'js');
const mainSrc = readFileSync(path.join(jsDir, 'main.js'), 'utf8');
const onboardingSrc = readFileSync(path.join(jsDir, 'onboarding.js'), 'utf8');
// The UI modules import each other relatively and the checkout has no "type": "module" (the temp-copy loading
// tools/test-chat-race.mjs uses).
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-help-update-'));
cpSync(jsDir, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const imp = (p) => import(new URL(`file:///${path.join(dir, p).replace(/\\/g, '/')}`));

// --- browser surface the modules touch at import / call time -------------------------------------
const fakeEl = (extra = {}) => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, isConnected: true, getClientRects: () => [],
  ...extra,
});

const SLOT = /<span data-role="help-resume" data-on="([^"]*)">([\s\S]*?)<\/span>/;
const resumeButton = { tagName: 'BUTTON', id: 'resume', focus() {} };
const replay = { tagName: 'BUTTON', id: 'replay', focused: 0, focus() { this.focused++; } };
const slot = {
  dataset: { on: '' }, writes: 0, body: '',
  get innerHTML() { return this.body; },
  set innerHTML(v) {
    this.body = v; this.writes++;
    panel.html = panel.html.replace(SLOT, () => `<span data-role="help-resume" data-on="${this.dataset.on}">${v}</span>`);
  },
  contains: (n) => n === resumeButton && slot.body.includes('data-action="resume-onboarding"'),
};
const search = { id: 'help-q', value: '', focused: 0, focus() { this.focused++; }, setSelectionRange() {} };
const panel = {
  html: '', paints: 0, hidden: false, dataset: { view: 'help' },
  get innerHTML() { return this.html; },
  set innerHTML(v) {
    this.html = v; this.paints++;
    const m = SLOT.exec(v);
    slot.dataset.on = m ? m[1] : '';
    slot.body = m ? m[2] : '';
  },
  querySelector: (s) => (s === '[data-role=help-resume]' ? slot : s === '[data-action=open-onboarding]' ? replay : null),
  querySelectorAll: () => [],
};
let panelOnScreen = true;

// the guide's own surfaces (js/onboarding.js)
const dlg = fakeEl({ open: false, innerHTML: '', oncancel: null, showModal() { this.open = true; }, close() { this.open = false; } });
const dock = fakeEl({ hidden: true, innerHTML: '' });
const guideOpen = fakeEl();
const toasts = fakeEl({ matches: () => false, showPopover() {}, hidePopover() {} });
const SELECT = {
  '[data-view=help]': () => (panelOnScreen ? panel : null),
  '#help-q': () => search,
  '#onb': () => dlg,
  '#guide': () => dock,
  '#guide-open': () => guideOpen,
  '#onb-t': () => fakeEl(),
  '#guide-title': () => fakeEl(),
  '[data-view]:not([hidden])': () => (panelOnScreen ? panel : null),
  '#onb [data-step]': () => null,
  'dialog[open]:not(#onb)': () => null,
  '#toasts': () => toasts,
};

globalThis.window = globalThis;
globalThis.location = { hash: '#/help', search: '' };
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} }, dataset: {}, setAttribute() {}, removeAttribute() {} },
  hidden: false,
  activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s in SELECT ? SELECT[s]() : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
};
document.activeElement = document.body;

// --- the Tauri bridge: settings_set can be held open and can fail --------------------------------
const merge = (a, b) => {
  const out = { ...a };
  for (const [k, v] of Object.entries(b || {})) out[k] = v && typeof v === 'object' && !Array.isArray(v) && a?.[k] && typeof a[k] === 'object' ? merge(a[k], v) : v;
  return out;
};
let backend = {};
let hold = null;      // a gate: settings_set waits on it
let failNext = false; // the next settings_set is refused
const patches = [];   // every settings_set patch, in the order the backend saw them
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      if (cmd === 'settings_get') return structuredClone(backend);
      if (cmd === 'settings_set') {
        patches.push(structuredClone(args.req.patch));
        if (hold) await hold();
        if (failNext) { failNext = false; throw new Error('the backend refused the save'); }
        backend = merge(backend, args.req.patch);
        return structuredClone(backend);
      }
      if (cmd === 'network_diagnose') return {}; // no first-run report: nothing else is written
      return {};
    },
  },
  event: { listen: async () => {} },
};

const store = await imp('store.js');
const { S } = store;
const onboarding = await imp('onboarding.js');
const help = await imp('screens/help.js');

// --- the real main.js subscription, lifted out of the source -------------------------------------
const subStart = mainSrc.indexOf('subscribe((what) => {');
const subEnd = mainSrc.indexOf('\n  });', subStart);
assert.ok(subStart > 0 && subEnd > subStart, 'main.js store subscription not found');
const subBody = mainSrc.slice(subStart + 'subscribe((what) => {'.length, subEnd);
const counts = { status: 0, monitor: 0, workspace: 0, guide: 0 };
const seen = []; // every store event the subscription was handed
const fakeWorkspace = { updateStrip() { counts.workspace++; }, update() { counts.workspace++; } };
const env = {
  current: 'help',
  renderStatus: () => { counts.status++; },
  monitor: { update: () => { counts.monitor++; } },
  workspace: fakeWorkspace,
  syncUpdatePanel: () => {},
  composing: () => false,
  chat: { render: () => {} },
  document, S,
  onboarding: { ...onboarding, update: (what) => { counts.guide++; return onboarding.update?.(what); } },
  SCREENS: { help, workspace: fakeWorkspace },
};
const dispatch = new Function('env', `const { renderStatus, monitor, workspace, syncUpdatePanel, composing, chat, document, S, onboarding, SCREENS } = env;
let deferredComposer = null;
return (what) => { const current = env.current; ${subBody}\n };`)(env);
store.subscribe((what) => { seen.push(what); dispatch(what); });

// --- helpers -------------------------------------------------------------------------------------
const hasResume = () => panel.html.includes('data-action="resume-onboarding"');
const outside = () => panel.html.replace(SLOT, '<span data-role="help-resume"></span>');
const want = () => { const o = S.settings.onboarding; return !o?.done && !!(o?.skipped || o?.step || o?.guide); };
const setGuide = (onboardingState) => { S.settings = { theme: 'system', ui_language: 'system', onboarding: onboardingState }; };
const PAUSED = { done: false, skipped: true, step: 0, choices: {} };
const DONE = { done: true, skipped: false, step: 8, guide: 'done', choices: {} };
const FRESH = { done: false, step: 0, choices: {} };
/** The app booted on #/help with this guide state, the panel drawn, nothing in flight. */
const boot = (onboardingState) => {
  backend = { theme: 'system', ui_language: 'system', onboarding: structuredClone(onboardingState) };
  S.settings = structuredClone(backend);
  S.library = []; S.libraryIndexing = false; S.instance = { state: 'stopped' }; S.run = null; S.current = null;
  S.chat = { messages: [], busy: false, id: null };
  location.hash = '#/help';
  panel.html = ''; panel.paints = 0; panelOnScreen = true;
  slot.writes = 0; slot.body = ''; slot.dataset.on = '';
  dlg.open = false; dock.hidden = true;
  hold = null; failNext = false; patches.length = 0; seen.length = 0;
  counts.status = counts.monitor = counts.workspace = counts.guide = 0;
  env.current = 'help';
  document.activeElement = document.body;
};
const flush = async () => { for (let i = 0; i < 25; i++) await new Promise((r) => setTimeout(r, 0)); };
const guideEvents = () => seen.filter((w) => w === 'guide').length;

// --- the slot itself (help.js) -------------------------------------------------------------------
test('the resume button is drawn from the guide state', () => {
  setGuide(PAUSED);
  help.render();
  assert.ok(hasResume());
  assert.equal(slot.dataset.on, '1');
  setGuide({ done: false, step: 0, choices: {} }); // a fresh profile: nothing to resume yet
  help.render();
  assert.equal(hasResume(), false);
  assert.equal(slot.dataset.on, '');
});

test('a guide that finishes under the page removes the button without repainting the page', () => {
  setGuide(PAUSED);
  help.render();
  const before = outside();
  const paints = panel.paints;
  setGuide(DONE);
  help.update('refresh');
  assert.equal(hasResume(), false, 'the stale button must go');
  assert.equal(panel.paints, paints, 'the page itself must not be redrawn');
  assert.equal(outside(), before, 'search field, rows and everything else stay byte for byte');
  assert.equal(slot.writes, 1);
});

test('a reset that arrives later brings the button back', () => {
  setGuide(DONE);
  help.render();
  assert.equal(hasResume(), false);
  const before = outside();
  const paints = panel.paints;
  setGuide({ done: false, skipped: true, step: 0, choices: {} }); // the backend reset the guide
  help.update('refresh');
  assert.ok(hasResume());
  assert.equal(panel.paints, paints);
  assert.equal(outside(), before);
});

test('an unchanged state writes nothing, so a focused button is never replaced', () => {
  setGuide(PAUSED);
  help.render();
  const writes = slot.writes;
  document.activeElement = resumeButton;
  for (const what of ['refresh', 'instance', 'library', 'run', 'update', 'engine']) help.update(what);
  assert.equal(slot.writes, writes, 'no DOM churn while nothing changed');
  assert.equal(document.activeElement, resumeButton, 'focus stays on the button');
  document.activeElement = null;
});

test('the focus of the button that has to go lands on the replay button', () => {
  setGuide(PAUSED);
  help.render();
  document.activeElement = resumeButton;
  replay.focused = 0;
  setGuide(DONE);
  help.update('refresh');
  assert.equal(hasResume(), false);
  assert.equal(replay.focused, 1, 'focus is not dropped to the body');
  document.activeElement = null;
});

test('a page that is not on screen is left alone', () => {
  panelOnScreen = false;
  try { assert.doesNotThrow(() => help.update('refresh')); } finally { panelOnScreen = true; }
});

test('the search text and the open rows survive a guide change', () => {
  setGuide(PAUSED);
  help.render();
  help.onInput({ target: { id: 'help-q', value: 'vram', selectionStart: 4 } });
  const typed = outside();
  assert.ok(typed.includes('value="vram"'), 'the search field kept the query');
  setGuide(DONE);
  help.update('refresh');
  assert.equal(outside(), typed, 'a full redraw would have reset the field and the rows');
});

// --- the save that announces itself (onboarding.js → main.js → help.js) --------------------------
test('a Later click with no other store event brings the button back', async () => {
  boot(FRESH);
  help.render();
  assert.equal(hasResume(), false, 'a fresh profile has nothing to resume');
  const paints = panel.paints;
  onboarding.startFresh();               // the welcome dialog opens over the Help page
  onboarding.actions['onb-skip']();      // "Later"
  await flush();
  assert.equal(want(), true, 'the guide is paused now');
  assert.ok(hasResume(), 'the button follows the save without any other store event');
  assert.equal(guideEvents(), 1, 'the save announced itself once');
  assert.equal(panel.paints, paints, 'the page itself was never redrawn');
  assert.equal(slot.writes, 1);
  assert.deepEqual(patches.map((p) => p.onboarding), [{ skipped: true, guide: 'welcome' }]);
});

test('a save that lands after the page was left touches nothing', async () => {
  boot(FRESH);
  help.render();
  onboarding.startFresh();
  let release;
  hold = () => new Promise((r) => { release = r; });
  onboarding.actions['onb-skip']();      // the save is in flight
  await flush();
  env.current = 'workspace';             // the person left the Help page
  panelOnScreen = false;
  const before = panel.html;
  release(); hold = null;
  await flush();
  assert.equal(want(), true, 'the save itself landed');
  assert.equal(guideEvents(), 1);
  assert.equal(panel.html, before, 'the page that is not on screen is not patched');
  assert.equal(slot.writes, 0);
  assert.deepEqual([counts.status, counts.workspace, counts.guide, counts.monitor], [0, 0, 0, 0],
    'no status, no other screen and no guide repaint');
});

test('a failed save announces nothing, and the next one still lands', async () => {
  boot(FRESH);
  help.render();
  onboarding.startFresh();
  failNext = true;
  onboarding.actions['onb-skip']();
  await flush();
  assert.equal(guideEvents(), 0, 'a refused save is not announced');
  assert.equal(want(), false, 'nothing was saved');
  assert.equal(hasResume(), false);
  onboarding.open(0, false);             // the guide is offered again
  onboarding.actions['onb-skip']();
  await flush();
  assert.equal(want(), true);
  assert.ok(hasResume(), 'the queue goes on after a failure');
  assert.equal(guideEvents(), 1);
});

test('queued saves land in the user\'s order and each is announced once', async () => {
  boot(FRESH);
  help.render();
  // No router runs in this harness, so the Help page stays the one on screen while the guide walks away from it.
  onboarding.open(0, false);                                          // the welcome dialog
  onboarding.actions['onb-next']({ dataset: { step: 'find' } });      // step 1: the guide moves on
  onboarding.actions['onb-skip']();                                   // step 2: "Skip"
  await flush();
  assert.deepEqual(patches.map((p) => p.onboarding), [
    { guide: 'find', skipped: false, step: 2 },
    { skipped: true, guide: 'find' },
  ], 'the saves are not reordered');
  assert.equal(guideEvents(), 2);
  assert.equal(want(), true);
  assert.ok(hasResume());
  assert.equal(slot.writes, 1, 'the first save drew the button, the second changed nothing');
  assert.equal(panel.paints, 1, 'the page was drawn once and never again');
});

test('the guide event never repaints the workspace or any other screen', async () => {
  boot(PAUSED);
  env.current = 'workspace';             // the Studio page is the one on screen
  panelOnScreen = false;
  onboarding.open(0, false);
  onboarding.actions['onb-skip']();
  await flush();
  assert.equal(guideEvents(), 1, 'the save announced itself');
  assert.deepEqual([counts.status, counts.workspace, counts.guide, counts.monitor], [0, 0, 0, 0],
    'a guide save redraws nothing at all');
  assert.equal(slot.writes, 0);
  assert.equal(hasResume(), false, 'the Help page is not patched while it is off screen');
});

test('a replayed guide writes nothing and announces nothing', async () => {
  boot(FRESH);
  help.render();
  const before = panel.html;
  onboarding.actions['guide-topic']({ dataset: { topic: 'choose' } }); // a replay: read-only, nothing is saved
  await flush();
  assert.deepEqual(patches, [], 'a replay saves nothing');
  assert.equal(guideEvents(), 0, 'and announces nothing');
  assert.equal(panel.html, before);
});

test('main.js still dispatches through update only, so every screen needs one', () => {
  assert.match(mainSrc, /SCREENS\[current\]\?\.update\?\.\(what\)/);
  assert.equal(typeof help.update, 'function');
});

test('the guide event is handled before anything is redrawn, and it is the save\'s own name', () => {
  const at = subBody.indexOf("what === 'guide'");
  assert.ok(at > 0, 'main.js answers the guide event');
  assert.ok(at < subBody.indexOf('renderStatus();'), 'before the status, the guide and any screen are touched');
  assert.match(subBody.slice(at, at + 200), /current === 'help'/);
  assert.match(subBody.slice(at, at + 200), /return;/);
  assert.match(onboardingSrc, /notify\('guide'\)/);
  // no other module announces it, and no other module answers it
  const files = [];
  const walk = (d) => { for (const e of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, e.name); if (e.isDirectory()) walk(p); else if (p.endsWith('.js')) files.push(p); } };
  walk(jsDir);
  const announcers = files.filter((f) => readFileSync(f, 'utf8').includes("notify('guide')"));
  assert.deepEqual(announcers.map((f) => path.basename(f)), ['onboarding.js']);
  const listeners = files.filter((f) => /what === 'guide'/.test(readFileSync(f, 'utf8')));
  assert.deepEqual(listeners.map((f) => path.basename(f)), ['main.js']);
});
