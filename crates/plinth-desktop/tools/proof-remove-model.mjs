// Proof of issue #39 part 3: removing a model from the library, with the optional source deletion to the Recycle Bin.
//
//   node tools/proof-remove-model.mjs
//
// A throw-away data dir, library and models folder (PLINTH_DATA_DIR, PLINTH_LOCK_DIR and target/tmp): nothing of the
// owner's %APPDATA%\Plinth or model folders is read or written. The source files exercised here live in that throw-away
// models folder. Screenshots go to crates/plinth-desktop/screenshots/issue39-remove (zh-CN, dark).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '../screenshots/issue39-remove');
mkdirSync(shots, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const data = `${base}/proof-remove-profile`;
const lib = `${base}/proof-remove-lib`;
const models = `${base}/proof-remove-models`;
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`); };
const gguf = (n) => Buffer.concat([Buffer.from('GGUF'), Buffer.from([3, 0, 0, 0]), Buffer.alloc(n)]);
const ps = (c) => { try { return execFileSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8' }).trim(); } catch (e) { return String(e.stdout || ''); } };

for (const d of [data, lib, models]) rmSync(d, { recursive: true, force: true });
mkdirSync(`${models}/Proof-A-Q4_K_M`, { recursive: true });
writeFileSync(`${models}/Proof-A-Q4_K_M/proof-a-Q4_K_M.gguf`, gguf(3_000_000));
writeFileSync(`${models}/Proof-A-Q4_K_M/tokenizer.json`, '{}');
mkdirSync(`${models}/Proof-B-Q8_0`, { recursive: true });
writeFileSync(`${models}/Proof-B-Q8_0/proof-b-Q8_0.gguf`, gguf(1_000_000));

mkdirSync(data, { recursive: true });
mkdirSync(lib, { recursive: true });
writeFileSync(`${data}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com'], gateway_port: 17872, language: 'zh-CN', telemetry: false }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({
  theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: { model: { repo: 'local/Proof-A-Q4_K_M', file: 'proof-a-Q4_K_M.gguf' } } },
  current_model: { repo: 'local/Proof-A-Q4_K_M', file: 'proof-a-Q4_K_M.gguf', engine: 'llama_cpp' },
}));

const app = await launch({ data, port: 9282, env: { PLINTH_LEGACY_DIR: path.join(data, 'empty-legacy'), PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const go = async (h) => { await page.evaluate((x) => { location.hash = x; }, h); await page.waitForTimeout(1000); };
try {
  check('the fixture starts without a legacy migration', !existsSync(path.join(data, 'migration-progress.json')) && !existsSync(path.join(data, 'backup-0.3')));
  await page.waitForTimeout(3000);
  // both models are in the library (each as its own model, as part A proved through the UI)
  for (const f of [`${models}\\Proof-A-Q4_K_M`, `${models}\\Proof-B-Q8_0`]) await inv('library_import_folder', { req: { path: f, confirm: true, only: [] } });
  await page.evaluate(async () => { const m = await import('/js/store.js'); await m.refresh(['library']); });
  const listed = await inv('library_list');
  check('two models are in the library', listed.length === 2, JSON.stringify(listed.map((l) => l.repo)));

  await go('#/models/downloaded');
  const removeButtons = await page.locator('[data-action="asset-remove"]').count();
  check('each model in the library has a remove action', removeButtons === 2, `${removeButtons} buttons`);
  await page.screenshot({ path: `${shots}/assets-remove-actions-zh-dark.png` });

  await page.locator('[data-action="asset-remove"][data-id="local/Proof-A-Q4_K_M@imported"]').click();
  await page.waitForSelector('#dlg-remove[open]');
  await page.waitForTimeout(700);
  const body = await page.locator('#dlg-remove').innerText();
  check('the plan names what goes and what the user keeps', /库外的源文件/.test(body) && /默认保留/.test(body), body.split('\n').slice(0, 8).join(' / '));
  check('the space line says what really comes back now', /现在腾出|现在腾不出空间/.test(body));
  check('the source deletion is a separate switch, off at first', (await page.locator('#rm-source').isChecked()) === false && /同时把源文件移到回收站/.test(body));
  await page.locator('#dlg-remove').screenshot({ path: `${shots}/remove-plan-zh-dark.png` });

  await page.locator('#rm-source').check();
  await page.waitForTimeout(900);
  const withSources = await page.locator('#dlg-remove').innerText();
  check('ticking it lists the exact files and their total', /会移到回收站的 \d+ 个文件/.test(withSources) && withSources.includes('proof-a-Q4_K_M.gguf') && withSources.includes('tokenizer.json'), withSources.split('\n').slice(-10).join(' / '));
  check('the space after emptying the bin is shown', /清空回收站后再腾出/.test(withSources));
  await page.locator('#dlg-remove').screenshot({ path: `${shots}/remove-source-list-zh-dark.png` });

  // the second confirmation
  await page.locator('[data-action="rm-confirm"]').click();
  await page.waitForTimeout(500);
  const second = await page.locator('#dlg-remove').innerText();
  check('the source deletion asks once more before it runs', /再确认一次/.test(second));
  await page.locator('#dlg-remove').screenshot({ path: `${shots}/remove-source-second-zh-dark.png` });

  await page.locator('[data-action="rm-confirm"]').click();
  await page.waitForTimeout(2500);
  check('the dialog closes after the removal', (await page.locator('#dlg-remove[open]').count()) === 0);
  const left = await inv('library_list');
  check('the removed model is gone and the other stays', JSON.stringify(left.map((l) => l.repo)) === JSON.stringify(['local/Proof-B-Q8_0']), JSON.stringify(left.map((l) => l.repo)));
  check('the source files went to the Recycle Bin (they are no longer in the folder)', !existsSync(`${models}/Proof-A-Q4_K_M/proof-a-Q4_K_M.gguf`) && !existsSync(`${models}/Proof-A-Q4_K_M/tokenizer.json`), ps(`Get-ChildItem '${models}\\Proof-A-Q4_K_M' -Name`));
  const sourceDir = path.win32.normalize(`${models}/Proof-A-Q4_K_M`);
  const inBin = ps(`$s=(New-Object -ComObject Shell.Application).NameSpace(10); @($s.Items() | Where-Object { $_.ExtendedProperty('System.Recycle.DeletedFrom') -eq '${sourceDir.replaceAll("'", "''")}' -and ($_.Name -like 'proof-a-Q4_K_M*' -or $_.Name -like 'tokenizer*') }).Count`);
  check('both fixture files are in the Windows Recycle Bin', Number(inBin) === 2, `${inBin} of the two fixture files seen in the bin`);
  check('the other model folder was never touched', existsSync(`${models}/Proof-B-Q8_0/proof-b-Q8_0.gguf`));

  const ui = JSON.parse(readFileSync(`${data}/desktop-ui.json`, 'utf8'));
  check('the current model and the tutorial choice no longer name it', !ui.current_model && !ui.onboarding?.choices?.model, JSON.stringify({ current_model: ui.current_model ?? null, choices: ui.onboarding?.choices }));
  await page.waitForTimeout(500);
  await page.screenshot({ path: `${shots}/assets-after-remove-zh-dark.png` });
} finally {
  console.log(app.logs.filter((l) => /error|pageerror/i.test(l)).join('\n'));
  await app.close();
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed; screenshots in ${shots}`);
process.exit(failed ? 1 : 0);
