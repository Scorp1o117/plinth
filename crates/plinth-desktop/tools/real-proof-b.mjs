// Proof (b): "I already have model files". Import a local folder (hardlinks, no copy), start it once on llama.cpp from the
// app, send one short chat, stop. Usage: node tools/real-proof-b.mjs   (env: PLINTH_PROOF_DIR, PLINTH_MODEL_DIR, PLINTH_ENGINE_SCAN, PLINTH_PLAYWRIGHT_FROM)
import { mkdirSync, writeFileSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/real');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const profile = `${base}/desk-profile-b`;
const lib = `${base}/desk-lib-b`;
const model = process.env.PLINTH_MODEL_DIR || `${WORK_WIN}\\models\\SC117\\Qwen4-35B-A3B-abliterated-UD-GGUF`;
mkdirSync(profile, { recursive: true });
mkdirSync(lib, { recursive: true });
if (!existsSync(`${profile}/settings.json`)) {
  writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib.replace(/\//g, '\\')], active_library: lib.replace(/\//g, '\\'), endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
  writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 0, choices: {} } }));
}
const scan = process.env.PLINTH_ENGINE_SCAN || `${WORK_WIN}\\local-inference-manager\\data\\engines`;
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const app = await launch({ data: profile, env: { PLINTH_ENGINE_SCAN: scan } });
const { page } = app;
const shot = (n) => page.screenshot({ path: `${shots}/b-${n}.png` });
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const click = (action, sel = '') => page.locator(`[data-action="${action}"]${sel}`).first().click();
try {
  await page.waitForTimeout(2500);
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForSelector('#imp-path', { timeout: 20000 });
  await page.fill('#imp-path', model);
  await click('imp-scan');
  await page.waitForSelector('[data-action="imp-add"]', { timeout: 60000 });
  await shot('01-import-scan');
  say('scan:', (await page.evaluate(() => document.querySelector('.imp-res')?.innerText || '')).replace(/\s+/g, ' '));
  await click('imp-add');
  for (let i = 0; i < 6; i++) { await page.waitForTimeout(5000); say('import progress:', (await page.evaluate(() => document.querySelector('.imp-prog')?.innerText || '(none)')).replace(/\s+/g, ' ')); if (i === 1) await shot('01b-importing'); }
  await page.waitForSelector('[data-action="imp-use"]', { timeout: 1500000 });
  await shot('02-imported');
  say('imported:', JSON.stringify((await inv('library_list')).map((l) => ({ repo: l.repo, source: l.source, files: l.files.length, size_gb: +l.size_gb.toFixed(2) }))));
  await click('imp-use');
  await page.waitForSelector('#btn-run', { timeout: 60000 });
  await page.waitForTimeout(2500);
  await shot('03-prepare-plan');
  // Guard: this proof must not download anything. The plan for the imported folder has to be pure reuse.
  const plan = await inv('prepare_plan', { req: { repo: 'local/' + path.basename(model), file: null, engine: 'llama_cpp', library_root: null } });
  say('plan:', JSON.stringify({ download_gb: plan.download_gb, reuse_gb: plan.reuse_gb, ok: plan.ok, root: plan.library_root }));
  if (plan.download_gb > 0.5) throw new Error('refusing to start: the plan would download ' + plan.download_gb + ' GB');
  await click('prep-run', '[data-mode="prepare_and_start"]');
  say('start clicked');
  const deadline = Date.now() + 8 * 60_000;
  for (;;) {
    const st = (await inv('instance_status')).instance;
    if (st.state === 'running' || st.state === 'error' || Date.now() > deadline) { say('instance:', JSON.stringify(st)); break; }
    await page.waitForTimeout(3000);
  }
  await shot('04-running');
  say('launch:', (await inv('instance_status')).launch_spec);
  await page.evaluate(() => { location.hash = '#/chat'; });
  await page.waitForSelector('#chat-in', { timeout: 20000 });
  await page.fill('#chat-in', '用一句话说你是谁。');
  await click('chat-send');
  await page.waitForFunction(() => document.getElementById('chat-send')?.dataset.action === 'chat-send' && document.querySelectorAll('#chat-list .msg').length >= 2, null, { timeout: 240000 });
  await page.waitForTimeout(800);
  await shot('05-chat');
  say('chat:', (await page.evaluate(() => document.getElementById('chat-list').innerText + ' | ' + document.getElementById('chat-stats').innerText)).replace(/\s+/g, ' '));
  say('gateway:', JSON.stringify(await inv('gateway_status')));
  await inv('instance_stop');
  await page.waitForTimeout(6000);
  say('after stop:', JSON.stringify((await inv('instance_status')).instance.state));
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(800);
  await shot('06-stopped');
  say('logs:\n' + (await inv('logs_tail', { req: { n: 40 } })).filter((l) => l.source !== 'engine').map((l) => `${l.source}: ${l.text}`).join('\n'));
} catch (e) {
  say('FAILED', e.message);
  await shot('failed').catch(() => {});
  console.log(app.logs.slice(-10).join('\n'));
}
try { await inv('instance_stop'); await page.waitForTimeout(3000); } catch { /* ignore */ }
await app.close(true);
