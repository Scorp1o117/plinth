// The guide bar's progress (item 365): what the rail may claim, and what it must never claim.
//   node --test tools/test-guide-motion.mjs
// The rail is fed by onboarding.js with the step that is on screen; nothing in it reads the saved onboarding step.
// A node is earned only by a real forward move: an error, a wait, a recovery, Back, Skip and a repeated store refresh
// earn nothing, take nothing away and replay nothing. The state is committed at once, so an interruption settles it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/guidemotion.js'), 'utf8');
const css = readFileSync(path.join(ui, 'css/guide.css'), 'utf8');
const onboarding = readFileSync(path.join(ui, 'js/onboarding.js'), 'utf8');

/* ---------- a small stand-in for the browser, enough for the module's own calls ---------- */
class El {
  constructor(cls = '', rect = { left: 0, top: 0, width: 0, height: 0 }) {
    this.className = cls;
    this.rect = rect;
    this.style = { cssText: '' };
    this.attrs = {};
    this.children = [];
    this.anims = [];
    this.removed = false;
    this.landed = null;
  }
  get classList() {
    const self = this;
    return {
      add: (c) => { if (!self.className.split(' ').includes(c)) self.className += ` ${c}`; },
      toggle: (c, on) => { const has = self.className.split(' ').includes(c); if (on && !has) self.className += ` ${c}`; if (!on && has) self.className = self.className.split(' ').filter((x) => x !== c).join(' '); },
      contains: (c) => self.className.split(' ').includes(c),
    };
  }
  set innerHTML(v) { this._html = v; if (v) this.children = [new El('guide-ghost-row', this.rect)]; }
  get innerHTML() { return this._html || ''; }
  get firstElementChild() { return this.children[0] || null; }
  setAttribute(k, v) { this.attrs[k] = v; }
  getAttribute(k) { return this.attrs[k]; }
  appendChild(el) { this.children.push(el); return el; }
  remove() { this.removed = true; }
  getBoundingClientRect() { return this.rect; }
  animate(keyframes, options = {}) {
    const anim = {
      keyframes, options, cancelled: false,
      finished: new Promise((res, rej) => { anim._res = res; anim._rej = rej; }),
      cancel() { anim.cancelled = true; anim._rej(new Error('cancelled')); },
      land() { anim._res(); },
    };
    anim.finished.catch(() => {});
    this.anims.push(anim);
    return anim;
  }
  matches(sel) {
    if (sel.startsWith('.')) return sel.slice(1).split('.').every((c) => this.className.split(' ').includes(c));
    const attr = /^\[([\w-]+)\]$/.exec(sel);
    if (attr) return attr[1] in this.attrs;
    return false;
  }
  /** The real thing searches descendants; the stand-in does the same. */
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
  querySelectorAll(sel) {
    const out = [];
    for (const c of this.children) { if (c.matches(sel)) out.push(c); out.push(...c.querySelectorAll(sel)); }
    return out;
  }
}

/** A dock as onboarding.js paints it: the rail, the current row (optionally a waiting row) and the real actions. */
function dock({ next = false, primary = true } = {}) {
  const dots = Array.from({ length: 4 }, (_, i) => new El('guide-dot', { left: 20 + i * 26, top: 20, width: 22, height: 22 }));
  const rail = new El('guide-rail');
  rail.children = dots;
  const ico = new El('guide-row-ico', { left: 140, top: 22, width: 22, height: 22 });
  ico.innerHTML = '<svg class="icon sm"></svg>';
  const text = new El('guide-text');
  text.innerHTML = '<h2 id="guide-title">Find</h2>';
  const row = new El('guide-row is-current', { left: 136, top: 18, width: 420, height: 30 });
  row.children = [ico, text];
  const children = [rail, row];
  if (next) {
    const nico = new El('guide-row-ico', { left: 140, top: 56, width: 22, height: 22 });
    const n = new El('guide-row is-next', { left: 136, top: 52, width: 420, height: 30 });
    n.children = [nico];
    children.push(n);
  }
  if (primary) {
    const btn = new El('btn btn-outline sm', { left: 700, top: 14, width: 96, height: 36 });
    btn.setAttribute('data-guide-primary', '');
    children.push(btn);
  }
  const d = new El('guide');
  d.children = children;
  d.animate = () => ({ finished: Promise.resolve(), cancel() {} });
  return d;
}

