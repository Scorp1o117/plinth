// Issue #84: the downloaded list in Chinese and the dark theme, with two models and two
// quantizations of one of them. The rows are named by the model, not by `UD-Q4_K_XL`.
//   node tools/shoot-downloaded-identity.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol"
//
// A throw-away data dir and library under the workspace's tmp folder: nothing of the owner's
// %APPDATA%\Plinth or model folders is read or written. The GGUF files are small placeholders;
// the list only reads their names and sizes.
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '../screenshots/0.1.6');
mkdirSync(out, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const data = `${base}/shoot-model-identity-profile`;
const lib = `${base}/shoot-model-identity-lib`;
for (const d of [data, lib]) rmSync(d, { recursive: true, force: true });

/** A model in the library, under the folder name its import would use. */
function model(folder, file, bytes) {
  const dir = `${lib}/models/local/${folder}/imported`;
  mkdirSync(dir, { recursive: true });
  writeFileSync(`${dir}/${file}`, Buffer.alloc(bytes, 7));
  return { folder, file, bytes };
}

model('UD-Q4_K_XL', 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf', 24_700_000);
model('UD-Q5_K_XL', 'Qwen4-35B-A3B-abliterated-UD-Q5_K_XL-00001-of-00002.gguf', 30_900_000);
model('Q4_K_M', 'Llama-3.3-8B-Instruct-Q4_K_M.gguf', 4_900_000);

mkdirSync(data, { recursive: true });
writeFileSync(`${data}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com'], gateway_port: 17874, language: 'zh-CN', telemetry: false }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: {} } }));

const app = await launch({ data, port: 9284, env: { PLINTH_LEGACY_DIR: path.join(data, 'empty-legacy'), PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page, logs } = app;
try {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.waitForTimeout(3000);
  // The app writes the theme from its settings on refresh; set it again right before the shot.
  await page.evaluate(async () => { const m = await import('./js/main.js'); await m.changeLanguage('zh-CN'); m.setTheme('dark'); });
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(1500);
  await page.evaluate(async () => { const m = await import('./js/main.js'); m.setTheme('dark'); });
  await page.waitForTimeout(400);
  await page.screenshot({ path: `${out}/downloaded-identity-zh-CN-dark.png` });
  const text = await page.locator('[data-view=assets]').innerText();
  console.log(text.split('\n').filter(Boolean).slice(0, 24).join('\n'));
} finally {
  if (logs.some((l) => l.includes('pageerror'))) console.log(logs.filter((l) => l.includes('pageerror')).join('\n'));
  await app.close();
}
console.log(`${out}/downloaded-identity-zh-CN-dark.png`);
