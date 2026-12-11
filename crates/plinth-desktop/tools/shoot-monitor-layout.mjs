// Layout screenshots on the real backend with a small model (Qwen3-0.6B Q8_0): the monitor page with live numbers and a
// filled history, and the workspace with a running model. Rows of cards are audited like in shoot-layout.mjs.
//   node tools/shoot-monitor-layout.mjs <outDir>      build first: cargo build -p plinth-desktop --features custom-protocol
// Needs >= 8 GB free RAM and no cargo build running. Library from monitor-lib.ps1 (hardlinks only).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { AUDIT } from './layout-audit.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '../screenshots/layout');
mkdirSync(out, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const work = `${base}/layout-real`;
const profile = `${base}/layout-profile`;
const lib = `${WORK_WIN}\\monitor-test-library`;
const MODEL = { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf' };
const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const free = Number(ps('[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB,2)').replace(',', '.'));
const cargo = ps('(Get-Process cargo,rustc -ErrorAction SilentlyContinue | Measure-Object).Count');
if (free < 8 || cargo !== '0') { console.log(`free RAM ${free} GB, cargo/rustc processes ${cargo}: not starting a model (need >= 8 GB free and no build)`); process.exit(3); }

rmSync(work, { recursive: true, force: true }); mkdirSync(work, { recursive: true });
rmSync(profile, { recursive: true, force: true }); mkdirSync(profile, { recursive: true });
if (!existsSync(`${lib}\\models`)) console.log(execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'monitor-lib.ps1'), '-Lib', lib], { encoding: 'utf8' }).trim());
rmSync(`${lib}\\metrics`, { recursive: true, force: true });
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} }, current_model: { ...MODEL, engine: 'llama_cpp' } }));

const app = await launch({ data: profile, port: 9341, env: { PLINTH_ENGINE_SCAN: `${lib}\\engines\\llama_cpp`, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const shotT = async (name) => {
  for (const t of ['light', 'dark']) {
    await theme(t); await page.waitForTimeout(350);
    const { sh, ch } = await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; return { sh: m.scrollHeight, ch: m.clientHeight }; });
    const n = Math.min(4, Math.ceil((sh - 4) / ch));
    for (let p = 0; p < n; p++) {
      await page.evaluate((y) => { document.getElementById('main').scrollTop = y; }, p * (ch - 80)); await page.waitForTimeout(150);
      await page.screenshot({ path: `${out}/${name}${n > 1 ? `-${p + 1}` : ''}-${t}.png` });
    }
    await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
  }
  await theme('light');
};
const audit = async (label) => { const r = await page.evaluate(AUDIT); console.log(`AUDIT ${label}: ${r.length ? '\n  ' + r.join('\n  ') : 'ok'}`); };
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await page.waitForTimeout(2500);
  await page.evaluate((m) => window.__TAURI_INTERNALS__.invoke('instance_start', { req: { repo: m.repo, file: m.file, engine: 'llama_cpp', preset: null } }), MODEL);
  await page.waitForFunction(() => window.__plinth.S.instance.state === 'running', null, { timeout: 120000 });
  await page.waitForTimeout(2500);
  const alias = await page.evaluate(() => window.__plinth.S.instance.name);
  // no request yet: the two small charts show the same empty-state line as the history
  await go('monitor'); await page.waitForTimeout(1500); await audit('monitor-live-empty'); await shotT('real-monitor-live-empty');
  for (const q of ['Say hello in five words.', 'Name three colours.', 'What is 12 times 12? Answer with the number only.']) {
    writeFileSync(`${work}/b.json`, JSON.stringify({ model: alias, messages: [{ role: 'user', content: q }], max_tokens: 40, chat_template_kwargs: { enable_thinking: false } }));
    execFileSync('curl.exe', ['-s', '-m', '60', '-X', 'POST', 'http://127.0.0.1:17870/v1/chat/completions', '-H', 'Content-Type: application/json', '--data-binary', `@${work}/b.json`], { encoding: 'utf8' });
  }
  await page.waitForTimeout(2500);
  await go('monitor'); await page.waitForTimeout(1500);
  await audit('monitor-live'); await shotT('real-monitor-live');
  await go('monitor/logs'); await page.waitForTimeout(2000);
  await audit('monitor-logs-history'); await shotT('real-monitor-logs-history');
  await go('workspace'); await page.waitForTimeout(800);
  await audit('workspace-running'); await shotT('real-workspace-running');
  await go('prepare/config'); await audit('prepare-config-running'); await shotT('real-prepare-config-running');
  await go('monitor/logs'); await page.waitForTimeout(800); await audit('monitor-logs'); await shotT('real-monitor-logs');
  await page.setViewportSize({ width: 1600, height: 900 }); await page.waitForTimeout(300);
  await go('workspace'); await page.waitForTimeout(800); await audit('workspace-running-1600x900'); await shotT('real-workspace-running-1600x900');
  await go('monitor'); await page.waitForTimeout(800); await audit('monitor-live-1600x900'); await shotT('real-monitor-live-1600x900');
} finally {
  console.log(app.logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors');
  await app.close();
}
