// Settings -> Storage move prompts (#125 follow-up): kept paths (kept source copies and a displaced target
// directory whose late writes survived cleanup) must reach the visible toast on every ending, and the wording
// must point at the real surviving folders rather than telling the person nothing was left there.
// The paths are plain text: the toast escapes the whole sentence once, so a kept path is shown verbatim (including
// &, apostrophes, quotes and non-ASCII characters) and is never read as HTML markup.
// Run: node --test tools/test-storage-move.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { after, test } from 'node:test';

const here = path.dirname(fileURLToPath(import.meta.url));
const settingsJs = readFileSync(new URL('../ui/js/screens/settings.js', import.meta.url), 'utf8');
const utilJs = readFileSync(new URL('../ui/js/util.js', import.meta.url), 'utf8');
const catalogs = Object.fromEntries(['en', 'zh-CN'].map((lang) => [
  lang, JSON.parse(readFileSync(new URL(`../ui/i18n/${lang}.json`, import.meta.url), 'utf8')),
]));

// The real desktop modules run in Node with the smallest DOM / Tauri bridge they need. The move event and toast are
// the actual settings.js listener and util.js toast, not copies of their code.
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
const listeners = {};
const toasts = [];
function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, close() { node.open = false; },
    ...extra,
  };
  return node;
}
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el); };
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null, addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : fakeEl()),
  querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(), getElementById: () => null,
};
globalThis.location = { hash: '#/settings' };
globalThis.__TAURI__ = {
  core: { invoke: async () => ({}) },
  event: { listen: async (event, cb) => { listeners[event] = cb; return () => {}; } },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-storage-move-'));
after(() => rmSync(dir, { recursive: true, force: true }));
cpSync(path.join(here, '..', 'ui', 'js'), dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => pathToFileURL(path.join(dir, n));

const i18n = await import(file('i18n.js'));
i18n.setCatalogs(catalogs);
const util = await import(file('util.js'));
await import(file('screens/settings.js'));
assert.equal(typeof listeners['library://move'], 'function', 'settings.js listens for library://move');

/** The plain sentence the user should see for one move ending, from the real catalog templates. */
function expectedNotice(lang, state, kept) {
  const base = catalogs[lang][`storage.move_${state}`];
  const keptNotice = catalogs[lang]['storage.move_kept'];
  assert.ok(keptNotice.includes('{paths}'), `${lang} notice has the paths parameter`);
  const extra = kept.length ? ` ${keptNotice.replace('{paths}', kept.join(', '))}` : '';
  return base + extra;
}

/** Read the toast's text as the browser does: its second span has no markup of its own, and entities decode once. */
function renderedToast(el) {
  const html = el.innerHTML;
  const marker = '</svg></span><span>';
  const at = html.indexOf(marker);
  assert.ok(at >= 0, 'toast has the icon and one text span: ' + html);
  const body = html.slice(at + marker.length, -'</span>'.length);
  assert.equal(html.slice(-'</span>'.length), '</span>', 'toast text span closes');
  assert.doesNotMatch(body, /[<>]/, 'path text never becomes HTML markup: ' + body);
  const text = body.replace(/&(amp|lt|gt|quot|#39);/g, (_, e) => ({ amp: '&', lt: '<', gt: '>', quot: '"', '#39': "'" }[e]));
  return { html, body, text };
}

test('kept paths reach the visible toast verbatim in both languages, with one escape and no markup', () => {
  const kept = [
    "I:/R&D/中文 目录/O'Brien 的模型",
    'I:/资料 & 备份/数据 文件夹/.plinth-target-0123456789abcdef',
    "I:/<img src=x onerror=alert(1)> & '中文 空格'",
  ];
  assert.ok(kept.length > 1, 'multiple surviving paths are covered');
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const state of ['done', 'cancelled', 'failed']) {
      const before = toasts.length;
      listeners['library://move']({ payload: { state, left_behind: kept } });
      assert.equal(toasts.length, before + 1, `${lang} ${state} raises one toast`);
      const toast = renderedToast(toasts.at(-1));
      const expected = expectedNotice(lang, state, kept);
      assert.equal(toast.body, util.esc(expected), `${lang} ${state} is escaped exactly once by toast()`);
      assert.equal(toast.text, expected, `${lang} ${state} visible text matches the sentence`);
      for (const p of kept) assert.ok(toast.text.includes(p), `${lang} ${state} shows the exact path ${p}`);
      assert.ok(toast.text.includes('<img src=x onerror=alert(1)>'), `${lang} ${state} keeps tag-like path text literal`);
      assert.ok(toast.text.includes("O'Brien") && toast.text.includes('R&D'), `${lang} ${state} keeps apostrophes and ampersands`);
      assert.ok(toast.text.includes('中文 目录') && toast.text.includes('数据 文件夹'), `${lang} ${state} keeps Chinese and spaces`);
      assert.doesNotMatch(toast.body, /&amp;amp;|&amp;#39;|&amp;lt;/, `${lang} ${state} is not double-escaped`);
    }
  }
});

test('every ending without kept paths keeps its original sentence and adds nothing', () => {
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const state of ['done', 'cancelled', 'failed']) {
      const before = toasts.length;
      listeners['library://move']({ payload: { state, left_behind: [] } });
      assert.equal(toasts.length, before + 1);
      assert.equal(renderedToast(toasts.at(-1)).text, expectedNotice(lang, state, []), `${lang} ${state} without kept paths`);
    }
  }
});

test('every move ending appends the kept paths to the user-visible toast', () => {
  assert.match(settingsJs, /const kept = moveKeptText\(p\);/, 'the ending reads left_behind from the event');
  assert.match(settingsJs, /if \(done\) \{[\s\S]{0,160}?invalidateInstancesScope\(\);[\s\S]{0,160}?toast\(withKept\(t\('storage\.move_done'\)\)\)/, 'migration done drops the old instance scope and its toast carries kept paths');
  assert.match(settingsJs, /else if \(cancelled\) toast\(withKept\(t\('storage\.move_cancelled'\)\), 'info'\)/, 'cancelled toast carries kept paths');
  assert.match(settingsJs, /else toast\(withKept\(p\.message \? msgText\(p\.message\) : t\('storage\.move_failed'\)\), 'error'\)/, 'failed toast keeps the original message and adds kept paths');
  assert.doesNotMatch(settingsJs, /storage\.move_done[^\n]*without/, 'no wording claims the folder was deleted');
  assert.match(settingsJs, /return kept\.length \? t\('storage\.move_kept', \{ paths: kept\.join\(', '\) \}\) : '';/, 'kept paths are rendered as plain text');
  assert.doesNotMatch(settingsJs, /th\('storage\.move_kept'/, 'kept paths are not HTML-escaped before toast escapes them');
  assert.match(utilJs, /el\.innerHTML = `<span class="draw">\$\{ico\(icon, true\)\}<\/span><span>\$\{esc\(msg\)\}<\/span>`;/, 'toast keeps its single shared HTML escape');
});
