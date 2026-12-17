// Issue #364 / r4967715711: the projector download offer must carry the selected library row id
// through the page action and api wrapper so download_start plans that exact row, never Hub main
// or a matching import. Legacy selections without an id keep the old payload, switching rows uses
// the new selection and resets the offer, and a stale answer cannot bind a run to a newer choice.
// Run: node --test tools/test-projector-download-row.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const prepareEl = {
  innerHTML: '',
  children: [],
  append() {},
  matches: () => false,
  hidePopover() {},
  showPopover() {},
  querySelectorAll: () => [],
  querySelector: () => null,
  setAttribute() {},
  closest: () => null,
};
const calls = [];
let downloadAnswer = null;
const planFor = (req, projector = true) => ({
  id: `plan-${req.library_id || 'legacy'}-${req.file}`,
  repo: req.repo,
  file: req.file,
  name: 'Projector fixture',
  quant: 'Q4_K_M',
  engine: req.engine || 'llama_cpp',
  engine_name: 'llama.cpp',
  revision: req.revision || (req.library_id ? req.library_id.split('/')[2] : 'main'),
  library_id: req.library_id || null,
  source_exact_row: !!req.library_id,
  ok: true,
  problems: [],
  downloads: [
    { name: req.file, size_gb: 0.1, reuse: true, source: 'huggingface', source_endpoint: '' },
    ...(projector ? [{ name: 'mmproj-F16.gguf', size_gb: 0.2, reuse: false, source: 'huggingface', source_endpoint: '' }] : []),
  ],
  download_gb: projector ? 0.2 : 0,
  reuse_gb: 0.1,
  disk_needed_gb: 0.2,
  free_gb: 100,
  library_root: req.library_root,
  multimodal: { understands_images: true, turned_off: false, projector_present: false, projector_fetchable: projector, kind: 'projector' },
  run_vision: { requested: true, engine: 'unknown' },
  engine_install: { needed: false, label: 'llama.cpp fixture', size_mb: 0 },
  confirm: { required: false, download_bytes: 0, write_bytes: 0, target_path: req.library_root, target_disk: req.library_root.slice(0, 2) },
  source_order: 'huggingface_only',
  source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }],
  steps: [],
});
const bridge = async (cmd, args) => {
  const req = args?.req || {};
  calls.push([cmd, req]);
  if (cmd === 'prepare_plan') return planFor(req);
  if (cmd === 'download_start') {
    const plan = planFor(req);
    if (downloadAnswer) return downloadAnswer(req, plan);
    return { task_id: `task-${req.library_id || 'legacy'}`, plan };
  }
  if (cmd === 'settings_set') return { ...req.patch };
  return {};
};
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: false }),
  __TAURI__: { event: { listen: async () => () => {} }, core: { invoke: bridge } },
};
globalThis.document = {
  addEventListener() {},
  createElement: () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {}, classList: { add() {}, remove() {} } }),
  querySelector: () => prepareEl,
  querySelectorAll: () => [],
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.location = { hash: '' };

const store = await import('../ui/js/store.js');
const prepare = await import('../ui/js/screens/prepare.js');
const i18n = await import('../ui/js/i18n.js');
const { api } = await import('../ui/js/api.js');
const { S } = store;
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
i18n.setLanguage('en');

const REPO = 'synthetic/Vision-Row-GGUF';
const FILE = 'nested/model-Q4_K_M.gguf';
const V2_ID = `${REPO}/v2/${FILE}`;
const MAIN_ID = `${REPO}/main/${FILE}`;
const ROOT = 'I:\\PlinthFixture';

function reset(cur = { repo: REPO, file: FILE, engine: 'llama_cpp', library_id: V2_ID }) {
  prepare.invalidatePlan();
  window.__TAURI__.core.invoke = bridge;
  calls.length = 0;
  downloadAnswer = null;
  prepareEl.innerHTML = '';
  S.cards.clear();
  S.cards.set(REPO, {
    repo: REPO, name: 'Projector fixture', engines: ['llama_cpp'], engine_default: 'llama_cpp', engine_order: [], recommended: 0,
    files: [
      { name: FILE, quant: 'Q4_K_M', size_gb: 0.1, verdict: { level: 'slow', engine: 'llama_cpp' } },
      { name: 'nested/other-Q4_K_M.gguf', quant: 'Q4_K_M', size_gb: 0.1, verdict: { level: 'slow', engine: 'llama_cpp' } },
    ],
  });
  S.library = [{ id: `${REPO}@main`, repo: REPO, name: 'Projector fixture', size_gb: 0.1, files: [
    { name: FILE, id: V2_ID, kind: 'model' },
    { name: FILE, id: MAIN_ID, kind: 'model' },
    { name: 'nested/other-Q4_K_M.gguf', id: `${REPO}/main/nested/other-Q4_K_M.gguf`, kind: 'model' },
  ] }];
  S.current = { ...cur };
  S.settings = { library_root: ROOT, source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }] };
  S.instance = { state: 'stopped' };
  S.hw = { volumes: [] };
  S.downloads.clear();
  S.run = null;
  S.planRead = null;
}
const downloadCalls = () => calls.filter(([cmd]) => cmd === 'download_start').map(([, req]) => req);

