// probe: does wrapping core.invoke work from the page, and does Enter on a disabled control move the engine?
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const ID = 'Qwen/Qwen3-8B-GGUF/main/Qwen3-8B-Q4_K_M.gguf';
const FILE = 'Qwen3-8B-Q4_K_M.gguf';
const ID_B = 'Qwen/Qwen3-4B-GGUF/main/Qwen3-4B-Q4_K_M.gguf';
const FILE_B = 'Qwen3-4B-Q4_K_M.gguf';
const enc = encodeURIComponent(ID);
const dir = path.join(WORK, 'tmp', `probeA-${Date.now()}`);
rmSync(dir, { recursive: true, force: true });
mkdirSync(path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ ui_language: 'en', library_root: path.join(dir, 'library'), library_roots: [path.join(dir, 'library')], library_root_chosen: true, onboarding: { done: true, step: 3, choices: { model: { repo: 'Qwen/Qwen3-8B-GGUF', file: FILE } } }, mock_fail: '' }, null, 2));
mkdirSync(path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
writeFileSync(path.join(dir, 'library.json'), JSON.stringify([
  { id: 'Qwen/Qwen3-8B-GGUF@main', repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', revision: 'main', source: 'download', path: path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'), files: [{ id: ID, name: FILE, size_gb: 4.92, hash_state: 'ok', kind: 'model' }], size_gb: 4.92, added_ms: 0 },
  { id: 'Qwen/Qwen3-4B-GGUF@main', repo: 'Qwen/Qwen3-4B-GGUF', name: 'Qwen3 4B', revision: 'main', source: 'download', path: path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-4B-GGUF', 'main'), files: [{ id: ID_B, name: FILE_B, size_gb: 2.5, hash_state: 'ok', kind: 'model' }], size_gb: 2.5, added_ms: 0 },
], null, 2));
writeFileSync(path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main', `${FILE}.launch.json`), JSON.stringify({ schemaVersion: 1, model: ID, engine: 'llama_cpp', context: 8192 }, null, 2) + '\n');
writeFileSync(path.join(dir, 'instance.json'), JSON.stringify({ state: 'running', repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', file: FILE, engine: 'llama_cpp', port: 18081, pid: 4242, vram_mb: 8600, ram_mb: 900, ctx: 8192, started_ms: 0, tok_s_hint: 42.0, message: null }));

const app = await launch({ port: 9304, data: dir, env: { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=9304 --force-device-scale-factor=1.5' } });
const { page } = app;
try {
  await page.waitForFunction(() => !!window.__plinth, null, { timeout: 30000 });
  const wrapped = await page.evaluate(() => {
    try {
      const core = window.__TAURI__.core;
      const inv = core.invoke;
      window.__cmds = [];
      core.invoke = (cmd, args) => { window.__cmds.push(cmd); return inv(cmd, args); };
      return getComputedStyle ? 'wrapped' : 'no';
    } catch (e) { return 'failed: ' + e.message; }
  });
  console.log('wrap', wrapped);
  console.log('dpr', await page.evaluate(() => window.devicePixelRatio));
  const desc = await page.evaluate(() => {
    const t = window.__TAURI__;
    const dCore = Object.getOwnPropertyDescriptor(t, 'core') || {};
    const core = t.core;
    const dInv = Object.getOwnPropertyDescriptor(core, 'invoke') || {};
    const dTauri = Object.getOwnPropertyDescriptor(window, '__TAURI__') || {};
    return { coreGet: !!dCore.get, coreWritable: dCore.writable, invWritable: dInv.writable, invGet: !!dInv.get, tauriWritable: dTauri.writable, frozen: Object.isFrozen(core) };
  });
  console.log('desc', JSON.stringify(desc));
  const probeWrap = await page.evaluate(async () => {
    let err = null;
    try { await window.__TAURI__.core.invoke('noop_probe', {}); } catch (e) { err = String(e && e.message || e); }
    return { cmds: window.__cmds.slice(), err, tauriSame: window.__TAURI__ === window.__TAURI__, keys: Object.keys(window.__cmds) };
  });
  console.log('probeWrap', JSON.stringify(probeWrap));
  await page.evaluate((h) => { location.hash = h; }, `#/models/params/${encodeURIComponent(ID_B)}`);
  await page.waitForFunction(() => !!document.querySelector('#h-params'), null, { timeout: 30000 });
  await page.waitForTimeout(1200);
  const before = await page.evaluate(() => ({ cmds: window.__cmds.slice(), inst: window.__plinth.S.instance.state, port: window.__plinth.S.instance.port }));
  console.log('after navigation', JSON.stringify(before));
  // focus the disabled save and press Enter
  await page.evaluate(() => document.querySelector('#params-save')?.focus());
  await page.keyboard.press('Enter');
  await page.waitForTimeout(700);
  const after = await page.evaluate(() => ({ cmds: window.__cmds.slice(), inst: window.__plinth.S.instance.state, port: window.__plinth.S.instance.port, hash: location.hash }));
  console.log('after Enter', JSON.stringify(after));
} finally { await app.close(); }
