// Issue #294, the load-more half: the models page asks for one page of six cards and loads the next
// six only when the person asks. The real screen module runs in Node (a temp copy, `window.__TAURI__`
// stubbed, the way test-model-selection-291.mjs loads it). No webview, no network, no build.
// Run: node --test tools/test-search-load-more.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');
const i18nDir = path.join(here, '..', 'ui', 'i18n');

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
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, close() { node.open = false; },
    get textContent() { return String(node.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim(); },
    set textContent(v) { node.innerHTML = v; },
    ...extra,
  };
  return node;
}

const viewEl = fakeEl({ id: 'view-models', innerHTML: '' });
const focused = [];
const moreButton = fakeEl({ dataset: { action: 'models-more' }, focus() { focused.push('more'); } });
viewEl.querySelector = (s) => (String(s).includes('models-more') ? moreButton : null);
const toastHost = fakeEl({ id: 'toasts' });
const qInput = { value: '' };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=models]') return viewEl;
    if (s === '#q') return qInput;
    if (s === '#toasts') return toastHost;
    if (s === '[data-action="models-more"]') return moreButton;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/models/find' };

let searchHandler = async () => ({ cards: [], next: null });
const searchCalls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      if (cmd === 'hub_search_page') { searchCalls.push(req); return searchHandler(req); }
      if (cmd === 'hub_search') return [];
      if (cmd === 'hub_call') return { status: 200, body: { data: [] } };
      if (cmd === 'catalog_starters') return { tier: 'high', picks: [] };
      if (cmd === 'settings_get') return { current_model: null, library_files: {}, presets: {} };
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-search-more-'));
cpSync(js, dir, { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const I = await import(file('i18n.js'));
I.setCatalogs({
  en: JSON.parse(readFileSync(path.join(i18nDir, 'en.json'), 'utf8')),
  'zh-CN': JSON.parse(readFileSync(path.join(i18nDir, 'zh-CN.json'), 'utf8')),
});
I.setLanguage('en');
const store = await import(file('store.js'));
const models = await import(file(path.join('screens', 'models.js')));
const { S } = store;

function card(repo) {
  const name = repo.split('/').pop();
  return {
    repo, name, recommended: 0, engines: ['llama_cpp'], engine_default: 'llama_cpp',
    files: [{
      name: `${name}-Q4_K_M.gguf`, quant: 'Q4_K_M', size_gb: 1, verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 4096 },
    }],
    verdict: { level: 'smooth', engine: 'llama_cpp', ctx: 4096 },
    downloads: 10, likes: 1, verified: false, task: 'text', moe: false, source: 'huggingface',
  };
}
const cards = (repos) => repos.map(card);
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};
const tick = () => new Promise((r) => setImmediate(r));
async function until(check, label = 'condition') {
  for (let i = 0; i < 200; i++) {
    if (check()) return;
    await tick();
  }
  throw new Error(`timed out waiting for ${label}: ${viewEl.innerHTML.slice(0, 400)}`);
}
const shown = () => [...viewEl.innerHTML.matchAll(/<article class="mcard[^"]*" data-repo="([^"]+)"/g)].map((m) => m[1].replace(/&amp;/g, '&'));
const moreButtonHtml = () => (viewEl.innerHTML.match(/<button[^>]*data-action="models-more"[^>]*>[\s\S]*?<\/button>/) || [''])[0];
const isLoading = () => /aria-busy="true"/.test(viewEl.innerHTML);
async function search(query, answer) {
  searchHandler = answer;
  qInput.value = query;
  models.actions['models-search']();
  await until(() => !isLoading(), `search ${query}`);
}
function reset() {
  searchCalls.length = 0;
  S.cards.clear();
  S.library = [];
  S.current = null;
  document.activeElement = null;
  focused.length = 0;
}

// views the screen into its started state first; the recommendations answer is empty here.
models.render();
await until(() => viewEl.innerHTML.includes('models-results'), 'initial render');

test('the first page shows six cards and the accessible Load more button, and the next page appends once in order', async () => {
  reset();
  await search('SC117', async () => ({ cards: cards(['SC117/a0', 'SC117/a1', 'SC117/a2', 'SC117/a3', 'SC117/a4', 'SC117/a5']), next: 'search-1', has_more: true }));
  assert.deepEqual(shown(), ['SC117/a0', 'SC117/a1', 'SC117/a2', 'SC117/a3', 'SC117/a4', 'SC117/a5']);
  const html = moreButtonHtml();
  assert.match(html, /^<button type="button"/, 'a real button, keyboard operable by default');
  assert.match(html, /aria-label="Load more results"/);
  assert.match(html, /aria-controls="models-results"/);
  assert.match(html, /aria-busy="false"/);
  assert.match(html, />Load more results<\/button>$/);
  assert.doesNotMatch(html, /aria-disabled="true"/);
  assert.doesNotMatch(viewEl.innerHTML, /role="status"[^>]*>No more results/, 'not ended while a cursor is left');

  const next = deferred();
  searchHandler = async () => next.promise;
  models.actions['models-more']();
  await until(() => /aria-busy="true"/.test(moreButtonHtml()), 'loading-more state');
  assert.equal(searchCalls.at(-1).cursor, 'search-1');
  assert.equal(searchCalls.at(-1).query, 'SC117');
  assert.match(moreButtonHtml(), /aria-disabled="true"/);
  assert.match(moreButtonHtml(), /Loading more results…/);
  assert.deepEqual(shown(), ['SC117/a0', 'SC117/a1', 'SC117/a2', 'SC117/a3', 'SC117/a4', 'SC117/a5'], 'old cards stay while the next page loads');

  // a5 is repeated and a6 is new: cross-page dedupe keeps one a5 and appends a6 in place.
  next.resolve({ cards: cards(['SC117/a5', 'SC117/a6', 'SC117/a7']), next: null, has_more: false });
  await until(() => !isLoading(), 'next page drawn');
  assert.deepEqual(shown(), ['SC117/a0', 'SC117/a1', 'SC117/a2', 'SC117/a3', 'SC117/a4', 'SC117/a5', 'SC117/a6', 'SC117/a7']);
  assert.equal(S.cards.get('SC117/a6')?.repo, 'SC117/a6', 'new cards join the card cache');
  assert.equal(moreButtonHtml(), '', 'the button is gone at the end of the list');
  assert.match(viewEl.innerHTML, /role="status">No more results/);
});

test('a new search keeps only its own answer: the older page and the older search response are dropped', async () => {
  reset();
  await search('first', async () => ({ cards: cards(['q1/a0', 'q1/a1']), next: 'search-1', has_more: true }));
  const staleMore = deferred();
  searchHandler = async () => staleMore.promise;
  models.actions['models-more']();
  await until(() => searchCalls.some((c) => c.cursor === 'search-1'), 'stale load-more request');

  const second = deferred();
  searchHandler = async () => second.promise;
  qInput.value = 'second';
  models.actions['models-search']();
  await until(() => searchCalls.at(-1).query === 'second' && searchCalls.at(-1).cursor === undefined, 'new search request');
  second.resolve({ cards: cards(['q2/b0', 'q2/b1']), next: 'search-2', has_more: true });
  await until(() => !isLoading(), 'second search drawn');
  assert.deepEqual(shown(), ['q2/b0', 'q2/b1']);
  assert.match(moreButtonHtml(), /data-action="models-more"/);

  staleMore.resolve({ cards: cards(['q1/a2', 'q1/a3']), next: null, has_more: false, replace: true });
  await tick(); await tick(); await tick();
  assert.deepEqual(shown(), ['q2/b0', 'q2/b1'], 'the stale page is never appended to the new query');
  assert.match(moreButtonHtml(), /data-action="models-more"/, 'the new query keeps its own cursor');
  assert.doesNotMatch(moreButtonHtml(), /aria-disabled="true"/, 'the stale answer does not freeze the button');

  // The older initial search response is stale too, when it arrives after the newer query.
  const slowOld = deferred();
  searchHandler = async () => slowOld.promise;
  qInput.value = 'old';
  models.actions['models-search']();
  await until(() => searchCalls.at(-1).query === 'old', 'old search request');
  searchHandler = async () => ({ cards: cards(['q3/c0']), next: null, has_more: false });
  qInput.value = 'new';
  models.actions['models-search']();
  await until(() => !isLoading(), 'new search drawn');
  assert.deepEqual(shown(), ['q3/c0']);
  slowOld.resolve({ cards: cards(['q-old/z0', 'q-old/z1']), next: 'search-old', has_more: true });
  await tick(); await tick(); await tick();
  assert.deepEqual(shown(), ['q3/c0']);
  assert.equal(moreButtonHtml(), '', 'the stale search cursor is not brought back');
});

test('a failed next page keeps the current cards and cursor, names the failure and can be retried', async () => {
  reset();
  await search('retry', async () => ({ cards: cards(['r/a0', 'r/a1']), next: 'search-1', has_more: true }));
  searchHandler = async () => { throw JSON.stringify({ code: 'hub_unreachable', params: {} }); };
  models.actions['models-more']();
  await until(() => !isLoading(), 'failure drawn');
  assert.deepEqual(shown(), ['r/a0', 'r/a1']);
  assert.match(viewEl.innerHTML, /class="t-meta load-more-error" role="alert"/);
  assert.match(moreButtonHtml(), /data-action="models-more"/);
  assert.equal(searchCalls.at(-1).cursor, 'search-1');

  searchHandler = async () => ({ cards: cards(['r/a2']), next: null, has_more: false });
  models.actions['models-more']();
  await until(() => !isLoading(), 'retry drawn');
  assert.equal(searchCalls.at(-1).cursor, 'search-1', 'a retry asks for the same page again');
  assert.deepEqual(shown(), ['r/a0', 'r/a1', 'r/a2']);
  assert.doesNotMatch(viewEl.innerHTML, /load-more-error/);
  assert.match(viewEl.innerHTML, /role="status">No more results/);
});

test('a timed-out next page shows the localized timeout error, keeps the cards and retries the same cursor', async () => {
  reset();
  await search('timeout', async () => ({ cards: cards(['t/a0', 't/a1']), next: 'search-t', has_more: true }));
  searchHandler = async () => { throw JSON.stringify({ code: 'hub_timeout', params: {} }); };
  models.actions['models-more']();
  await until(() => !isLoading(), 'timeout drawn');
  assert.deepEqual(shown(), ['t/a0', 't/a1']);
  assert.match(viewEl.innerHTML, /class="t-meta load-more-error" role="alert"/);
  assert.match(viewEl.innerHTML, /The search source took too long to answer\. Try again in a moment, or check your network\./);
  assert.doesNotMatch(viewEl.innerHTML, /hub_timeout/);
  assert.equal(searchCalls.at(-1).cursor, 'search-t');
  assert.match(moreButtonHtml(), /data-action="models-more"/);

  searchHandler = async () => ({ cards: cards(['t/a2']), next: null, has_more: false });
  models.actions['models-more']();
  await until(() => !isLoading(), 'timeout retry drawn');
  assert.equal(searchCalls.at(-1).cursor, 'search-t', 'the timed-out page keeps its cursor');
  assert.deepEqual(shown(), ['t/a0', 't/a1', 't/a2']);
  assert.doesNotMatch(viewEl.innerHTML, /load-more-error/);
  assert.match(viewEl.innerHTML, /role="status">No more results/);
});

test('a partial first page keeps usable cards and retries into ordered complete results', async () => {
  reset();
  await search('partial', async () => ({ cards: cards(['p/a0', 'p/a2']), next: 'search-p1', has_more: true }));
  assert.deepEqual(shown(), ['p/a0', 'p/a2'], 'usable cards are shown immediately');
  assert.match(moreButtonHtml(), /data-action="models-more"/, 'the retry cursor keeps the button available');

  // An explicit retry while the registry is still down keeps the cards and the same cursor.
  searchHandler = async () => { throw JSON.stringify({ code: 'hub_http', params: {} }); };
  models.actions['models-more']();
  await until(() => !isLoading(), 'partial retry failure drawn');
  assert.deepEqual(shown(), ['p/a0', 'p/a2']);
  assert.match(viewEl.innerHTML, /class="t-meta load-more-error" role="alert"/);
  assert.equal(searchCalls.at(-1).cursor, 'search-p1');
  assert.match(moreButtonHtml(), /data-action="models-more"/);

  // Recovery replaces the partial first page with the complete ranked page, not a duplicate append.
  searchHandler = async () => ({ cards: cards(['p/a0', 'p/a1', 'p/a2', 'p/a3']), next: 'search-p2', has_more: true, replace: true });
  models.actions['models-more']();
  await until(() => !isLoading(), 'partial first page recovered');
  assert.equal(searchCalls.at(-1).cursor, 'search-p1');
  assert.deepEqual(shown(), ['p/a0', 'p/a1', 'p/a2', 'p/a3']);
  assert.doesNotMatch(viewEl.innerHTML, /load-more-error/);
  assert.match(moreButtonHtml(), /data-action="models-more"/);

  // Further pages after the replacement append normally with cross-page dedupe.
  searchHandler = async () => ({ cards: cards(['p/a3', 'p/a4']), next: null, has_more: false });
  models.actions['models-more']();
  await until(() => !isLoading(), 'next page after recovered first page');
  assert.equal(searchCalls.at(-1).cursor, 'search-p2');
  assert.deepEqual(shown(), ['p/a0', 'p/a1', 'p/a2', 'p/a3', 'p/a4']);
  assert.equal(moreButtonHtml(), '');
});

test('a persistent failed hit still pages on, keeps shown cards on error, and recovery replaces with the complete ranked list', async () => {
  reset();
  await search('persistent', async () => ({ cards: cards(['p/a0', 'p/a1', 'p/a2', 'p/a3', 'p/a4', 'p/a5']), next: 'search-p', has_more: true }));
  const next = deferred();
  searchHandler = async () => next.promise;
  models.actions['models-more']();
  await until(() => searchCalls.some((c) => c.cursor === 'search-p'), 'second page request');
  models.actions['models-more']();
  assert.equal(searchCalls.filter((c) => c.cursor === 'search-p').length, 1, 'a second click while busy is ignored');
  next.resolve({ cards: cards(['p/a6', 'p/a8', 'p/a9', 'p/a10', 'p/a11', 'p/a12']), next: 'search-p', has_more: true });
  await until(() => !isLoading(), 'second page drawn');
  const twelve = ['p/a0', 'p/a1', 'p/a2', 'p/a3', 'p/a4', 'p/a5', 'p/a6', 'p/a8', 'p/a9', 'p/a10', 'p/a11', 'p/a12'];
  assert.deepEqual(shown(), twelve, 'later healthy cards load while the early hit stays pending');
  assert.match(moreButtonHtml(), /data-action="models-more"/, 'the pending retry keeps the cursor');

  // With no forward cards left, the explicit retry reports the outage and keeps every shown card.
  searchHandler = async () => { throw JSON.stringify({ code: 'hub_unreachable', params: {} }); };
  models.actions['models-more']();
  await until(() => !isLoading(), 'persistent error drawn');
  assert.deepEqual(shown(), twelve, 'a failed retry never clears the displayed cards');
  assert.match(viewEl.innerHTML, /class="t-meta load-more-error" role="alert"/);
  assert.match(moreButtonHtml(), /data-action="models-more"/);

  // Recovery replaces the whole displayed list in ranked order, including the recovered card.
  const ranked = ['p/a0', 'p/a1', 'p/a2', 'p/a3', 'p/a4', 'p/a5', 'p/a6', 'p/a7', 'p/a8', 'p/a9', 'p/a10', 'p/a11', 'p/a12'];
  searchHandler = async () => ({ cards: cards(ranked), next: null, has_more: false, replace: true });
  models.actions['models-more']();
  await until(() => !isLoading(), 'recovered page drawn');
  assert.deepEqual(shown(), ranked, 'nothing shown before is lost and the recovered hit returns to its ranked slot');
  assert.doesNotMatch(viewEl.innerHTML, /load-more-error/);
  assert.equal(moreButtonHtml(), '');
  assert.match(viewEl.innerHTML, /role="status">No more results/);
});

test('the button is translated in Chinese, marked busy while loading, and keeps keyboard focus after the page lands', async () => {
  reset();
  I.setLanguage('zh-CN');
  try {
    const next = deferred();
    await search('中文', async () => ({ cards: cards(['z/a0', 'z/a1']), next: 'search-1', has_more: true }));
    assert.match(moreButtonHtml(), /aria-label="加载更多结果"/);
    assert.match(moreButtonHtml(), />加载更多结果<\/button>$/);
    searchHandler = async () => next.promise;
    document.activeElement = { dataset: { action: 'models-more' } };
    models.actions['models-more']();
    await until(() => /正在加载更多结果…/.test(moreButtonHtml()), 'Chinese loading text');
    assert.match(moreButtonHtml(), /aria-label="加载更多结果"/, 'the accessible name stays during loading');
    assert.match(moreButtonHtml(), /aria-busy="true"/);
    next.resolve({ cards: cards(['z/a2']), next: 'search-2', has_more: true });
    await until(() => !isLoading(), 'Chinese page drawn');
    assert.match(moreButtonHtml(), />加载更多结果<\/button>$/);
    assert.ok(focused.length > 0, 'focus returns to the Load more button after the redraw');
  } finally {
    document.activeElement = null;
    I.setLanguage('en');
  }
});

test('a search with no further hits ends without a Load more button', async () => {
  reset();
  await search('only', async () => ({ cards: cards(['one/only']), next: null, has_more: false }));
  assert.deepEqual(shown(), ['one/only']);
  assert.equal(moreButtonHtml(), '');
  assert.match(viewEl.innerHTML, /role="status">No more results/);
  assert.equal(searchCalls.filter((c) => c.cursor).length, 0, 'no next page is requested automatically');
});