test('the projector download button forwards the explicit v2 library_id through api and download_start', async () => {
  reset();
  await prepare.render();
  assert.match(prepareEl.innerHTML, /data-action="prep-vision-fetch"/, 'the projector offer button is drawn');
  await prepare.actions['prep-vision-fetch']();
  const sent = downloadCalls();
  assert.equal(sent.length, 1, 'one download_start request');
  assert.equal(sent[0].library_id, V2_ID, 'the exact selected v2 row travels with the projector action');
  assert.equal(sent[0].download_projector, true);
  assert.equal(sent[0].repo, REPO);
  assert.equal(sent[0].file, FILE);
  assert.equal(sent[0].engine, 'llama_cpp');
  assert.equal(sent[0].library_root, ROOT);
  assert.equal(S.run?.task_id, `task-${V2_ID}`, 'the explicit projector task is bound to the page');
  assert.equal(S.run?.mode, 'download_only');
  const plans = calls.filter(([cmd]) => cmd === 'prepare_plan').map(([, req]) => req);
  assert.equal(plans.at(-1).library_id, V2_ID, 'the preview plan used the same explicit row');
});

test('the api wrapper keeps a library_id argument and the legacy no-id call omits it', async () => {
  reset();
  await api.downloadStart(REPO, FILE, 'llama_cpp', ROOT, false, null, null, undefined, true, V2_ID);
  let sent = downloadCalls()[0];
  assert.equal(sent.library_id, V2_ID);
  assert.equal(sent.download_projector, true);
  reset({ repo: REPO, file: FILE, engine: 'llama_cpp' });
  await api.downloadStart(REPO, FILE, 'llama_cpp', ROOT, false, null, null, undefined, true);
  sent = downloadCalls()[0];
  assert.equal('library_id' in sent, false, 'no-id legacy call keeps the old payload without an empty id');
  assert.equal(sent.download_projector, true);
  assert.equal(sent.repo, REPO);
  assert.equal(sent.file, FILE);
});

test('a legacy selection without library_id still offers and downloads the projector without inventing an id', async () => {
  reset({ repo: REPO, file: FILE, engine: 'llama_cpp' });
  await prepare.render();
  assert.match(prepareEl.innerHTML, /data-action="prep-vision-fetch"/);
  await prepare.actions['prep-vision-fetch']();
  const sent = downloadCalls();
  assert.equal(sent.length, 1);
  assert.equal('library_id' in sent[0], false);
  assert.equal(sent[0].download_projector, true);
});

test('switching rows resets the projector offer and the next click sends the new row id, not the old one', async () => {
  reset();
  await prepare.render();
  await prepare.actions['prep-vision-fetch']();
  assert.equal(S.run?.plan?.library_id, V2_ID);
  // Move to the same-named main row: the previous done state must not hide the offer for the new row.
  const main = { repo: REPO, file: FILE, engine: 'llama_cpp', library_id: MAIN_ID };
  await store.setCurrent(main);
  await prepare.render();
  assert.match(prepareEl.innerHTML, /data-action="prep-vision-fetch"/, 'the new row gets its own projector offer');
  calls.length = 0;
  await prepare.actions['prep-vision-fetch']();
  const sent = downloadCalls();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].library_id, MAIN_ID, 'the click carries the currently selected main row, never v2');
  assert.equal(S.run?.plan?.library_id, MAIN_ID);
});

test('a stale projector answer from a previous selection is not bound to the new selection', async () => {
  reset();
  await prepare.render();
  let release;
  downloadAnswer = (req, plan) => new Promise((resolve) => { release = () => resolve({ task_id: 'task-old-v2', plan }); });
  const pending = prepare.actions['prep-vision-fetch']();
  await sleep(0);
  assert.equal(downloadCalls()[0].library_id, V2_ID, 'the request that is in flight named the old v2 row');
  const main = { repo: REPO, file: 'nested/other-Q4_K_M.gguf', engine: 'llama_cpp', library_id: `${REPO}/main/nested/other-Q4_K_M.gguf` };
  await store.setCurrent(main);
  prepare.invalidatePlan();
  await prepare.render();
  S.run = null;
  release();
  await pending;
  assert.equal(S.run, null, 'the stale v2 answer never binds its task as the new selection run');
  assert.equal(downloadCalls().length, 1, 'switching rows started no extra projector request');
});
