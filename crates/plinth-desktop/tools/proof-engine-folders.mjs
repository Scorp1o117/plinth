// Engine folders in the desktop app: a folder the person adds is searched read-only for engines already on this PC, and a
// build found there can be brought into the library and used only after the same start-up test an update runs.
// Needs a debug build: cargo build -p plinth-engines --examples; cargo build -p plinth-desktop --features custom-protocol
// Usage: node tools/proof-engine-folders.mjs      (env: PLINTH_PROOF_DIR, PLINTH_PLAYWRIGHT_FROM)
// Cases: add a folder (nothing moved), the build in it is listed in both languages, use it (start-up test passes, the
// library holds a hard link, the source folder is untouched), a second build that fails its start-up test leaves the
// first one active, removing the folder touches no file. No model is started for a chat.
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '../../..');
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '../screenshots/engine-folders');
mkdirSync(shots, { recursive: true });
const base = `${process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`}/engine-folders-proof`;
const lib = `${base}/lib`;
const profile = `${base}/profile`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };

rmSync(base, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
const ex = process.env.PLINTH_PROOF_EXAMPLES || path.join(root, 'target/debug/examples');
const found = `${base}/engines/llama-b9999-bin-win-cuda-x64`;
const broken = `${base}/engines/llama-b8888-bin-win-cuda-x64`;
for (const [dir, build, mode] of [[found, '9999', 'ok'], [broken, '8888', 'noversion']]) {
  mkdirSync(dir, { recursive: true });
  copyFileSync(`${ex}/fake_llama_server.exe`, `${dir}/llama-server.exe`);
  writeFileSync(`${dir}/fake.txt`, `build=${build}\nmode=${mode}\n`);
  writeFileSync(`${dir}/README.txt`, 'a file the person keeps next to the build');
}

const sourceMetadata = 'original engine metadata';
writeFileSync(`${found}/Engine.json`, sourceMetadata);

// a tiny model so the start-up test can load one (the fake server accepts this header without reading it)
function gguf() {
  const s = (x) => { const b = Buffer.from(x); const l = Buffer.alloc(8); l.writeBigUInt64LE(BigInt(b.length)); return Buffer.concat([l, b]); };
  const h = Buffer.alloc(24); h.write('GGUF'); h.writeUInt32LE(3, 4); h.writeBigUInt64LE(0n, 8); h.writeBigUInt64LE(1n, 16);
  const ty = Buffer.alloc(4); ty.writeUInt32LE(8);
  const body = Buffer.concat([h, s('general.architecture'), ty, s('llama')]);
  return Buffer.concat([body, Buffer.alloc(4096 - body.length)]);
}
const tiny = `${lib}/models/org/tiny-GGUF/main/tiny.gguf`;
mkdirSync(path.dirname(tiny), { recursive: true });
writeFileSync(tiny, gguf());
const win = (p) => p.replace(/\//g, '\\');
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [win(lib)], active_library: win(lib), gateway_port: 17873, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'dark', engine_scan: [] }));

const app = await launch({ data: profile, port: 9353, env: { PLINTH_LEGACY_DIR: path.join(profile, 'empty-legacy'), PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page, logs, close } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2 === undefined ? {} : { req: r2 }), [c, r]);
const refresh = (parts) => page.evaluate(async (p) => { const m = await import('/js/store.js'); await m.refresh(p); }, parts);
const go = async (n, ms = 600) => { await page.evaluate((n2) => { location.hash = `#/${n2}`; }, n); await page.waitForTimeout(ms); };
const shot = (n) => page.screenshot({ path: `${shots}/${n}.png` });
const text = async () => page.evaluate(() => document.getElementById('main')?.innerText || '');

