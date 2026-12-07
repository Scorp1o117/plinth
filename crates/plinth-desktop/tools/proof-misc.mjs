// Housekeeping proofs on fixtures (nothing of the real %APPDATA%\Plinth is read or written; PLINTH_DATA_DIR and
// PLINTH_LEGACY_DIR point at throwaway folders):
//   * "found an earlier Plinth" notice and the by-reference import; the earlier files stay byte-identical
//   * cache cleanup: reclaimable space shown, nothing deleted without the confirm, only unshared files count
//   * start with Windows (a test Run key), close to tray flag, notification flag, proxy and speed-limit settings
// Usage: node tools/proof-misc.mjs
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/misc');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const data = `${base}/proof-misc-profile`;
const lib = `${base}/proof-misc-lib`.replace(/\//g, '\\');
const legacy = `${base}/proof-misc-legacy`.replace(/\//g, '\\');
const RUNKEY = 'Software\\PlinthProofRun';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const ps = (c) => { try { return execFileSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8' }).trim(); } catch (e) { return String(e.stdout || ''); } };
const sha = (f) => createHash('sha256').update(readFileSync(f)).digest('hex');
const walk = (d, out = []) => { for (const e of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, e.name); e.isDirectory() ? walk(p, out) : out.push(p); } return out; };
const snap = (d) => Object.fromEntries(walk(d).map((f) => [f, `${sha(f)}:${statSync(f).mtimeMs}`]));
const gguf = (n) => Buffer.concat([Buffer.from('GGUF'), Buffer.from([3, 0, 0, 0]), randomBytes(n)]);

for (const d of [data, lib, legacy]) rmSync(d, { recursive: true, force: true });
ps(`Remove-Item -Path 'HKCU:\\${RUNKEY}' -Recurse -ErrorAction SilentlyContinue`);
// the earlier Plinth: config.json naming a model folder, and a models folder next to it
mkdirSync(`${legacy}\\data\\models\\old-model`, { recursive: true });
writeFileSync(`${legacy}\\data\\models\\old-model\\tiny-a.gguf`, gguf(3_000_000));
writeFileSync(`${legacy}\\data\\models\\old-model\\tiny-b.gguf`, gguf(2_000_000));
writeFileSync(`${legacy}\\data\\config.json`, JSON.stringify({ app: 'plinth-prototype', modelDir: `${legacy}\\data\\models\\old-model` }));
writeFileSync(`${legacy}\\Preferences`, '{"keep":"me"}');
const before = snap(legacy);
mkdirSync(data, { recursive: true });
mkdirSync(lib, { recursive: true });
writeFileSync(`${data}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 8, choices: {} } }));

const app = await launch({ data, port: 9271, env: { PLINTH_LEGACY_DIR: legacy, PLINTH_RUN_KEY: RUNKEY, PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_MAX_NEW_BYTES: '5000000000' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const go = async (h) => { await page.evaluate((x) => { location.hash = x; }, h); await page.waitForTimeout(1000); };
try {
  await page.waitForTimeout(3500);
  // ---- earlier Plinth
  const n = await inv('legacy_notice');
  check('the earlier Plinth is found and its model folder listed', n.show === true && n.folders?.length >= 1, JSON.stringify(n).slice(0, 260));
  await go('#/workspace');
  await page.waitForTimeout(1200);
  await page.screenshot({ path: `${shots}/legacy-notice.png` });
  const imp = await inv('legacy_import', { req: { paths: (n.folders || []).map((f) => f.path) } });
  console.log('import', JSON.stringify(imp).slice(0, 300));
  const after = snap(legacy);
  check('the earlier Plinth files are byte-identical and untouched (hash and modification time)', JSON.stringify(before) === JSON.stringify(after), `${Object.keys(before).length} files`);
  const libFiles = existsSync(`${lib}\\models`) ? walk(`${lib}\\models`) : [];
  check('the models are in the new library by reference (no copy)', libFiles.some((f) => f.endsWith('tiny-a.gguf')), `${libFiles.length} files under models/`);
  const links = ps(`(fsutil hardlink list '${legacy}\\data\\models\\old-model\\tiny-a.gguf' | Measure-Object -Line).Lines`);
  check('they share the same disk blocks as the originals (hard links)', Number(links) >= 2, `${links} names for the same file`);
  const n2 = await inv('legacy_notice');
  check('the notice does not come back after importing', n2.show === false, JSON.stringify(n2).slice(0, 120));

  // ---- cache cleanup
  await go('#/settings');
  let sc = await inv('cache_scan');
  console.log('scan 1', JSON.stringify({ reclaim: sc.reclaim_bytes, blobs: sc.blobs.count, derived: sc.derived.count }));
  check('while the originals still link the files, nothing is "reclaimable"', sc.reclaim_bytes === 0, `reclaim ${sc.reclaim_bytes}`);
  // leftovers: a stray blob in the content store that the index does not know (an interrupted import) and an unfinished conversion
  const stray = randomBytes(6_000_000);
  const h = createHash('sha256').update(stray).digest('hex');
  mkdirSync(`${lib}\\store\\sha256\\${h.slice(0, 2)}`, { recursive: true });
  writeFileSync(`${lib}\\store\\sha256\\${h.slice(0, 2)}\\${h}`, stray);
  mkdirSync(`${lib}\\derived\\strata\\gguf-deadbeefdeadbeef.partial`, { recursive: true });
  writeFileSync(`${lib}\\derived\\strata\\gguf-deadbeefdeadbeef.partial\\half.bin`, randomBytes(1_500_000));
  sc = await inv('cache_scan');
  check('unreferenced blobs and the unfinished conversion are listed with their reclaimable size', sc.blobs.reclaim_bytes >= 6_000_000 && sc.derived.count === 1 && sc.derived.reclaim_bytes > 1_000_000, `blobs ${sc.blobs.reclaim_bytes} B, derived ${sc.derived.reclaim_bytes} B, total ${sc.reclaim_bytes} B`);
  await page.getByText('看看有多少可以清理').first().click().catch(() => {});
  await page.waitForTimeout(1500);
  await page.screenshot({ path: `${shots}/cache-scan.png` });
  let refused = '';
  try { await inv('cache_clean', { req: { confirm: false } }); } catch (e) { refused = String(e); }
  check('nothing is deleted without the confirm', refused.includes('确认') && existsSync(`${lib}\\derived\\strata\\gguf-deadbeefdeadbeef.partial`), refused.slice(0, 100));
  const done = await inv('cache_clean', { req: { confirm: true } });
  sc = await inv('cache_scan');
  check('after the confirm the space is given back', done.freed_bytes > 7_000_000 && sc.reclaim_bytes === 0 && !existsSync(`${lib}\\derived\\strata\\gguf-deadbeefdeadbeef.partial`), `freed ${done.freed_bytes} B, left ${sc.reclaim_bytes} B`);

  // ---- start with Windows, tray, notifications, proxy, speed limit
  await inv('settings_set', { req: { patch: { autostart: true } } });
  const reg = ps(`(Get-ItemProperty 'HKCU:\\${RUNKEY}' -ErrorAction SilentlyContinue | Out-String)`);
  check('start with Windows writes a Run entry that starts hidden in the tray', /--autostart/.test(reg), reg.replace(/\s+/g, ' ').slice(0, 200));
  await inv('settings_set', { req: { patch: { autostart: false } } });
  check('turning it off removes the entry', !/--autostart/.test(ps(`(Get-ItemProperty 'HKCU:\\${RUNKEY}' -ErrorAction SilentlyContinue | Out-String)`)));
  const s = await inv('settings_set', { req: { patch: { close_to_tray: false, notifications: false, proxy: 'http://127.0.0.1:7890', auto_load_last: true } } });
  check('close-to-tray, notifications, proxy and auto-load are saved', s.close_to_tray === false && s.notifications === false && s.proxy === 'http://127.0.0.1:7890' && s.auto_load_last === true);
  check('speed limit: the runtime has none, so the setting is reported as unsupported', s.speed_limit_supported === false, `speed_limit_supported=${s.speed_limit_supported}`);
  await go('#/settings');
  await page.evaluate(() => document.querySelector('#main').scrollTo(0, 700));
  await page.waitForTimeout(500);
  await page.screenshot({ path: `${shots}/settings-lower.png` });
  await go('#/settings');
  await page.getByText('Claude Code').first().click().catch(() => {});
  await page.waitForTimeout(600);
  await page.screenshot({ path: `${shots}/chat-app-config.png` });
} finally {
  await app.close(true);
  ps(`Remove-Item -Path 'HKCU:\\${RUNKEY}' -Recurse -ErrorAction SilentlyContinue`);
}
writeFileSync(`${shots}/misc-proof.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + '\n');
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);


