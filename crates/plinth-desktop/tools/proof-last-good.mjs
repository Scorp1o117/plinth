// Windows, two debug builds: cargo build -p plinth-engines --example fake_llama_server
// and cargo build -p plinth-desktop --features custom-protocol. See drive.mjs for Playwright.
// A real desktop and loopback supervisor with only a 4 KiB GGUF header and the test double.
import { fileURLToPath } from 'node:url';
import { cpSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import assert from 'node:assert/strict';
import path from 'node:path';
import { launch } from './drive.mjs';
assert.equal(process.platform, 'win32');
assert.ok(!process.env.PLINTH_EXE && !process.env.PLINTH_CRED_TARGET, 'Use the checkout build and throwaway credentials');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const scratch = path.join(root, 'tmp');
mkdirSync(scratch, { recursive: true });
async function free() {
  const s = net.createServer();
  await new Promise((ok) => s.listen(0, '127.0.0.1', ok));
  const p = s.address().port;
  await new Promise((ok) => s.close(ok));
  return p;
}
const base = mkdtempSync(path.join(scratch, 'last-good-')),
  lib = path.join(base, 'library'),
  data = path.join(base, 'data');
const port = await free(),
  gateway_port = await free();
assert.notEqual(port, gateway_port);
const build = path.join(lib, 'engines/llama_cpp/b100-cpu'),
  repo = 'org/tiny-GGUF',
  file = 'tiny-Q4.gguf',
  dir = path.join(lib, 'models', repo, 'main');
for (const d of [build, data, dir]) mkdirSync(d, { recursive: true });
copyFileSync(path.join(root, 'target/debug/examples/fake_llama_server.exe'), path.join(build, 'llama-server.exe'));
const mode = (m) => writeFileSync(path.join(build, 'fake.txt'), 'build=100\nmode=' + m + '\n');
mode('ok');
const save = (dir, name, o) => writeFileSync(path.join(dir, name), JSON.stringify(o));
save(build, 'engine.json', {
  engine: 'llama_cpp',
  version: 'b100',
  backend: 'cpu',
  commit: null,
  mode: 'downloaded',
  external_dir: null,
  imported_from: null,
  created_at: '2026-01-01T00:00:00.000Z',
});
const buf = Buffer.alloc(4096);
buf.write('GGUF');
buf.writeUInt32LE(3, 4);
buf.writeBigUInt64LE(1n, 16);
// v3, no tensors and a single string metadata field.
const key = 'general.architecture';
buf.writeBigUInt64LE(BigInt(key.length), 24);
buf.write(key, 32);
buf.writeUInt32LE(8, 32 + key.length);
buf.writeBigUInt64LE(5n, 36 + key.length);
buf.write('llama', 44 + key.length);
writeFileSync(path.join(dir, file), buf);
save(data, 'settings.json', {
  schema: 1,
  library_roots: [lib],
  active_library: lib,
  gateway_port,
  language: 'en',
  telemetry: false,
});
save(data, 'desktop-ui.json', {
  theme: 'light',
  ui_language: 'en',
  onboarding: { done: true },
  notifications: false,
  update_mode: 'manual',
  hf_update_check: false,
});
const { page, close } = await launch({
  data,
  port,
  env: {
    PLINTH_LEGACY_DIR: path.join(base, 'legacy'),
    PLINTH_ENGINE_SCAN: path.join(base, 'empty'),
    PLINTH_RUN_KEY: 'Software\\PlinthFixtureGood' + port,
    PLINTH_CHECK_DELAY_SECS: '99999',
    PLINTH_MAX_NEW_BYTES: '10000000',
    PLINTH_WORK: base,
    NO_PROXY: 'localhost,127.0.0.1',
    HTTPS_PROXY: 'http://127.0.0.1:1',
    HTTP_PROXY: 'http://127.0.0.1:1',
  },
});
const invoke = (cmd, req) => page.evaluate(([cmd, req]) => window.__TAURI_INTERNALS__.invoke(cmd, req ? { req } : {}), [cmd, req]);
const inst = async () => (await invoke('instance_status')).instance;
const until = async (test) => {
  for (let i = 0; i < 130; i++) {
    if (await test()) return;
    await page.waitForTimeout(200);
  }
  throw Error('Timeout: ' + (await inst()).state);
};
const stop = async () => {
  await invoke('instance_stop');
  await until(async () => (await inst()).state === 'stopped');
};
const start = async (ctx, fail = false) => {
  await invoke('instance_start', { repo, file, engine: 'llama_cpp', preset: { ctx } });
  await until(async () => {
    const s = await inst();
    if (s.state === 'error' && !fail) throw Error(JSON.stringify(s.message));
    return s.state === (fail ? 'error' : 'running');
  });
};
const history = path.join(data, 'last-good');
const snap = () =>
  readFileSync(
    path.join(
      history,
      readdirSync(history).find((x) => x.endsWith('.json')),
    ),
    'utf8',
  );
const set = (ctx) => invoke('settings_set', { patch: { presets: { [repo]: { [file]: { ctx } } } } });
try {
  await page.waitForFunction(() => window.__plinth?.S?.settings?.library_root);
  assert.equal((await invoke('settings_get')).library_root, lib);
  assert.ok((await invoke('engine_list')).some((e) => e.id === 'llama_cpp' && e.installed));
  await set(2048);
  await start(2048);
  assert.equal((await inst()).ctx, 2048);
  const first = snap();
  assert.equal(JSON.parse(first).record.values.context, 2048);
  console.log('ready 2048 recorded');
  await stop();
  await set(4096);
  mode('model_crash');
  await start(4096, true);
  assert.equal(snap(), first);
  console.log('failed 4096 preserved prior record');
  mode('ok');
  await page.evaluate(async () => {
    const m = await import('/js/store.js');
    await m.refresh(['settings', 'library', 'instance']);
    location.hash = '#/models/downloaded';
  });
  page.setDefaultTimeout(6000);
  const open = page.locator('[data-action="asset-last-good"]'),
    panel = page.locator('#dlg-last-good'),
    confirm = panel.locator('[data-confirm]');
  await open.click();
  await confirm.waitFor();
  const diff = await panel.innerText();
  assert.ok(diff.includes('4096') && diff.includes('2048'));
  await confirm.click();
  await page.waitForFunction(() => document.querySelector('#dlg-last-good [data-confirm]')?.textContent.includes('Undo'));
  assert.equal((await inst()).state, 'error');
  await confirm.click();
  await page.waitForFunction(() => document.querySelector('#dlg-last-good')?.innerText.includes('Undone'));
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'detached' });
  const stage = async () => {
    await open.click();
    await confirm.click();
    await page.waitForFunction(() => document.querySelector('#dlg-last-good [data-confirm]')?.textContent.includes('Undo'));
    await page.keyboard.press('Escape');
    await panel.waitFor({ state: 'detached' });
  };
  // Clear the previous error before observing a new asynchronous start.
  await stop();
  await stage();
  const settingsFile = path.join(data, 'desktop-ui.json');
  const original = readFileSync(settingsFile, 'utf8');
  const changed = JSON.parse(original);
  changed.presets[repo][file].ctx = 8192;
  save(data, 'desktop-ui.json', changed);
  await start(4096, true);
  assert.equal(snap(), first);
  assert.equal(JSON.parse(readFileSync(settingsFile, 'utf8')).presets[repo][file].ctx, 8192);
  console.log('external edit refused stale confirmation and preserved both files');
  await stop();
  writeFileSync(settingsFile, original);
  await stage();
  await start(4096);
  assert.equal((await inst()).ctx, 2048);
  console.log('actual UI preview, apply, undo, confirm; next start restored 2048');
  await stop();
  await start(4096);
  assert.equal((await inst()).ctx, 4096);
  assert.equal((await invoke('settings_get')).presets[repo][file].ctx, 4096);
  console.log('following start retained normal 4096');
  const resident = await inst();
  const good = snap();
  await set(8192);
  await stage();
  const outside = JSON.parse(readFileSync(settingsFile, 'utf8'));
  outside.presets[repo][file].ctx = 16384;
  save(data, 'desktop-ui.json', outside);
  await assert.rejects(invoke('instance_switch', { repo, file, engine: 'llama_cpp', preset: { ctx: 8192 } }));
  const after = await inst();
  assert.equal(after.state, 'running');
  assert.equal(after.pid, resident.pid);
  assert.equal(after.port, resident.port);
  assert.equal((await fetch('http://127.0.0.1:' + after.port + '/health')).ok, true);
  assert.equal(snap(), good);
  assert.equal(JSON.parse(readFileSync(settingsFile, 'utf8')).presets[repo][file].ctx, 16384);
  console.log('stale switch kept the original process healthy and preserved the external edit');
  // A download-only run may activate another library while the old resident serves.
  const other = path.join(base, 'other');
  const next = 'org/second-GGUF';
  const target = path.join(other, 'models', next, 'main');
  mkdirSync(target, { recursive: true });
  cpSync(build, path.join(other, 'engines/llama_cpp/b100-cpu'), { recursive: true });
  await invoke('settings_set', { patch: { library_root: other } });
  const switchToNew = () => invoke('instance_switch', { repo: next, file, engine:'llama_cpp', preset:{ctx:2048} });
  await assert.rejects(switchToNew());
  assert.equal((await inst()).pid, resident.pid);
  assert.equal((await fetch('http://127.0.0.1:' + resident.port + '/health')).ok, true);
  writeFileSync(path.join(target, file), buf);
  await switchToNew();
  const replacement = await inst();
  assert.equal(replacement.state, 'running');
  assert.equal(replacement.repo, next);
  assert.equal((await fetch('http://127.0.0.1:' + replacement.port + '/health')).ok, true);
  console.log('cross-library refusal kept resident healthy, then switched to the verified second library');
  await stop();
} finally {
  try {
    if ((await inst()).state === 'running') await stop();
  } finally {
    await close(true);
    rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
  }
}