try {
  check('the fixture starts without a legacy migration', !existsSync(path.join(profile, 'migration-progress.json')) && !existsSync(path.join(profile, 'backup-0.3')));
  await page.waitForTimeout(1500);
  // the first-run tour is not part of this proof
  if (await page.evaluate(() => document.getElementById('onb')?.open)) await page.click('#onb [data-action="onb-skip"]').catch(() => {});
  await page.waitForTimeout(400);
  const scan = await inv('engine_scan_add', { path: found });
  check('a folder can be added and is saved', scan.added === true && scan.folders.length === 1, JSON.stringify(scan));
  await inv('engine_scan_add', { path: `${found}\\` });
  const twice = await inv('engine_scan_list');
  check('the same folder spelled with a trailing slash is not added twice', twice.folders.length === 1, JSON.stringify(twice));
  const saved = JSON.parse(readFileSync(`${profile}/desktop-ui.json`, 'utf8'));
  check('the folder lives in the app setting (engine_scan) next to the theme', Array.isArray(saved.engine_scan) && saved.engine_scan.length === 1 && saved.theme === 'dark', JSON.stringify(saved));
  await refresh(['engines', 'engine_scan']);
  await go('workspace');
  await page.waitForTimeout(500);

  let t = await text();
  check('zh: the engine folder is listed', t.includes('引擎文件夹') && t.includes('llama-b9999-bin-win-cuda-x64'), t.slice(0, 300));
  check('zh: the build found there is listed as found on this PC', t.includes('这台电脑上找到的构建') && t.includes('b9999'), t.slice(0, 500));
  check('zh: the action says it will be tested', t.includes('用这个构建'));
  await shot('engine-folders-zh-dark');

  // use the build: the start-up test runs the fake server with the tiny model, then the pointer moves
  await page.locator('li', { hasText: 'b9999' }).locator('[data-action="found-use"]').first().click();
  let linked = false;
  for (let i = 0; i < 90 && !linked; i++) {
    await page.waitForTimeout(500);
    const list = await inv('engine_list');
    linked = (list[0].found || []).some((f) => f.version === 'b9999' && f.linked);
  }
  check('using the build passes its start-up test and links it into the library', linked, JSON.stringify((await inv('engine_list'))[0].found));
  const active = JSON.parse(readFileSync(`${lib}/engines/llama_cpp/active.json`, 'utf8'));
  check('the active build is now the found one', active.active === 'b9999-cuda12' || active.active.startsWith('b9999-'), JSON.stringify(active));
  check('the build in the library is a hard link, not the source moved', existsSync(`${found}/llama-server.exe`) && existsSync(`${found}/README.txt`), '');
  check('the engine folder metadata was not overwritten', readFileSync(`${found}/Engine.json`, 'utf8') === sourceMetadata);
  const imported = `${lib}/engines/llama_cpp/${active.active}`;
  const sourceExe = statSync(`${found}/llama-server.exe`, { bigint: true });
  const importedExe = statSync(`${imported}/llama-server.exe`, { bigint: true });
  check('the imported executable shares the source file identity', sourceExe.dev === importedExe.dev && sourceExe.ino === importedExe.ino);
  const mode = JSON.parse(readFileSync(`${imported}/engine.json`, 'utf8')).mode;
  check('the library record says how it was brought in', mode === 'hardlinked' || mode === 'referenced', mode);
  await refresh(['engines']);
  await page.waitForTimeout(400);
  t = await text();
  check('zh: the build is marked as already in the library', t.includes('已加入'), t.slice(0, 400));
  await shot('engine-folders-used-zh-dark');

  // a second build that cannot even report its version must not become active
  await inv('engine_scan_add', { path: broken });
  await refresh(['engines', 'engine_scan']);
  await page.waitForTimeout(500);
  t = await text();
  check('zh: the second build is listed too', t.includes('b8888'), t.slice(0, 600));
  await page.locator('li', { hasText: 'b8888' }).locator('[data-action="found-use"]').first().click();
  let toast = '';
  for (let i = 0; i < 90 && !toast; i++) {
    await page.waitForTimeout(500);
    toast = await page.evaluate(() => document.querySelector('.toast, #toasts, [data-toast]')?.innerText || '');
    if (!toast) toast = await page.evaluate(() => [...document.querySelectorAll('.toast')].map((e) => e.innerText).join(' '));
  }
  await page.waitForTimeout(500);
  const after = JSON.parse(readFileSync(`${lib}/engines/llama_cpp/active.json`, 'utf8'));
  check('a build that fails its start-up test leaves the current one active', after.active === active.active, JSON.stringify(after));
  check('the failed build was never published', !existsSync(`${lib}/engines/llama_cpp/${active.active.replace(/^b9999/, 'b8888')}`));
  t = await text();
  check('zh: the failure is said in the page or a toast', (toast + t).includes('没能通过启动测试'), `${toast} | ${t.slice(0, 200)}`);
  await shot('engine-folders-failed-zh-dark');

  // removing the folder touches nothing
  const removed = await inv('engine_scan_remove', { path: found });
  check('removing a folder leaves only the other one', removed.removed === true && removed.folders.length === 1, JSON.stringify(removed));
  check('no file in the removed folder was touched', existsSync(`${found}/llama-server.exe`) && existsSync(`${found}/README.txt`) && statSync(`${found}/README.txt`).size > 0, '');
  await refresh(['engines', 'engine_scan']);
  await go('settings');
  await go('workspace');
  t = await text();
  check('zh: the removed folder is gone from the page', !t.includes('llama-b9999-bin-win-cuda-x64') && t.includes('llama-b8888-bin-win-cuda-x64'), t.slice(0, 400));

  // English
  await inv('settings_set', { patch: { ui_language: 'en' } });
  await page.evaluate(() => location.reload());
  await page.waitForTimeout(1800);
  await go('workspace');
  await refresh(['engines', 'engine_scan']);
  await page.waitForTimeout(500);
  t = await text();
  check('en: the folder list and the found build are worded', t.includes('Engine folders') && t.includes('Found on this PC') && t.includes('llama.cpp b8888'), t.slice(0, 600));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.waitForTimeout(300);
  await page.locator('#main').evaluate((m) => { const e = document.getElementById('h-engfolders'); if (e) m.scrollTop += e.getBoundingClientRect().top - m.getBoundingClientRect().top - 12; });
  await shot('engine-folders-en-dark');

  const failed = results.filter((r) => !r.ok);
  const pageErrors = logs.filter((l) => l.startsWith('[pageerror]') || l.startsWith('[error]'));
  check('no page errors', pageErrors.length === 0, pageErrors.join('\n'));
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) console.log(failed.map((f) => `FAILED: ${f.name} ${f.detail}`).join('\n'));
  process.exitCode = failed.length ? 1 : 0;
} finally {
  await close();
}
