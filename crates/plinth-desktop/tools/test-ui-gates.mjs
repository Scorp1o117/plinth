// The UI's own gates (2026-12 audit of the desktop screens): a support list, an estimate and an unconfirmed fit are
// labels and cautions, never a refusal. The fit sentence never claims a confirmation the engine did not give, and a
// model whose card says "unsupported" is still selectable - the plan and the engine answer, with the reason on screen.
// The real modules run in Node, the `window.__TAURI__` bridge stubbed, the way tools/test-hub-native-selection.mjs does.
// Run: node --test tools/test-ui-gates.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const calls = [];
const toasts = [];
const settings = { current_model: null };
const toastHost = { append: (el) => toasts.push(el), children: [], matches: () => false, showPopover() {}, hidePopover() {} };
const node = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} }, dataset: {}, children: [], append() {}, remove() {},
  animate: () => ({ finished: Promise.resolve(), cancel() {} }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, matches: () => false, open: false,
});

globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: true }),
  __TAURI__: {
    core: {
      invoke: async (cmd, args) => {
        const req = args?.req;
        calls.push([cmd, req]);
        if (cmd === 'settings_set') { Object.assign(settings, req?.patch || {}); return { ...settings }; }
        if (cmd === 'settings_get') return { ...settings };
        return {};
      },
    },
    event: { listen: async () => () => {} },
  },
};
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null, body: node(),
  addEventListener() {},
  querySelector: (s) => (s === '#toasts' ? toastHost : node()),
  querySelectorAll: () => [],
  createElement: node,
  getElementById: () => null,
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.location = { hash: '' };

const I = await import('../ui/js/i18n.js');
I.setCatalogs({
  en: JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8')),
});
I.setLanguage('en');
const { fitText } = await import('../ui/js/hub.js');
const { S } = await import('../ui/js/store.js');
const models = await import('../ui/js/screens/models.js');

/** A fit report as the engine sends it (`GET /models/fit` -> report). */
const report = (over = {}) => ({
  fits: true, estimated: true, need_vram_bytes: 8_000_000_000, need_ram_bytes: 2_000_000_000,
  free_vram_bytes: 12_000_000_000, free_ram_bytes: 20_000_000_000,
  extras: [], notes: [], unconfirmed: [],
  ...over,
});

test('a fit Plinth could not confirm is never worded as a confirmed fit, and its reason stays in Details', () => {
  const why = 'Plinth cannot confirm how much video memory this start will use, because it cannot tell which cards the engine will run on (PolyStrata chooses them itself).';
  const r = fitText(report({ unconfirmed: [why], notes: [why] }));
  assert.equal(r.fits, true, 'the engine may still fit it');
  assert.equal(r.confirmed, false, 'nothing is confirmed');
  assert.match(r.text, /could not confirm/i);
  assert.doesNotMatch(r.text, /^Fits:/, 'the sentence does not start with a promise');
  assert.equal(r.raw.split('\n').filter((l) => l === why).length, 1, 'the line is in Details once, not twice');
  assert.deepEqual(r.unconfirmed, [why]);
  // A plain fit still says so, and stays confirmed.
  const plain = fitText(report());
  assert.equal(plain.confirmed, true);
  assert.match(plain.text, /^Fits:/);
  // No figure at all: unknown rather than a fit, still no refusal.
  const nocst = fitText(report({ estimated: false }));
  assert.equal(nocst.confirmed, false);
  assert.match(nocst.text, /no memory figure/i);
  // The engine's own no is kept as it is, whatever else the report says.
  const no = fitText(report({ fits: false, unconfirmed: [why], code: 'verdict_not_fit' }));
  assert.equal(no.fits, false);
  assert.equal(no.confirmed, false);
});

test('a card the estimate calls unsupported is still selectable: the plan and the engine answer, never the page', async () => {
  const repo = 'test/audio', file = 'test-audio-Q4_K_M.gguf';
  settings.current_model = null;
  calls.length = 0; toasts.length = 0;
  S.current = null;
  S.cards.clear();
  S.library = [];
  S.instance = { state: 'stopped' };
  S.cards.set(repo, {
    repo, name: 'Test Audio', recommended: 0, engines: ['llama_cpp'], engine_default: 'llama_cpp',
    files: [{ name: file, quant: 'Q4_K_M', size_gb: 4.2, verdict: { level: 'unsupported', reason: { code: 'verdict_audio' }, engine: 'llama_cpp' } }],
  });
  location.hash = '#/models/find';
  const used = await models.pick(repo, file, 'prepare');
  assert.equal(used, true, 'the card is not refused by its estimate');
  assert.equal(S.current?.file, file);
  assert.equal(location.hash, '#/prepare');
  assert.equal(toasts.length, 1, 'the selection is saved and said once');
  assert.equal(calls.filter(([cmd]) => cmd === 'settings_set').length, 1);
});

test('a download planned by llama.cpp says so instead of replacing the card’s engine in silence', async () => {
  const repo = 'test/pinned', file = 'Pinned-Q4_K_M.gguf', revision = 'a'.repeat(40);
  settings.current_model = null;
  calls.length = 0; toasts.length = 0;
  S.current = null;
  S.cards.clear();
  S.library = [];
  S.instance = { state: 'stopped' };
  S.cards.set(repo, {
    repo, name: 'Pinned', recommended: 0, engines: ['polystrata', 'llama_cpp'], engine_default: 'polystrata',
    files: [{ name: file, quant: 'Q4_K_M', size_gb: 4.2, revision, verdict: { level: 'smooth', engine: 'llama_cpp' } }],
  });
  const used = await models.pick(repo, null, 'prepare');
  assert.equal(used, true);
  assert.equal(S.current?.engine, 'llama_cpp', 'the download is planned by the engine that can fetch it');
  assert.equal(S.current?.revision, revision);
  const texts = toasts.map((el) => String(el.innerHTML || ''));
  assert.ok(texts.some((x) => /llama\.cpp downloads the files first/.test(x)), texts.join(' | '));
  assert.ok(texts.some((x) => /PolyStrata/.test(x)), 'the engine that can run it afterwards is named');
});

test('a slow verdict the backend labelled itself is not repeated as "will be slower", and an embedding model keeps its own reason', async () => {
  const { isPlainSlow } = await import('../ui/js/util.js');
  assert.equal(isPlainSlow({ level: 'slow' }), true);
  assert.equal(isPlainSlow({ level: 'slow', level_label: 'unverified' }), false, 'unlisted, no estimate and embedding models keep their own label');
  assert.equal(isPlainSlow({ level: 'smooth' }), false);
  assert.equal(isPlainSlow(null), false);
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    const msg = I.t('msg.verdict_embedding');
    assert.match(msg, /\/v1\/embeddings/, lang);
    assert.doesNotMatch(msg, /only runs chat models|只运行聊天模型/, lang);
  }
  I.setLanguage('en');
});
