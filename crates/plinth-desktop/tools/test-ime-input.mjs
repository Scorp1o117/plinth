// Issue #104 item 1: the glossary search on 帮助与反馈 ate Chinese input. It redraws its list from every `input`
// event, and a Chinese input method sends one `input` per half-typed pinyin syllable inside a composition:
// rendering replaced the field, the composition was lost, and the plain letters landed as text.
//
// ui/js/compose.js holds the rule (nothing is committed while a composition is open, the commit waits for
// compositionend and happens once), and the shell attaches it to the document (`watchInput`). This test drives
// the same wiring through a stand-in document, in both browser event orders, and checks what a screen's
// `onInput` would be handed.
// Run: node --test tools/test-ime-input.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const source = readFileSync(path.join(here, '..', 'ui/js/compose.js'), 'utf8');
const { watchInput, composing, imeStart, imeEnd, imeKeystroke } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

/** A document stand-in: listeners per type, and `fire` makes the event the browser would make. */
function fakeDocument() {
  const listeners = new Map();
  return {
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    fire(type, target, extra = {}) {
      for (const fn of listeners.get(type) || []) fn({ type, target, ...extra });
    },
  };
}

/** A field stand-in: the value an input method leaves in it, and where the caret is. */
const field = (value = '') => ({ value, selectionStart: value.length });

/** The search box of the help page, as the shell sees it: a fan-out that records the text it was handed. */
function harness() {
  const doc = fakeDocument();
  const commits = [];
  watchInput(doc, (e) => commits.push(e.target.value));
  const box = field();
  const type = (v, extra = {}) => { box.value = v; doc.fire('input', box, extra); };
  return { doc, commits, box, type };
}

test('Chrome order: the pinyin inside a composition is never committed', () => {
  const { doc, commits, box, type } = harness();
  doc.fire('compositionstart', box);
  // each keystroke of "nihao" arrives as an input, and the field re-renders for none of them
  for (const v of ['n', 'ni', 'nih', 'niha', 'nihao']) type(v, { isComposing: true });
  assert.deepEqual(commits, [], 'no half-typed pinyin is committed');
  // the input method's own menu resolves, the text lands, and only then is it filtered
  box.value = '你好';
  doc.fire('compositionend', box);
  type('你好');
  assert.deepEqual(commits, ['你好'], 'the final text is committed once, not twice');
});

test('Safari order: the final input arrives before compositionend and still commits once', () => {
  const { doc, commits, box, type } = harness();
  doc.fire('compositionstart', box);
  for (const v of ['n', 'ni', 'nih', 'niha', 'nihao']) type(v, { isComposing: true });
  // Safari's final input carries isComposing: false, but the composition is still open for the page
  type('你好');
  assert.deepEqual(commits, [], 'the final input before compositionend is not a commit of its own');
  doc.fire('compositionend', box);
  assert.deepEqual(commits, ['你好']);
});

test('after the composition, typing commits again — nothing is suppressed for good', () => {
  const { doc, commits, box, type } = harness();
  doc.fire('compositionstart', box);
  type('nihao', { isComposing: true });
  box.value = '你好';
  doc.fire('compositionend', box);
  type('你好');
  // the person goes on typing in the same box: a plain input is a plain commit
  type('你好吗');
  assert.deepEqual(commits, ['你好', '你好吗']);
});

test('a plain field with no composition commits every input as before', () => {
  const { commits, type } = harness();
  type('v');
  type('vr');
  type('vram');
  assert.deepEqual(commits, ['v', 'vr', 'vram']);
});

test('a rhetorical Enter while an input method is choosing is not a keystroke for the field', () => {
  const box = field();
  assert.equal(imeKeystroke({ target: box, key: 'Enter' }), false, 'outside a composition Enter is Enter');
  imeStart(box);
  assert.equal(imeKeystroke({ target: box, key: 'Enter' }), true, 'choosing a candidate does not search');
  // the old signal, which a synthetic keydown may carry instead of isComposing
  assert.equal(imeKeystroke({ target: field(), key: 'Enter', keyCode: 229 }), true);
  imeEnd(box);
  assert.equal(imeKeystroke({ target: box, key: 'Enter' }), false, 'after compositionend Enter searches');
});

test('composing() follows the events it is given, never a stale state', () => {
  const box = field();
  assert.equal(composing({ target: box, isComposing: true }), true);
  assert.equal(composing({ target: box }), false);
  imeStart(box);
  assert.equal(composing({ target: box }), true, 'the record of compositionstart holds');
  imeEnd(box);
  assert.equal(composing({ target: box }), false);
});
