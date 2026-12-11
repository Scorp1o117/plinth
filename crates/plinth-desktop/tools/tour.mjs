// Walks every screen of the app on the mock backend (discover, prepare, run, chat, tuning, assets, logs, help,
// import, error states) and screenshots them.  node tools/tour.mjs <outDir> [W H] [dark]
import { mkdirSync, writeFileSync, mkdtempSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/t`;
const W = +(process.argv[3] || 1280), H = +(process.argv[4] || 800), dark = process.argv[5] === 'dark';
mkdirSync(out, { recursive: true });
const tag = `${W}x${H}${dark ? '-dark' : ''}`;
const app = await launch();
const { page } = app;
const shot = async (name, full = false) => { await page.waitForTimeout(650); await page.screenshot({ path: `${out}/${name}-${tag}.png`, fullPage: full }); };
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(500); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const run = async () => {
  await page.setViewportSize({ width: W, height: H });
  await page.waitForTimeout(2000);
  await click('#onb [data-action="onb-skip"]');
  await page.waitForTimeout(400);
  if (dark) await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });

  // empty states
  await go('workspace'); await shot('01-workspace-empty');
  await go('models/find'); await shot('02-models-recommended');
  await click('[data-action="models-tier"][data-gb="8"], [data-action="models-tier"] >> nth=1'); await shot('02-models-tier-8gb');
  await click('[data-action="models-tab"] >> nth=1'); await shot('02-models-trending');
  await go('prepare'); await shot('03-prepare-empty');
  await go('chat'); await shot('04-chat-no-model');
  await go('prepare/config'); await shot('05-tuning-no-model');
  await go('models/downloaded'); await shot('06-assets');
  await go('monitor/logs'); await shot('07-logs');
  await go('help'); await shot('08-help');
  await click('[data-action="help-toggle"] >> nth=0'); await shot('08-help-term-open');

  // discover: search, verdicts, detail dialog
  await go('models/find');
  await page.fill('#q', 'llama'); await click('[data-action="models-search"]'); await shot('02-models-search-llama');
  await page.fill('#q', 'huggingface.co/demo/ExoticArch-8B-GGUF'); await click('[data-action="models-search"]'); await shot('02-models-unsupported');
  await page.fill('#q', 'huggingface.co/bartowski/Llama-3.3-70B-Instruct-GGUF'); await click('[data-action="models-search"]'); await shot('02-models-too-big');
  await click('[data-action="model-detail"] >> nth=0'); await shot('02-model-detail');
  await page.keyboard.press('Escape');
  await page.fill('#q', 'Qwen2.5-7B'); await click('[data-action="models-search"]');
  await click('[data-action="model-use"] >> nth=0'); await page.waitForTimeout(500);
  await shot('03-prepare-plan');

  // prepare: normal run
  await click('[data-action="prep-run"]');
  await page.waitForTimeout(1600); await shot('03-prepare-running');
  await page.waitForFunction(() => window.__plinth.S.run?.finished, null, { timeout: 120000 });
  await shot('03-prepare-done');
  await go('workspace'); await shot('01-workspace-running');
  await go('chat');
  await page.fill('#chat-in, textarea', '用三句话介绍一下你自己。'); await click('[data-action="chat-send"]');
  await page.waitForTimeout(1200); await shot('04-chat-streaming');
  await page.waitForFunction(() => !window.__plinth.S.chat.busy, null, { timeout: 60000 }); await shot('04-chat-done');
  await go('prepare/config'); await shot('05-tuning');
  await go('models/downloaded'); await shot('06-assets-with-model');
  await go('monitor/logs'); await shot('07-logs-with-lines');

  // import
  const dir = mkdtempSync(path.join(`${WORK}/tmp`, 'imp-'));
  writeFileSync(path.join(dir, 'Qwen2.5-3B-Instruct-Q4_K_M.gguf'), Buffer.from('GGUF\x03\0\0\0'));
  await go('models/find'); await page.fill('#imp-path', dir); await click('[data-action="imp-scan"]'); await shot('02-models-import-found');

  // errors (mock failure switch, once each; a different model each time so nothing is already on disk)
  const cases = [['download_all', 'Qwen2.5-0.5B', '03-prepare-error-download'], ['space', 'Llama-3.2', '03-prepare-error-space'], ['start', 'gemma', '03-prepare-error-start'], ['download', 'Qwen2.5-Coder', '03-prepare-mirror-switch']];
  for (const [k, q, n] of cases) {
    await page.evaluate((k) => window.__plinth.api.setSettings({ mock_fail: k }), k);
    await page.evaluate(() => window.__plinth.api.stop());
    await go('models/find'); await page.fill('#q', q); await click('[data-action="models-search"]');
    await click('[data-action="model-use"] >> nth=0'); await page.waitForTimeout(700);
    if (k === 'space') { await shot('03-prepare-space-warning'); continue; }
    await click('[data-action="prep-run"]');
    if (k === 'download') await page.waitForTimeout(2400);
    else await page.waitForFunction(() => { const r = window.__plinth.S.run; return r && (r.error || r.finished); }, null, { timeout: 60000 });
    await shot(n);
  }};
try { await run(); } catch (e) { console.log('FAILED:', e.message.split('\n')[0]); await shot('zz-failure').catch(() => {}); }
console.log(app.logs.join('\n') || 'no console output');
await app.close();