/** Runs the module against the stand-in: `document`, `window` and `getComputedStyle` exist only while it runs. */
async function withBrowser(reduced, fn) {
  const body = { children: [], appendChild(el) { this.children.push(el); return el; } };
  const document = { createElement: () => new El(''), body };
  const window = { matchMedia: () => ({ matches: reduced }) };
  const getComputedStyle = () => ({ getPropertyValue: (n) => ({ '--motion-short': '160ms', '--motion-base': '200ms', '--motion-medium': '240ms', '--motion-long': '420ms', '--motion-stagger': '60ms', '--size-icon-sm': '20px', '--motion-ease-enter': 'e', '--motion-ease-move': 'm', '--motion-ease-exit': 'x', '--motion-spring-selection': 's' }[n] || '') });
  const keep = { document: globalThis.document, window: globalThis.window, getComputedStyle: globalThis.getComputedStyle };
  Object.assign(globalThis, { document, window, getComputedStyle });
  try { return await fn({ body, document }); } finally { Object.assign(globalThis, keep); }
}

const mod = await import('../ui/js/guidemotion.js');

/* ---------- what the rail may claim ---------- */
test('a stage proves the ones before it and never itself', () => {
  assert.equal(mod.stageCount, 4);
  assert.equal(mod.earnedFor(0, 'find'), 0);
  assert.equal(mod.earnedFor(0, 'import'), 0);
  assert.equal(mod.earnedFor(0, 'library'), 0);
  assert.equal(mod.earnedFor(0, 'prepare'), 1);
  assert.equal(mod.earnedFor(1, 'progress'), 2);
  assert.equal(mod.earnedFor(2, 'chat'), 3);
  assert.equal(mod.earnedFor(3, 'done'), 4);
});

test('an error, a wait and a recovery claim nothing of their own', () => {
  // A transfer that failed or is still going proves the model was found and prepared — never the transfer itself.
  for (const id of ['failed', 'waiting', 'progress']) {
    assert.equal(mod.stageOf(id), 2, id);
    assert.equal(mod.earnedFor(0, id), 2, id);
    assert.equal(mod.earnedFor(2, id), 2, id);
    assert.equal(mod.earnedFor(3, id), 3, id);
  }
  // A library that cannot be read proves nothing at all.
  for (const id of ['indexing', 'libraryError']) {
    assert.equal(mod.stageOf(id), 0, id);
    assert.equal(mod.earnedFor(0, id), 0, id);
    assert.equal(mod.earnedFor(2, id), 2, id);
  }
});

test('a branch that is not a stage of the run claims nothing', () => {
  for (const id of ['logs', 'studio', 'preset', 'context', 'file', 'backup', 'connect', 'stop', 'stopLocal', 'instances',
    'downloads', 'settings', 'engines', 'overview', 'api', 'bench', 'help', 'feedback', 'paramPick', 'tuning', 'welcome']) {
    assert.equal(mod.stageOf(id), null, id);
    assert.equal(mod.earnedFor(2, id), 2, id);
  }
});

test('Back and a repeated step never take a node away and never replay one', () => {
  let earned = 0;
  for (const id of ['find', 'library', 'prepare', 'progress', 'failed', 'prepare', 'library']) earned = mod.earnedFor(earned, id);
  assert.equal(earned, 2);
  assert.equal(mod.earnedFor(earned, 'prepare'), 2);
});

test('the row that waits behind the current one follows the guide\'s own order', () => {
  assert.equal(mod.nextTask('find'), 'prepare');
  assert.equal(mod.nextTask('import'), 'prepare');
  assert.equal(mod.nextTask('library'), 'prepare');
  assert.equal(mod.nextTask('prepare'), 'progress');
  assert.equal(mod.nextTask('progress'), 'chat');
  for (const id of ['failed', 'waiting', 'chat', 'done', 'logs', 'preset']) assert.equal(mod.nextTask(id), null, id);
});

