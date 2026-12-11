// Proof of issue #39 part 2: a parent folder is listed as the models it holds, the person ticks which ones to import,
// and each one lands in the library as its own model.
//
//   node tools/proof-import-groups.mjs
//
// A throw-away data dir, library and models folder (PLINTH_DATA_DIR, PLINTH_LOCK_DIR and a temp folder under
// target/tmp): nothing of the owner's %APPDATA%\Plinth or model folders is read or written. Screenshots go to
// crates/plinth-desktop/screenshots/issue39-import (zh-CN, dark).
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '../screenshots/issue39-import');
mkdirSync(shots, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const data = `${base}/proof-import-profile`;
const lib = `${base}/proof-import-lib`;
const models = `${base}/proof-import-models`;
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`); };
const gguf = (n) => Buffer.concat([Buffer.from('GGUF'), Buffer.from([3, 0, 0, 0]), Buffer.alloc(n)]);

for (const d of [data, lib, models]) rmSync(d, { recursive: true, force: true });
// one model with a tokenizer, one with split shards and a projector, and one nested one level deeper
mkdirSync(`${models}/Qwen3-8B-Q4_K_M`, { recursive: true });
writeFileSync(`${models}/Qwen3-8B-Q4_K_M/Qwen3-8B-Q4_K_M.gguf`, gguf(4_000_000));
writeFileSync(`${models}/Qwen3-8B-Q4_K_M/tokenizer.json`, '{}');
mkdirSync(`${models}/Llama-3.2-3B-Q8_0`, { recursive: true });
writeFileSync(`${models}/Llama-3.2-3B-Q8_0/llama-00001-of-00002.gguf`, gguf(2_000_000));
writeFileSync(`${models}/Llama-3.2-3B-Q8_0/llama-00002-of-00002.gguf`, gguf(1_500_000));
writeFileSync(`${models}/Llama-3.2-3B-Q8_0/mmproj-llama-F16.gguf`, gguf(50_000));
mkdirSync(`${models}/Packed/qwen4`, { recursive: true });
writeFileSync(`${models}/Packed/qwen4/qwen4.basalt`, gguf(1_000_000));
const snap = (d) => Object.fromEntries(readdirSync(d, { recursive: true, withFileTypes: true })
  .filter((e) => e.isFile()).map((e) => { const p = path.join(e.parentPath ?? e.path, e.name); return [p, `${createHash('sha256').update(readFileSync(p)).digest('hex')}:${statSync(p).mtimeMs}`]; }));
const before = snap(models);

mkdirSync(data, { recursive: true });
mkdirSync(lib, { recursive: true });
writeFileSync(`${data}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com'], gateway_port: 17871, language: 'zh-CN', telemetry: false }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: {} } }));

const app = await launch({ data, port: 9281, env: { PLINTH_LEGACY_DIR: path.join(data, 'empty-legacy'), PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
try {
  check('the fixture starts without a legacy migration', !existsSync(path.join(data, 'migration-progress.json')) && !existsSync(path.join(data, 'backup-0.3')));
  await page.waitForTimeout(3000);
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(1500);
  await page.locator('#imp-path').scrollIntoViewIfNeeded();
  await page.fill('#imp-path', models);
  await page.click('[data-action="imp-scan"]');
  await page.waitForTimeout(1200);
  const rows = await page.locator('.imp-cands li').count();
  const ids = await page.locator('.imp-cands input[data-imp]').evaluateAll((ns) => ns.map((n) => [n.dataset.imp, n.checked]));
  check('the folder is listed as the models it holds, every one ticked', rows === 3 && ids.every(([, on]) => on), JSON.stringify(ids));
  check('each candidate shows its manifest id, file count and size', (await page.locator('.imp-cands .t-meta').first().innerText()).match(/\d+ .* · .* · GGUF/) !== null, await page.locator('.imp-cands .t-meta').first().innerText());
  check('the split shards and the projector count as one model', ids.some(([id]) => id === 'local/Qwen3-8B-Q4_K_M') && ids.some(([id]) => id === 'local/Llama-3.2-3B-Q8_0'));
  await page.locator('#h-imp').locator('xpath=ancestor::section[1]').screenshot({ path: `${shots}/models-import-candidates-zh-dark.png` });

  // Select none, then select all again: the boxes tick in place.
  await page.click('[data-action="imp-toggle"]');
  await page.waitForTimeout(250);
  const noneTicked = await page.locator('.imp-cands input[data-imp]').evaluateAll((ns) => ns.every((n) => !n.checked));
  check('select none clears every tick', noneTicked);
  await page.click('[data-action="imp-toggle"]');
  await page.waitForTimeout(250);
  const allTicked = await page.locator('.imp-cands input[data-imp]').evaluateAll((ns) => ns.every((n) => n.checked));
  check('select all ticks every model again', allTicked);

  // Import only two of the three.
  await page.locator('.imp-cands input[data-imp="local/qwen4"]').uncheck();
  check('a model can be left out', !(await page.locator('.imp-cands input[data-imp="local/qwen4"]').isChecked()));
  await page.click('[data-action="imp-add"]');
  await page.waitForTimeout(2500);
  const listed = await inv('library_list');
  const repos = listed.map((l) => l.repo).sort();
  check('only the ticked models are in the library, each as its own model', JSON.stringify(repos) === JSON.stringify(['local/Llama-3.2-3B-Q8_0', 'local/Qwen3-8B-Q4_K_M']), JSON.stringify(repos));
  const files = listed.map((l) => l.files.map((f) => f.name));
  check('the split shards and the projector stay with their model', files.some((f) => f.includes('llama-00002-of-00002.gguf') && f.includes('mmproj-llama-F16.gguf')), JSON.stringify(files));
  await page.locator('#h-imp').locator('xpath=ancestor::section[1]').screenshot({ path: `${shots}/models-import-done-zh-dark.png` });

  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(1200);
  await page.screenshot({ path: `${shots}/assets-two-models-zh-dark.png` });
  check('the library page lists the two imported models', (await page.locator('.lib-list li').count()) === 2);

  const after = snap(models);
  check('the folder that was imported is byte-identical and untouched', JSON.stringify(before) === JSON.stringify(after), `${Object.keys(before).length} files`);
} finally {
  console.log(app.logs.filter((l) => /error|pageerror/i.test(l)).join('\n'));
  await app.close();
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed; screenshots in ${shots}`);
process.exit(failed ? 1 : 0);
