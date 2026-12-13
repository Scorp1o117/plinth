// The guide bar's progress (item 365): what the rail may claim, and what it must never claim.
//   node --test tools/test-guide-motion.mjs
// The rail is fed by onboarding.js with the step that is on screen; nothing in it reads the saved onboarding step.
// A node is earned by a stage this session itself walked and has now moved beyond, and only when the step it moved
// to is a milestone of the run: an error, a wait, a cancellation, a recovery, the answer of a diagnose, Back, Skip
// and a repeated store refresh earn nothing, take nothing away and replay nothing. The state is committed at once,
// so an interruption settles it.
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
    let settle, fail;
    const anim = {
      keyframes, options, cancelled: false,
      finished: new Promise((res, rej) => { settle = res; fail = rej; }),
      cancel() { anim.cancelled = true; fail(new Error('cancelled')); },
      /** The animation played to its end, as the browser reports it. */
      land() { settle(); },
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
  const actions = new El('guide-actions', { left: 690, top: 14, width: 160, height: 36 });
  if (primary) {
    const btn = new El('btn btn-outline sm', { left: 700, top: 14, width: 96, height: 36 });
    btn.setAttribute('data-guide-primary', '');
    actions.children = [btn];
  }
  children.push(actions);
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
  const getComputedStyle = () => ({ getPropertyValue: (n) => ({ '--motion-instant': '90ms', '--motion-short': '160ms', '--motion-base': '200ms', '--motion-medium': '240ms', '--motion-long': '420ms', '--motion-expressive': '640ms', '--motion-stagger': '60ms', '--size-icon-sm': '20px', '--motion-ease-enter': 'e', '--motion-ease-move': 'm', '--motion-ease-exit': 'x', '--motion-spring-selection': 's' }[n] || '') });
  const keep = { document: globalThis.document, window: globalThis.window, getComputedStyle: globalThis.getComputedStyle };
  Object.assign(globalThis, { document, window, getComputedStyle });
  try { return await fn({ body, document }); } finally { Object.assign(globalThis, keep); }
}

const mod = await import('../ui/js/guidemotion.js');
const none = () => [false, false, false, false];

/* ---------- what the rail may claim ---------- */
test('a node is earned by a stage this session walked and has now moved beyond', () => {
  assert.equal(mod.stageCount, 4);
  assert.deepEqual(mod.nodesFor(none(), none(), 'find'), []);
  assert.deepEqual(mod.nodesFor([true, false, false, false], none(), 'prepare'), [0], 'find is done when prepare is on screen');
  assert.deepEqual(mod.nodesFor([true, true, false, false], [true, false, false, false], 'progress'), [1], 'prepare is done when the transfer is on screen');
  assert.deepEqual(mod.nodesFor([true, true, true, false], [true, true, false, false], 'chat'), [2], 'the transfer is done when chat is on screen');
  assert.deepEqual(mod.nodesFor([true, true, true, true], [true, true, true, false], 'done'), [3], 'chat is done when the run is');
  // A stage the session never showed is never claimed for it, however far the guide has jumped.
  assert.deepEqual(mod.nodesFor([true, false, false, false], none(), 'chat'), [0]);
  assert.deepEqual(mod.nodesFor([false, false, true, false], none(), 'chat'), [2]);
  // A node already earned is never earned again.
  assert.deepEqual(mod.nodesFor([true, true, false, false], [true, true, false, false], 'progress'), []);
});

test('an error, a wait, a cancellation and a recovery complete nothing of their own', () => {
  for (const id of ['failed', 'waiting']) {
    assert.equal(mod.stageOf(id), 2, id);
    assert.deepEqual(mod.nodesFor([true, true, false, false], none(), id), [], id);
    assert.deepEqual(mod.nodesFor([true, true, true, false], none(), id), [], id);
  }
  // A library that cannot be read proves nothing at all.
  for (const id of ['indexing', 'libraryError']) {
    assert.equal(mod.stageOf(id), 0, id);
    assert.deepEqual(mod.nodesFor([true, true, true, false], none(), id), [], id);
  }
});

