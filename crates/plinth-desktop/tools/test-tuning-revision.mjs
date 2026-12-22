// The Parameters page must keep the model's `revision` (issue #83).
//
// curId() passed only repo/file to idOf(), so with two library entries for the same repo/file at different
// commits the page read and wrote the first entry's profiles; and the two start actions (prof-start at the old
// line 274, tune-start at 312) omitted the 6th `revision` argument workspace.js passes, so a pinned model
// started at whatever revision the backend fell back to. This test drives the real tuning.js actions against a
// library holding the same file at two revisions and checks every call carries the pinned one.
//
// The real modules run in Node (temp copy, the way test-dialog-close.mjs loads them); window.__TAURI__ is the
// stub, and the hub (management) calls are answered by the same stub: hub_call routes are keyed by path.
// Run: node --test tools/test-tuning-revision.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, cpSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0,
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {},
});
const viewEl = {
  innerHTML: '',
  textContent: '',
  querySelector: () => null,
  querySelectorAll: () => [],
  contains: () => false,
  closest: () => null,
};
const toastHost = { children: [], append() {}, matches: () => false, showPopover() {}, hidePopover() {} };
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => (s === '[data-view=tuning]' ? viewEl : s === '#toasts' ? toastHost : null),
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare/config' };

const calls = [];
const hubCalls = [];
const REV_A = 'a'.repeat(40);
const REV_B = 'b'.repeat(40);
const settingsByModel = new Map(); // library id -> saved settings (profiles live here)
let settings = { presets: {} };

globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req]);
      switch (cmd) {
        case 'settings_set': settings = { ...settings, ...req.patch }; return settings;
        case 'settings_get': return settings;
        case 'hub_probe': return { layers: 32, ctx_train: 32768, kv_heads: 8, head_dim: 64 };
        case 'hub_call': {
          hubCalls.push(req);
          const { method, path, body, query } = req;
          if (path === '/models') return { status: 200, body: { data: [] } };
          if (path === '/models/settings' && method === 'GET') {
            const id = decodeURIComponent((query.match(/model=([^&]+)/) || [])[1] || '');
            return { status: 200, body: { settings: settingsByModel.get(id) || null } };
          }
          if (path === '/models/settings' && method === 'POST') {
            const cur = settingsByModel.get(body.model) || { profiles: [] };
            settingsByModel.set(body.model, { ...cur, ...body });
            return { status: 200, body: { settings: settingsByModel.get(body.model) } };
          }
          if (path === '/models/profiles' && method === 'POST') {
            const cur = settingsByModel.get(body.model) || { profiles: [] };
            const profiles = [...(cur.profiles || []).filter((p) => p.name !== body.profile.name), body.profile];
            settingsByModel.set(body.model, { ...cur, profiles });
            return { status: 200, body: { settings: settingsByModel.get(body.model) } };
          }
          if (path === '/models/profiles/delete') {
            const cur = settingsByModel.get(body.model);
            if (cur) cur.profiles = (cur.profiles || []).filter((p) => p.name !== body.name);
            return { status: 200, body: { settings: cur || null } };
          }
          return { status: 200, body: {} };
        }
        default: return {};
      }
    },
  },
  event: { listen: async () => {} },
};

// load the real modules from a temp copy (relative imports intact)
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-tuning-'));
for (const f of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'hub.js', 'visionstate.js', 'ctxlen.js', 'extraargs.js', 'kv.js', 'compose.js', 'numinput.js', 'yarn.js', 'ninfercmd.js']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const store = await import(file('store.js'));
const hub = await import(file('hub.js'));
const tuning = await import(file(path.join('screens', 'tuning.js')));
const params = await import(file(path.join('screens', 'params.js')));
const { S } = store;
const { actions } = tuning;

const REPO = 'o/r';
const FILE = 'm.gguf';
const ID_A = `${REPO}@${REV_A}/${FILE}`;
const ID_B = `${REPO}@${REV_B}/${FILE}`;
const btn = (name) => ({ dataset: { name }, classList: { add() {}, remove() {} }, addEventListener() {} });

