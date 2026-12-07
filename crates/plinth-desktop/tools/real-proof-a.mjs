// Proof (a): onboarding end to end on a fresh test profile and library, with a real small download, a real llama.cpp
// start (an existing build is hardlinked, not downloaded) and a chat in the app, then an OpenAI request from outside.
// Usage: node tools/real-proof-a.mjs   (env: PLINTH_PROOF_DIR, PLINTH_ENGINE_SCAN, PLINTH_PLAYWRIGHT_FROM)
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/real');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const profile = `${base}/desk-profile-a`;
const lib = `${base}/desk-lib-a`;
mkdirSync(profile, { recursive: true });
mkdirSync(lib, { recursive: true });
if (!existsSync(`${profile}/settings.json`)) {
  writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib.replace(/\//g, '\\')], active_library: lib.replace(/\//g, '\\'), endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
}
const REPO = process.env.PLINTH_PROOF_REPO || 'Qwen/Qwen2.5-0.5B-Instruct-GGUF';
const scan = process.env.PLINTH_ENGINE_SCAN || `${WORK_WIN}\\local-inference-manager\\data\\engines`;
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);

const app = await launch({ data: profile, env: { PLINTH_ENGINE_SCAN: scan } });
const { page } = app;
const shot = (n) => page.screenshot({ path: `${shots}/a-${n}.png` });
const click = async (action, sel = '') => { await page.locator(`[data-action="${action}"]${sel}`).first().click(); };
const nextOk = () => page.evaluate(() => document.getElementById('onb-next')?.getAttribute('aria-disabled') !== 'true');
try {
  await page.waitForSelector('#onb-t', { timeout: 20000 });
  await shot('01-welcome');
  await click('onb-next'); await page.waitForTimeout(800); await shot('02-hardware');
  await click('onb-next'); await page.waitForTimeout(1500);
  await page.waitForSelector('[data-action="onb-pick"]', { timeout: 30000 });
  await shot('03-starters');
  await page.fill('#onb-q', REPO);
  await click('onb-search');
  await page.waitForSelector(`[data-action="onb-pick"][data-repo="${REPO}"]`, { timeout: 60000 });
  await shot('04-search');
  const info = await page.evaluate((r) => document.querySelector(`[data-action="onb-pick"][data-repo="${r}"]`).innerText, REPO);
  say('search result:', info.replace(/\s+/g, ' '));
  await click('onb-pick', `[data-repo="${REPO}"]`);
  await page.waitForFunction(() => document.querySelector('.pick.sel') && !document.getElementById('onb-next')?.getAttribute('aria-disabled')?.includes('true'), null, { timeout: 60000 });
  const sel = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('settings_get').then((s) => s.current_model));
  say('chosen:', JSON.stringify(sel));
  await shot('05-picked');
  await click('onb-next'); await page.waitForTimeout(1500); await shot('06-location');
  await click('onb-next'); await page.waitForTimeout(800);
  await click('onb-run'); say('prepare started');
  await page.waitForTimeout(6000); await shot('07-downloading');
  const deadline = Date.now() + 15 * 60_000;
  let n = 0;
  while (Date.now() < deadline) {
    const body = await page.evaluate(() => document.getElementById('onb-body')?.innerText || '');
    const errText = await page.evaluate(() => [...document.querySelectorAll('#onb-body .err-block')].map((e) => e.innerText).join(' | '));
    if (errText) { await shot('err'); say('ERROR on screen:', errText.replace(/\s+/g, ' ').slice(0, 600)); break; }
    if (await page.evaluate(() => document.querySelector('#onb-t')?.innerText.includes('试着聊'))) break;
    if (n++ % 8 === 0) { await shot(`08-progress-${String(n).padStart(3, '0')}`); say('progress:', (await page.evaluate(() => document.querySelector('#onb-run .run-block')?.innerText || '')).replace(/\s+/g, ' ').slice(0, 220)); }
    await page.waitForTimeout(2500);
  }
  await page.waitForSelector('#onb-in:not([disabled])', { timeout: 60000 });
  await shot('09-chat-ready');
  say('instance:', JSON.stringify(await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('instance_status'))));
  await page.fill('#onb-in', '用一句话介绍一下你自己。');
  await click('onb-send');
  await page.waitForFunction(() => document.getElementById('onb-send')?.dataset.action === 'onb-send' && document.querySelectorAll('#onb-list .msg').length >= 2, null, { timeout: 120000 });
  await page.waitForTimeout(800);
  await shot('10-chat-reply');
  const chat = await page.evaluate(() => document.getElementById('onb-list').innerText + '\n' + (document.getElementById('onb-stats')?.innerText || ''));
  say('in-app chat:', chat.replace(/\s+/g, ' '));
  // from outside the app
  const body = JSON.stringify({ model: 'plinth', messages: [{ role: 'user', content: 'Say "pong" and nothing else.' }], max_tokens: 16, chat_template_kwargs: { enable_thinking: false } });
  writeFileSync(`${base}/proof-a-req.json`, body);
  const out = execFileSync('curl.exe', ['-s', '-m', '60', '-X', 'POST', 'http://127.0.0.1:17870/v1/chat/completions', '-H', 'Content-Type: application/json', '--data-binary', `@${base}/proof-a-req.json`], { encoding: 'utf8' });
  say('curl reply:', out);
  writeFileSync(`${base}/proof-a-curl.json`, out);
  say('models:', execFileSync('curl.exe', ['-s', '-m', '20', 'http://127.0.0.1:17870/v1/models'], { encoding: 'utf8' }));
  say('gateway:', JSON.stringify(await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('gateway_status'))));
  await click('onb-next'); await page.waitForTimeout(800); await shot('11-connect');
  say('logs:\n' + (await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('logs_tail', { req: { n: 60 } }))).map((l) => `${l.source}: ${l.text}`).join('\n'));
} catch (e) {
  say('FAILED', e.message);
  await shot('failed').catch(() => {});
  console.log(app.logs.join('\n'));
}
if (process.env.PLINTH_KEEP !== '1') {
  try { await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('instance_stop')); await page.waitForTimeout(4000); } catch { /* ignore */ }
}
await app.close(true);