test('a branch that is not a stage of the run claims nothing', () => {
  for (const id of ['logs', 'studio', 'preset', 'context', 'file', 'backup', 'connect', 'stop', 'stopLocal', 'instances',
    'downloads', 'settings', 'engines', 'overview', 'api', 'bench', 'help', 'feedback', 'paramPick', 'tuning', 'welcome']) {
    assert.equal(mod.stageOf(id), null, id);
    assert.deepEqual(mod.nodesFor([true, true, true, false], none(), id), [], id);
  }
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
  // The real controls stay above a row that glides with a transform, so the bar never paints over a button.
  assert.match(css, /#guide \.guide-actions\s*\{[^}]*z-index:\s*1/);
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
    assert.equal(mod.progress().earned, 0);
    assert.equal(mod.progress().landed, 0);
    assert.equal(mod.progress().total, 4);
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
    assert.deepEqual(mod.progress().nodes, [true, false, false, false]);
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

test('a whole first run walks its four stages and fills the rail in order', async () => {
  await withBrowser(false, async () => {
    mod.reset();
    const d = dock({ next: true });
    const walk = ['find', 'library', 'prepare', 'progress', 'waiting', 'chat'];
    const gained = [];
    for (const id of walk) { mod.capture(d); gained.push(mod.advance(d, id)); }
    assert.deepEqual(gained, [0, 0, 1, 1, 0, 1]);
    assert.deepEqual(mod.progress().nodes, [true, true, true, false]);
    mod.capture(d);
    assert.equal(mod.advance(d, 'done'), 1);
    assert.deepEqual(mod.progress().nodes, [true, true, true, true]);
  });
});

test('a download that was resumed and then cancelled or failed earns nothing', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    assert.equal(mod.advance(d, 'progress'), 0, 'a session that opens on a resumed transfer claims nothing');
    mod.capture(d);
    assert.equal(mod.advance(d, 'failed'), 0, 'cancelling it or its failure earns nothing');
    assert.equal(mod.progress().earned, 0);
    assert.equal(body.children.length, 0, 'and nothing is drawn for it');
    // Retrying it and failing again is the same story.
    mod.capture(d);
    assert.equal(mod.advance(d, 'prepare'), 0);
    mod.capture(d);
    assert.equal(mod.advance(d, 'progress'), 1, 'the prepare page was walked in this session');
    mod.capture(d);
    assert.equal(mod.advance(d, 'failed'), 0);
    assert.deepEqual(mod.progress().nodes, [false, true, false, false]);
  });
});

test('the answer of a diagnose earns nothing', async () => {
  await withBrowser(false, async () => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    for (const id of ['settings', 'logs', 'libraryError', 'downloads', 'failed', 'waiting']) {
      mod.capture(d);
      assert.equal(mod.advance(d, id), 0, id);
    }
    assert.equal(mod.progress().earned, 0);
  });
});

test('a session that opens in the middle of a run claims only the stages it walks', async () => {
  await withBrowser(false, async () => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'progress');
    mod.capture(d);
    assert.equal(mod.advance(d, 'chat'), 1, 'the transfer it was opened on is done, the stages before it were not walked');
    assert.deepEqual(mod.progress().nodes, [false, false, true, false]);
    mod.capture(d);
    assert.equal(mod.advance(d, 'done'), 1);
    assert.deepEqual(mod.progress().nodes, [false, false, true, true]);
  });
});

test('Back and a repeated step never take a node away and never replay one', async () => {
  await withBrowser(false, async () => {
    mod.reset();
    const d = dock({ next: true });
    const gained = [];
    for (const id of ['find', 'library', 'prepare', 'progress', 'failed', 'prepare', 'library', 'prepare']) {
      mod.capture(d);
      gained.push(mod.advance(d, id));
    }
    assert.deepEqual(gained, [0, 0, 1, 1, 0, 0, 0, 0]);
    assert.deepEqual(mod.progress().nodes, [true, true, false, false]);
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
    assert.deepEqual(mod.progress().shown, [true, false, false, false], 'the superseded node is shown at once');
    assert.deepEqual(mod.progress().nodes, [true, true, false, false], 'and the new one is on its way');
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
    assert.equal(mod.advance(d, 'chat'), 1, 'only the stage this session walked');
    assert.equal(mod.progress().landed, 1);
    assert.equal(body.children.length, 0);
    assert.equal(d.querySelectorAll('.guide-dot').filter((x) => x.classList.contains('is-done')).length, 1);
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

/* ---------- the finished row's words ---------- */
test('the finished row\'s words never come back over the row that takes its place', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    const ghost = body.children.find((el) => el.className === 'guide-ghost');
    const words = ghost?.firstElementChild;
    assert.ok(words, 'the finished row is drawn while its words go');
    const fade = words.anims[0];
    assert.equal(fade.options.fill, 'forwards', 'the fade is held: it cannot snap back to the old words');
    fade.land();                              // the fade is over; the flight has not landed yet
    await Promise.resolve();
    assert.ok(words.removed, 'the words are gone from the page until the flight lands');
  });
});

test('the words go even when the fade never reports back', async (t) => {
  await withBrowser(false, async ({ body }) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    const ghost = body.children.find((el) => el.className === 'guide-ghost');
    const words = ghost.firstElementChild;
    t.mock.timers.tick(300);                   // past the fade, long before the flight lands
    assert.ok(words.removed, 'a deadline takes the words away as well');
    assert.equal(mod.progress().landed, 0, 'and the flight is still on its way');
  });
});

