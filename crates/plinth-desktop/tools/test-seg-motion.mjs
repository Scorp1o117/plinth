// Issue: clicking one option in a segmented control (Settings > Download source order, Update mode, Language) made
// the other options move too. Two causes: every label carried a background/transform transition, and syncSeg moved
// the pill on every call, so a re-render replayed the selection motion. The rule now: only the pill whose selection
// actually changed travels; a first placement (a re-rendered panel) and a repeat call (resize, language) put the pill
// where it belongs with transitions off, and only the checked/pressed label has a transition of its own.
// Run: node --test tools/test-seg-motion.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const motion = readFileSync(path.join(ui, 'js/motion.js'), 'utf8');
const appCss = readFileSync(path.join(here, '..', '..', '..', 'design/mockups/app.css'), 'utf8');

/** `syncSeg` itself, run against a fake document (it is module-private; only its source is reachable). */
function loadSyncSeg(calls) {
  const start = motion.indexOf('function syncSeg(seg) {');
  assert.ok(start >= 0, 'motion.js defines syncSeg');
  const end = motion.indexOf('\nexport const syncSegs', start);
  assert.ok(end > start, 'syncSeg ends before syncSegs');
  const src = motion.slice(start, end);
  const document = {
    createElement: () => {
      const style = new Proxy({}, {
        set(target, k, v) { if (k === 'transition') calls.push(String(v)); target[k] = v; return true; },
      });
      return { className: '', dataset: {}, style, setAttribute() {}, offsetWidth: 0 };
    },
  };
  return new Function('document', `${src}\nreturn syncSeg;`)(document);
}

/** A fake segmented control: two labels, one checked, and the pill the function makes. */
function fakeSeg(calls) {
  const makeLabel = (value, left) => ({ value, left, box: { left, top: 0, width: 50, height: 32 } });
  const labels = [makeLabel('a', 4), makeLabel('b', 54)];
  const seg = {
    clientWidth: 100, clientHeight: 40, pill: null, dataset: {}, calls,
    querySelector(sel) {
      if (sel === ':scope > .seg-pill') return this.pill;
      if (sel === 'input:checked') return labels.find((l) => l.checked)?.input;
      return null;
    },
    prepend(pill) { this.pill = pill; },
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 100, height: 40 }),
  };
  for (const l of labels) {
    const input = { value: l.value };
    Object.defineProperty(input, 'closest', { value: () => l.label });
    Object.defineProperty(input, 'checked', { get: () => l.checked, set: (v) => { l.checked = v; } });
    l.input = input;
    l.label = { getBoundingClientRect: () => ({ ...l.box, width: 46, height: 32 }) };
  }
  labels[0].checked = true;
  Object.defineProperty(seg, '_labels', { value: labels });
  return seg;
}

test('only the pill and the pressed label carry motion; no option animates on a click or a re-render', () => {
  const base = /\.seg span \{([^}]*)\}/.exec(appCss);
  assert.ok(base, 'the app stylesheet styles .seg span');
  assert.doesNotMatch(base[1], /transition/, 'the base label has no transition (siblings must not move)');
  assert.doesNotMatch(appCss, /\.seg input:checked \+ span \{[^}]*transition:/, 'the checked label does not fade its background in again when the pill is placed');
  assert.match(appCss, /\.seg input:active \+ span \{[^}]*transition: opacity var\(--motion-instant\)[^}]*transform var\(--motion-instant\)/, 'only the pressed label has the press motion');
  assert.match(appCss, /\.seg-pill \{[^}]*transition: transform var\(--motion-base\)/, 'the pill keeps the selection travel');
});

test('only a changed selection makes the pill travel; a repeat sync leaves its motion alone', () => {
  const calls = [];
  const syncSeg = loadSyncSeg(calls);
  const seg = fakeSeg(calls);
  syncSeg(seg);
  assert.ok(seg.pill, 'the first sync places the pill');
  assert.equal(seg.pill.dataset.on, 'true');
  assert.equal(seg.dataset.segOn, 'a', 'the seg remembers what it drew');
  assert.ok(calls.includes('none'), 'the first placement turns transitions off, so nothing slides in on a re-render');

  // the click: the selection changes from a to b
  seg._labels[0].checked = false;
  seg._labels[1].checked = true;
  calls.length = 0;
  syncSeg(seg);
  assert.equal(seg.dataset.segOn, 'b');
  assert.ok(!calls.includes('none'), 'the changed selection is the one time the pill travels');
  assert.match(seg.pill.style.transform, /translate3d\(54px, 0px, 0\)/, 'the pill is on the chosen label');

  // a resize or a language change calls syncSeg again with the same selection: no travel
  calls.length = 0;
  syncSeg(seg);
  assert.deepEqual(calls, [], 'a repeat sync must not cut a running glide short');
  seg._labels[1].box.left += 8;
  syncSeg(seg);
  assert.ok(calls.includes('none'), 'a layout change repositions without replaying the motion');

  // the screen re-renders: a fresh seg has no previous key, so its pill is placed without an entrance
  const againCalls = [];
  const again = fakeSeg(againCalls);
  again._labels[0].checked = false;
  again._labels[1].checked = true;
  loadSyncSeg(againCalls)(again);
  assert.ok(againCalls.includes('none'), 'a re-rendered control does not replay the selection motion');
  assert.equal(again.dataset.segOn, 'b');
});
