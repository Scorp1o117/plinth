import assert from 'node:assert/strict';
import { test } from 'node:test';

const noop = () => {};
const pending = new Map();
const listeners = new Map();
const calls = [];
globalThis.window = {
  addEventListener: noop,
  __TAURI__: {
    core: { invoke: async (cmd) => {
      calls.push(cmd);
      if (pending.has(cmd)) return pending.get(cmd);
      if (cmd === 'instance_status') return { instance: { state: 'stopped' } };
      if (cmd === 'gateway_status') return { listening: true };
      if (cmd === 'settings_get') return {};
      if (cmd === 'library_list') return [];
      return {};
    } },
    event: { listen: async (event, fn) => { listeners.set(event, fn); return noop; } },
  },
};
globalThis.document = { addEventListener: noop };
const { init, S, subscribe } = await import('../ui/js/store.js');
const tick = () => new Promise((resolve) => setImmediate(resolve));

for (const [command, result, stateKey] of [
  ['engine_list', [{ id: 'llama_cpp' }], 'engines'],
  ['engine_scan_list', { folders: ['D:/engines'], env: [] }, 'engineScan'],
  ['logs_tail', [{ ts_ms: 1, level: 'info', source: 'app', text: 'started' }], 'logs'],
]) {
  test(`initializes with ${command} still pending and publishes the result later`, async () => {
    let release;
    pending.set(command, new Promise((resolve) => { release = resolve; }));
    // Defaults for the two other replies must have their real response shapes.
    const defaults = { engine_list: [], engine_scan_list: { folders: [], env: [] }, logs_tail: [] };
    for (const [cmd, value] of Object.entries(defaults)) {
      if (cmd !== command) pending.set(cmd, Promise.resolve(value));
    }
    let ready = false;
    const changes = [];
    const unsubscribe = subscribe((event) => changes.push(event));
    const task = init().then(() => { ready = true; });
    try {
      await tick();
      assert.equal(ready, true, `init must not wait for ${command}`);
      assert.equal(S.gateway.listening, true);
      assert.ok(calls.includes(command));
      assert.ok(listeners.has('task://progress'));
      release(result);
      await tick();
      assert.deepEqual(S[stateKey], result);
      assert.ok(changes.includes(stateKey === 'logs' ? 'log-history' : 'refresh'));
    } finally {
      release(result);
      await task;
      await tick();
      pending.clear();
      calls.length = 0;
      unsubscribe();
    }
  });
}

test('a slow initial log snapshot preserves new live events without duplicating ones already included', async () => {
  let finish;
  const covered = { ts_ms: 10, level: 'info', source: 'app', text: 'included' };
  const next = { ts_ms: 11, level: 'info', source: 'app', text: 'after snapshot' };
  pending.set('logs_tail', new Promise((resolve) => { finish = resolve; }));
  try {
    await init();
    await tick();
    listeners.get('log://line')({ payload: covered });
    listeners.get('log://line')({ payload: next });
    finish([covered]);
    await tick();
    assert.deepEqual(S.logs, [covered, next]);
  } finally {
    finish([covered]);
    pending.clear();
  }
});

test('optional read errors do not reject startup, while gateway errors still do', async () => {
  const warnings = [];
  const warn = console.warn;
  console.warn = (text, part) => warnings.push([text, part]);
  const fail = (cmd) => ({ then(_ok, reject) { reject(new Error(`${cmd} unavailable`)); } });
  pending.set('engine_list', fail('engine_list'));
  pending.set('logs_tail', fail('logs_tail'));
  try {
    await init();
    await tick();
    assert.deepEqual(warnings.filter(([scope]) => scope === 'startup:').map(([, part]) => part).sort(), ['engines', 'logs']);
    pending.set('gateway_status', fail('gateway_status'));
    await assert.rejects(init(), /gateway_status unavailable/);
  } finally {
    pending.clear();
    console.warn = warn;
  }
});

test('discovery adds the pack action to an open model detail after its probe, without replacing the dialog', async () => {
  window.matchMedia = () => ({ matches: true });
  globalThis.location = { hash: '#/models/find' };
  const stub = { style: { setProperty() {} }, classList: { add() {}, remove() {} },
    querySelectorAll: () => [], getAnimations: () => [], matches: () => false };
  let packSlot;
  let html = '', paints = 0;
  const dlg = { ...stub, open: false, showModal() { this.open = true; },
    get textContent() { return this.innerHTML.replace(/<[^>]*>/g, ''); },
    get innerHTML() { return html; },
    set innerHTML(value) {
      html = value;
      paints++;
      packSlot = value.includes('data-detail-pack') ? { hidden: value.includes('data-detail-pack hidden'), innerHTML: '' } : null;
    },
    querySelector: (sel) => sel === '[data-detail-pack]' ? packSlot : null };
  const view = { ...stub, innerHTML: '' };
  Object.assign(document, {
    documentElement: { lang: 'en', style: { setProperty() {} } },
    querySelector: (sel) => sel === '#dlg-model' ? dlg : sel.startsWith('[data-view=') ? view : null,
    querySelectorAll: () => [],
  });
  const models = await import('../ui/js/screens/models.js');
  const repo = 'SC117/Qwen4-35B-A3B-abliterated';
  const file = 'Qwen4-35B-A3B-abliterated-Q4_K_M.gguf';
  S.cards.set(repo, { repo, name: 'Qwen4-35B-A3B-abliterated', recommended: 0, engines: ['basalt'],
    files: [{ name: file, size_gb: 21, quant: 'Q4_K_M', verdict: { level: 'smooth', engine: 'basalt', ctx: 8192, vram_gb: 16, ram_gb: 32 } }] });
  S.library = [{ repo, files: [{ name: file, size_gb: 21 }] }];
  S.engines = [];
  pending.set('hub_probe', Promise.resolve({ header_bytes_read: 100, weights_downloaded_bytes: 0 }));
  const engineAnswer = [{ id: 'basalt', native_pack: { known: true, size_bytes: 34000000000,
    file: 'Qwen4-35B-A3B-abliterated-NVFP4.basalt', repo: 'SC117/Qwen4-35B-A3B-abliterated-Basalt' } }];
  let release;
  pending.set('engine_list', new Promise((resolve) => { release = resolve; }));
  pending.set('logs_tail', Promise.resolve([]));
  pending.set('engine_scan_list', Promise.resolve({ folders: [], env: [] }));
  const off = subscribe((event) => {
    if (event === 'refresh' || event === 'engine-discovery') models.update(event);
  });
  try {
    await init();
    S.library = [{ repo, files: [{ name: file, size_gb: 21 }] }];
    models.actions['model-detail']({ dataset: { repo } });
    await tick();
    assert.equal(dlg.open, true);
    assert.doesNotMatch(dlg.innerHTML, /data-action="pack-see"/);
    const before = paints;
    release(engineAnswer);
    await tick();
    assert.match(packSlot?.innerHTML ?? '', /data-action="pack-see"/);
    assert.equal(packSlot.hidden, false);
    assert.equal(paints, before, 'does not replace the dialog or its selection');
  } finally {
    release(engineAnswer);
    await tick();
    pending.clear();
    off();
  }
});