function setup() {
  calls.length = 0;
  hubCalls.length = 0;
  settingsByModel.clear();
  settings = { presets: {} };
  // the same repo/file at two commits; the current model is pinned to B
  S.library = [
    { id: ID_A, repo: REPO, revision: REV_A, files: [{ name: FILE, id: ID_A }] },
    { id: ID_B, repo: REPO, revision: REV_B, files: [{ name: FILE, id: ID_B }] },
  ];
  S.current = { repo: REPO, file: FILE, engine: 'llama_cpp', revision: REV_B };
  S.settings = { presets: {} };
  S.instance = { state: 'stopped' };
  S.cards.set(REPO, { repo: REPO, name: 'R', recommended: 0, files: [{ name: FILE, size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] });
  hub.H.meta.clear();
  hub.H.models.clear();
  hub.H.ready = false;
  hub.H.loading = false;
  hub.H.error = null;
}

test('curId resolves through the revision, not the first library entry', async () => {
  setup();
  // a profile exists only on the B entry (what the page would read for the pinned model)
  settingsByModel.set(ID_B, { profiles: [{ name: 'mine', engine: 'llama_cpp', context: 8192 }], default_profile: '' });
  await tuning.render();
  // ensureMeta(curId()) asked for the pinned entry's settings
  const asked = hubCalls.filter((c) => c.path === '/models/settings' && c.method === 'GET').map((c) => decodeURIComponent((c.query.match(/model=([^&]+)/) || [])[1]));
  assert.ok(asked.includes(ID_B), `expected a settings vraag for ${ID_B}, got ${asked.join(', ')}`);
  assert.ok(!asked.includes(ID_A), 'the other revision must not be asked');
});

/** ensureMeta loads in the background (a microtask later); wait until the pinned entry's settings are cached. */
async function settled() {
  for (let i = 0; i < 50 && !hub.H.meta.has(ID_B); i++) await new Promise((r) => setImmediate(r));
}

test('prof-launch passes the current revision as the 6th start argument', async () => {
  setup();
  settingsByModel.set(ID_B, { profiles: [{ name: 'fast', engine: 'llama_cpp', context: 8192 }], default_profile: '' });
  await tuning.render();
  await settled();
  await actions['prof-launch'](btn('fast'));
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1);
  assert.equal(starts[0][1].revision, REV_B);
  assert.equal(starts[0][1].profile, 'fast');
  assert.equal(starts[0][1].repo, REPO);
});

test('tune-start passes the current revision as the 6th start argument', async () => {
  setup();
  await tuning.render();
  await actions['tune-start'](btn(''));
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1, `expected one start, got ${JSON.stringify(starts)}`);
  assert.equal(starts[0][1].revision, REV_B);
  assert.equal(starts[0][1].engine, 'llama_cpp');
});

test('the old tuning surface is still reachable for a selection no library id names, and saves presets only', async () => {
  setup();
  // The selected file is not in the one row of its repo: idOf/currentId cannot name it, which is the old surface's case.
  S.library = [{ id: `${REPO}@${REV_A}`, repo: REPO, revision: REV_A, files: [{ name: 'another.gguf', id: `${REPO}/${REV_A}/another.gguf` }] }];
  S.current = { repo: REPO, file: FILE, engine: 'llama_cpp' };
  S.cards.set(REPO, { repo: REPO, name: 'R', recommended: 0, files: [{ name: 'another.gguf', size_gb: 4, quant: 'q4', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false } }] });
  assert.equal(params.currentId(), '', 'the Prepare entry route naming the selection has no id and lands on tuning');
  await tuning.render();
  assert.match(viewEl.innerHTML, /tuning.this_models_files_arent_in/, 'the old tuning surface is drawn with its own message');
  assert.ok(viewEl.innerHTML.includes('id="profile-bar"'), 'with its profile bar and its own message');
  // Saving there writes the older settings.presets only; no launch file is asked for.
  await actions['tune-save'](btn(''));
  const presetWrites = calls.filter(([c, req]) => c === 'settings_set' && req?.patch && 'presets' in req.patch);
  assert.equal(presetWrites.length, 1, 'the options go to settings.presets');
  assert.ok(settings.presets[REPO]?.[FILE], 'under the selection repo and file');
  assert.equal(hubCalls.filter((c) => c.path === '/models/params').length, 0, 'no model launch file is written or read');
  assert.equal(calls.filter(([c]) => c === 'instance_start').length, 0, 'and nothing starts');
});

test('an unpinned current model still starts, with an undefined revision', async () => {
  setup();
  S.current = { repo: REPO, file: FILE, engine: 'llama_cpp' };
  await tuning.render();
  await actions['tune-start'](btn(''));
  const starts = calls.filter(([c]) => c === 'instance_start');
  assert.equal(starts.length, 1);
  assert.equal(starts[0][1].revision, undefined);
});
