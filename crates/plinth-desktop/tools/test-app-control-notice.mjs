// Issue #172: the Windows application control policy (Smart App Control) refuses to start the unsigned engine binaries. Before a
// start, the engine card and the prepare page say so in one quiet line, worded from the catalogs; when the policy is off or the
// probe could not tell, nothing is drawn at all (a warning on a guess is worse than none).
// Run: node --test tools/test-app-control-notice.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = (fn) => { fn?.(); return 1; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {}, querySelector: () => fakeEl(), querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/workspace' };

// the real modules, from a temp copy (relative imports stay intact), with both catalogs loaded
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-app-control-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const i18n = await import(file('i18n.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
const { appControlNotice } = await import(file('util.js'));

/** The block's text as it reads on the page: the sentence carries apostrophes, which the markup escapes. */
const unescaped = (html) => html.replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');

test('Smart App Control on: one quiet line in the engine card and on the prepare page, never a refusal', () => {
  i18n.setLanguage('zh-CN');
  const html = appControlNotice({ app_control: { state: 'on', blocks_unsigned: true } });
  assert.ok(html.includes('notice caution'), 'a quiet notice, not an error block: ' + html);
  assert.ok(!html.includes('err-block'), 'it must not read as a failure');
  assert.ok(unescaped(html).includes(zh['msg.app_control_blocks_engines']), 'the sentence is the catalog\'s, not a code: ' + html);
  // and the same line in English, from the same code. Evaluation mode is in `blocks_unsigned`, so the sentence words the
  // state as "on, or in evaluation mode" rather than claiming the policy is simply on.
  i18n.setLanguage('en');
  const enHtml = appControlNotice({ app_control: { state: 'evaluation', blocks_unsigned: true } });
  assert.ok(unescaped(enHtml).includes(en['msg.app_control_blocks_engines']), 'evaluation mode blocks what enforcement blocks: ' + enHtml);
  assert.ok(/Smart App Control is on, or in evaluation mode/.test(enHtml), 'the state is worded as the probe means it, not as one state word: ' + enHtml);
  assert.ok(/Smart App Control/.test(enHtml), 'the sentence names the thing the person has to change');
});

test('policy off, a probe that could not tell, or no answer at all: nothing is shown', () => {
  for (const settings of [
    { app_control: { state: 'off', blocks_unsigned: false } },
    { app_control: { state: 'unknown', blocks_unsigned: false } },
    { app_control: null },
    {},
    undefined,
  ]) {
    assert.equal(appControlNotice(settings), '', JSON.stringify(settings) + ' must stay quiet');
  }
  // only the backend's own `blocks_unsigned` decides: a bare state word is not a second opinion
  assert.equal(appControlNotice({ app_control: { state: 'on' } }), '', 'the flag the probe sets is the only signal');
});