/* ---------- what the module must never read ---------- */
test('nothing in the module reads the saved onboarding step, the settings or the store', () => {
  assert.doesNotMatch(source, /S\.settings|onboarding\?\.step|localStorage|\bimport\s*\(/);
  assert.doesNotMatch(source, /from '\.\/store\.js'|from '\.\/api\.js'/);
  // onboarding.js is the only caller, and it passes the step it is showing.
  assert.match(onboarding, /advance\(dockEl, id, \{ replay: readOnlySession \}\)/);
  assert.match(onboarding, /capture\(dockEl\)/);
  assert.match(onboarding, /reset\(\)/);
  // Reaching `done` stops saving; it must not turn a real first run into a replay that shows no rail.
  assert.match(onboarding, /railHtml\(readOnlySession\)/);
  assert.doesNotMatch(onboarding, /railHtml\(replay\)/);
});

test('every travelling piece is hidden from a screen reader and cannot take a click', () => {
  assert.match(css, /\.guide-ghost\s*\{[^}]*pointer-events:\s*none/);
  assert.match(css, /\.guide-ghost \*\s*\{[^}]*pointer-events:\s*none/);
  assert.match(source, /setAttribute\('aria-hidden', 'true'\)/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)/);
  // The waiting row is a preview of the next task: a reader gets the current step from the live region only.
  assert.match(onboarding, /guide-row is-next[^>]*aria-hidden="true"/);
  assert.match(onboarding, /aria-live="polite"/);
  assert.match(onboarding, /data-guide-primary/);
});

/* ---------- the state machine, on the stand-in ---------- */
test('the first step of a session claims nothing', async () => {
  await withBrowser(false, async () => {
    mod.reset();
    const d = dock();
    mod.capture(d);
    assert.equal(mod.advance(d, 'prepare'), 0);
    assert.deepEqual(mod.progress(), { earned: 0, landed: 0, total: 4 });
  });
});

test('a forward move earns, travels and lands; a repeat of the same step replays nothing', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    assert.equal(mod.advance(d, 'prepare'), 1);
    assert.equal(mod.progress().earned, 1);
    assert.equal(mod.progress().landed, 0, 'the node is flying, not landed');
    assert.ok(body.children.length >= 2, 'the flight is drawn with decorative pieces');
    for (const el of body.children) assert.equal(el.getAttribute('aria-hidden'), 'true');
    // A repeated store refresh on the same step: nothing is earned, nothing is drawn again.
    const drawn = body.children.length;
    mod.capture(d);
    assert.equal(mod.advance(d, 'prepare'), 0);
    assert.equal(body.children.length, drawn);
  });
});

test('an interrupted flight settles the state it was flying to', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    const flying = [...body.children];
    assert.ok(flying.length, 'the first flight is drawn');
    mod.capture(d);
    assert.equal(mod.advance(d, 'progress'), 1);
    assert.deepEqual(mod.progress(), { earned: 2, landed: 2, total: 4 }, 'the superseded node is shown at once');
    for (const el of flying) assert.ok(el.removed, 'no decorative piece of a superseded flight outlives it');
  });
});

test('with reduced motion nothing travels and the rail is simply filled', async () => {
  await withBrowser(true, async ({ body }) => {
    mod.reset();
    const d = dock();
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    assert.equal(mod.advance(d, 'chat'), 3);
    assert.deepEqual(mod.progress(), { earned: 3, landed: 3, total: 4 });
    assert.equal(body.children.length, 0);
    assert.equal(d.querySelectorAll('.guide-dot').filter((x) => x.classList.contains('is-done')).length, 3);
  });
});

test('a flight that never reports back still settles', async (t) => {
  await withBrowser(false, async ({ body }) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    assert.equal(mod.progress().landed, 0, 'still flying');
    t.mock.timers.tick(5000);
    assert.equal(mod.progress().landed, 1, 'the deadline settles it');
    for (const el of body.children) assert.ok(el.removed, 'nothing is left on the page');
  });
});

test('a dismissal forgets the session', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock();
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    mod.reset();
    assert.deepEqual(mod.progress(), { earned: 0, landed: 0, total: 4 });
    for (const el of body.children) assert.ok(el.removed);
  });
});

test('a replayed topic shows no rail at all', () => {
  mod.reset();
  assert.equal(mod.railHtml(true), '');
  const html = mod.railHtml(false);
  assert.equal((html.match(/class="guide-dot/g) || []).length, 4);
  assert.match(html, /aria-hidden="true"/);
});