/* ---------- the rail becomes the real primary action ---------- */
async function toDone(d) {
  const gained = [];
  for (const id of ['find', 'prepare', 'progress', 'chat']) { mod.capture(d); gained.push(mod.advance(d, id)); }
  return gained;
}

test('the nodes gather into a short capsule with a check, hold, and unfold into the real action', async (t) => {
  await withBrowser(false, async ({ body }) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    mod.reset();
    const d = dock({ next: true });
    await toDone(d);
    mod.capture(d);
    assert.equal(mod.advance(d, 'done'), 1);
    t.mock.timers.tick(1400);                 // the last node lands and the settle begins
    const cap = body.children.find((el) => el.className.includes('guide-capsule'));
    assert.ok(cap, 'the capsule is drawn');
    assert.equal(cap.getAttribute('aria-hidden'), 'true');
    const check = cap.children.find((el) => el.className === 'guide-capsule-check');
    assert.ok(check, 'the check is on it');
    assert.equal(cap.anims[0].options.fill, 'both', 'it comes in with the gathering nodes');
    const rail = d.querySelector('.guide-rail');
    t.mock.timers.tick(1000);                 // the check holds: nothing has moved to the real control yet
    assert.ok(rail && !rail.removed, 'the rail is still there while the check holds');
    assert.ok(!cap.removed, 'and so is the capsule');
    t.mock.timers.tick(500);                  // the unfold starts: the rail is spent and the bar glides
    assert.ok(rail.removed, 'the spent rail is gone');
    assert.ok(!cap.removed, 'the capsule is still the primary action');
    t.mock.timers.tick(1400);                 // and it lets go of the real control
    assert.ok(cap.removed, 'the capsule has let go of the real control');
    assert.equal(body.children.filter((el) => !el.removed).length, 0, 'nothing is left on the page');
  });
});

test('an interrupted capsule leaves the rail as it was and nothing on the page', async (t) => {
  await withBrowser(false, async ({ body }) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    mod.reset();
    const d = dock({ next: true });
    await toDone(d);
    mod.capture(d);
    mod.advance(d, 'done');
    t.mock.timers.tick(5000);                  // the capsule is holding its check
    const cap = body.children.find((el) => el.className.includes('guide-capsule'));
    assert.ok(cap && !cap.removed);
    // The user goes back before the capsule has unfolded.
    mod.capture(d);
    assert.equal(mod.advance(d, 'chat'), 0);
    assert.ok(cap.removed, 'the capsule is gone at once');
    assert.equal(body.children.filter((el) => !el.removed).length, 0);
    assert.ok(!d.querySelector('.guide-rail').removed, 'the rail is not spent: it was never unfolded');
    assert.deepEqual(mod.progress().nodes, [true, true, true, true], 'and every node it proved stays');
  });
});

test('a replayed topic shows no rail at all', () => {
  mod.reset();
  assert.equal(mod.railHtml(true), '');
  const html = mod.railHtml(false);
  assert.equal((html.match(/class="guide-dot/g) || []).length, 4);
  assert.match(html, /aria-hidden="true"/);
});

test('a replayed guide claims nothing, whatever it walks', async () => {
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock({ next: true });
    mod.capture(d);
    assert.equal(mod.advance(d, 'find', { replay: true }), 0);
    mod.capture(d);
    assert.equal(mod.advance(d, 'prepare', { replay: true }), 0);
    mod.capture(d);
    assert.equal(mod.advance(d, 'chat', { replay: true }), 0);
    assert.equal(mod.progress().earned, 0);
    assert.equal(body.children.length, 0);
  });
});

test('prepare and progress have distinct icons, and the arc accelerates and settles', async () => {
  assert.notEqual(mod.iconOf('prepare'), mod.iconOf('progress'));
  await withBrowser(false, async ({ body }) => {
    mod.reset();
    const d = dock();
    mod.advance(d, 'find');
    mod.capture(d);
    mod.advance(d, 'prepare');
    const chip = body.children.find(el => el.classList.contains('guide-dot'));
    const path = chip.anims.at(-1).keyframes.map(k => k.transform.match(/-?[\d.]+(?=px)/g).map(Number));
    const step = i => Math.hypot(...path[i].map((n, a) => n - path[i - 1][a]));
    const middle = Math.floor(path.length / 2);
    assert.ok(step(1) < step(middle) && step(path.length - 1) < step(middle));
    mod.interrupt(d);
    assert.equal(mod.progress().landed, 1);
    assert.ok(body.children.every(el => el.removed));
  });
});

test('reduced motion exposes the real action without a rail covering it', async () => {
  await withBrowser(true, async ({ body }) => {
    mod.reset();
    const d = dock();
    mod.advance(d, 'chat');
    mod.capture(d);
    mod.advance(d, 'done');
    assert.ok(d.querySelector('.guide-rail').removed);
    assert.equal(body.children.length, 0);
  });
});
