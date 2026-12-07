// Migration from the 0.3.x prototype, on the real backend, in temp profiles (never the real %APPDATA%).
//   A. a copy of the REAL old %APPDATA%\Plinth (read-only copy), as found on this PC
//   B. the same copy plus the things the real data does not have: an object config with a proxy and a gateway port,
//      a last install job that asked for the official site only, and a model folder (a hard link of a small model)
// Checks: the backup exists and matches before anything else changes, the old files are untouched (hash of the whole tree
// before and after), what maps lands in the new settings, the rest is listed as skipped, one line on the first tutorial page
// (zh-CN and English screenshots), a second start does nothing.
//   node tools/proof-migrate.mjs     needs a debug build: cargo build -p plinth-desktop --features custom-protocol
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, linkSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/migrate');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const realOld = path.join(process.env.APPDATA, 'Plinth');
const GRANITE = `${WORK}/metrics-test-library/models/unsloth/granite-4.0-h-350m-GGUF/main/granite-4.0-h-350m-Q4_K_M.gguf`;
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function tree(dir, rel = '', out = {}) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name), r = rel ? `${rel}/${e.name}` : e.name;
    if (e.isDirectory()) tree(p, r, out);
    else out[r] = createHash('sha1').update(readFileSync(p)).digest('hex');
  }
  return out;
}
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

async function run(label, legacy, extra) {
  const data = `${base}/migrate-${label}-new`;
  rmSync(data, { recursive: true, force: true });
  const before = tree(legacy);
  const env = { PLINTH_LEGACY_DIR: legacy, PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_OPEN_LOG: `${base}/migrate-open.log` };
  let app = await launch({ data, port: label === 'real' ? 9261 : 9262, env });
  let page = app.page;
  const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
  await page.waitForTimeout(4500);
  const bak = path.join(data, 'backup-0.3');
  console.log(`--- ${label}`);
  check(`${label}: backup-0.3 was made in the new data folder`, existsSync(path.join(bak, 'BACKUP-INFO.json')) && existsSync(path.join(bak, 'data', 'config.json')));
  const man = existsSync(path.join(bak, 'MANIFEST.json')) ? JSON.parse(readFileSync(path.join(bak, 'MANIFEST.json'), 'utf8')) : null;
  const sha = (p) => createHash('sha256').update(readFileSync(p)).digest('hex');
  check(`${label}: the backup has a manifest and every file matches its size and SHA-256 (no temp folder left)`, !!man && man.files.length > 1 && man.files.every((f) => existsSync(path.join(bak, f.path)) && sha(path.join(bak, f.path)) === f.sha256 && readFileSync(path.join(bak, f.path)).length === f.bytes) && !existsSync(path.join(data, 'backup-0.3.tmp')), man ? `${man.files.length} files` : 'no manifest');
  const prog = existsSync(path.join(data, 'migration-progress.json')) ? JSON.parse(readFileSync(path.join(data, 'migration-progress.json'), 'utf8')) : null;
  check(`${label}: migration-progress.json says the backup and the settings are done`, prog?.backup?.state === 'done' && prog?.settings?.state === 'done', JSON.stringify({ backup: prog?.backup, settings: prog?.settings }));
  check(`${label}: the backup copy of config.json is byte-identical to the old one`, readFileSync(path.join(bak, 'data', 'config.json')).equals(readFileSync(path.join(legacy, 'data', 'config.json'))));
  check(`${label}: model folders and the Electron caches were not copied`, !existsSync(path.join(bak, 'data', 'models')) && !existsSync(path.join(bak, 'Cache')) && !existsSync(path.join(bak, 'GPUCache')));
  const s = await inv('settings_get');
  const m = s.migration;
  check(`${label}: the migration record is in the settings`, m && m.from === '0.3.x' && m.backup.endsWith('backup-0.3'), JSON.stringify({ imported: m?.imported, skipped: m?.skipped }));
  await extra?.check?.({ s, m, data, inv, page });
  // the one line on the first tutorial page, in both languages
  await page.waitForTimeout(1500);
  const line = await page.locator('#onb-migration').first().textContent().catch(() => null);
  check(`${label}: one line on the first tutorial page says what was brought over`, !!line && line.includes('backup-0.3'), line?.slice(0, 200));
  await page.screenshot({ path: `${shots}/${label}-onboarding-zh-CN.png` });
  await inv('settings_set', { req: { patch: { ui_language: 'en' } } });
  await page.reload(); await page.waitForTimeout(2500);
  const lineEn = await page.locator('#onb-migration').first().textContent().catch(() => null);
  check(`${label}: the same line in English`, !!lineEn && /earlier Plinth/.test(lineEn), lineEn?.slice(0, 200));
  await page.screenshot({ path: `${shots}/${label}-onboarding-en.png` });
  await app.close(true);
  check(`${label}: the old files are untouched (hash of the whole tree before and after)`, same(before, tree(legacy)), `${Object.keys(before).length} files`);
  // second start: no new backup, the record stays
  const stamp = statSync(path.join(bak, 'BACKUP-INFO.json')).mtimeMs;
  app = await launch({ data, port: label === 'real' ? 9261 : 9262, env });
  await app.page.waitForTimeout(3500);
  const s2 = await app.page.evaluate(() => window.__TAURI_INTERNALS__.invoke('settings_get'));
  check(`${label}: a second start does not migrate again`, statSync(path.join(bak, 'BACKUP-INFO.json')).mtimeMs === stamp && !existsSync(`${bak}-2`) && s2.migration?.from === '0.3.x');
  await app.close(true);
  return data;
}

// A: the real old data, copied
const realCopy = `${base}/migrate-real-legacy`;
rmSync(realCopy, { recursive: true, force: true });
cpSync(realOld, realCopy, { recursive: true });
const realBefore = tree(realOld);
await run('real', realCopy, {
  check: async ({ m, s }) => {
    check('real: nothing in 0.3.1 data maps to this version, and the record says so', m.imported.models === 0 && !m.imported.library && !m.imported.proxy && !m.imported.port, JSON.stringify(m.imported));
    check('real: the five model setups are listed as skipped, not imported', (m.skipped || []).some((x) => x.startsWith('5 model setups')), JSON.stringify(m.skipped));
    check('real: the gateway port stayed at 17870 (engine ports are not the gateway)', s.gateway_port === 17870);
  },
});
check('the REAL %APPDATA%\\Plinth was not touched by this proof', same(realBefore, tree(realOld)));

// B: the copy plus what the real data lacks
const fx = `${base}/migrate-fixture-legacy`;
rmSync(fx, { recursive: true, force: true });
cpSync(realCopy, fx, { recursive: true });
const cfg = JSON.parse(readFileSync(path.join(fx, 'data/config.json'), 'utf8'));
const mdir = path.join(fx, 'data/models/granite');
mkdirSync(mdir, { recursive: true });
linkSync(GRANITE, path.join(mdir, path.basename(GRANITE)));
writeFileSync(path.join(fx, 'data/config.json'), JSON.stringify({ settings: { proxy: 'http://127.0.0.1:7890', gatewayPort: 18123 }, configurations: cfg }, null, 2));
writeFileSync(path.join(fx, 'data/install-jobs.json'), JSON.stringify([{ id: 'j1', options: { source: 'auto' } }, { id: 'j2', options: { source: 'official' } }]));
await run('fixture', fx, {
  check: async ({ s, m, inv, data }) => {
    check('fixture: proxy, gateway port and the official-only source were imported', s.proxy === 'http://127.0.0.1:7890' && s.gateway_port === 18123 && JSON.stringify(s.endpoints) === '["https://huggingface.co"]', JSON.stringify({ proxy: s.proxy, port: s.gateway_port, endpoints: s.endpoints }));
    check('fixture: the model folder was found', m.imported.models === 1 && m.imported.proxy && m.imported.port && m.imported.sources, JSON.stringify(m.imported));
    let lib = {};
    for (let i = 0; i < 25; i++) { lib = await inv('library_list'); if (/granite/i.test(JSON.stringify(lib))) break; await sleep(1000); }
    let s2 = await inv('settings_get');
    for (let i = 0; i < 20 && s2.migration.models_added === undefined; i++) { await sleep(1000); s2 = await inv('settings_get'); }
    const progM = JSON.parse(readFileSync(path.join(data, 'migration-progress.json'), 'utf8')).models;
    check('fixture: each model folder has its own result in the progress file', Object.values(progM).length === 1 && Object.values(progM).every((p) => p.state === 'done' && p.attempts === 1), JSON.stringify(progM).slice(0, 200));
    check('fixture: the model folder was added to the library by reference (no copy), and the record says how many', /granite/i.test(JSON.stringify(lib)) && s2.migration.models_added === 1, `models_added ${s2.migration.models_added}, ${JSON.stringify(lib).slice(0, 160)}`);
  },
});
const failed = results.filter((r) => !r.ok);
writeFileSync(`${shots}/migrate-proof.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}${r.detail ? '  ' + r.detail : ''}`).join('\n') + `\n\n${results.length - failed.length}/${results.length} checks passed\n`);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
