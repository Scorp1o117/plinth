// Issue #291, the launch-profile path walked through the real Windows desktop with an isolated temp library:
// a model imported in place (its bytes stay on the source volume, the library folder holds the import sidecar) gets a
// saved launch profile, set as the default; the app is closed and reopened; Studio starts the model from its row and the
// saved profile applies; a saved selection of the family's MTP companion reads and starts the same main model identity;
// and the source files and the saved model settings are unchanged afterwards.
//
// Uses the real desktop build and the fake llama-server helper (no model weights, no GPU, no network):
//   cargo build -p plinth-engines --example fake_llama_server
//   cargo build -p plinth-desktop --features custom-protocol
//   node tools/proof-ref-profile-291.mjs
// Run one at a time: never while a cargo build is running. Nothing of the owner's profile, library or credentials is
// read or written (throw-away data dir, library, lock dir and loopback ports).
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../../..');
const out = process.env.PLINTH_PROOF_OUT || path.join(root, 'tmp', 'ref-profile-291-evidence');
mkdirSync(out, { recursive: true });
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`);
};
const freePort = async () => {
  const server = createServer();
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
};
const write = (p, bytes) => { mkdirSync(path.dirname(p), { recursive: true }); writeFileSync(p, bytes); };
const save = (dir, name, value) => write(path.join(dir, name), JSON.stringify(value));
const gguf = (fill) => {
  const b = Buffer.alloc(4096);
  b.write('GGUF');
  b.writeUInt32LE(3, 4);
  b.writeBigUInt64LE(1n, 16);
  const key = 'general.architecture';
  b.writeBigUInt64LE(BigInt(key.length), 24);
  b.write(key, 32);
  b.writeUInt32LE(8, 32 + key.length);
  b.writeBigUInt64LE(5n, 36 + key.length);
  b.write('llama', 44 + key.length);
  b.fill(fill, 128);
  return b;
};

const base = mkdtempSync(path.join(root, 'tmp', 'ref-profile-291-proof-'));
const lib = path.join(base, 'library');
const data = path.join(base, 'data');
const source = path.join(base, 'source', 'Remote');
const build = path.join(lib, 'engines', 'llama_cpp', 'b100-cpu');
const rev = path.join(lib, 'models', 'local', 'Remote', 'imported');
const gateway_port = await freePort();
const REPO = 'local/Remote';
const MAIN = 'Remote-Q8_0.gguf';
const DRAFT = 'Remote-MTP-Q8_0.gguf';
const MAIN_ID = `${REPO}/imported/${MAIN}`;
const DRAFT_ID = `${REPO}/imported/${DRAFT}`;
const mainBytes = gguf(0x11);
const draftBytes = gguf(0x22);
write(path.join(source, MAIN), mainBytes);
write(path.join(source, DRAFT), draftBytes);
write(
  path.join(rev, 'plinth.import.json'),
  JSON.stringify({
    schema: 1, source_folder: source, imported_unix: 0,
    referenced: [
      { path: MAIN, absolute: path.join(source, MAIN), size: mainBytes.length, sha256: '' },
      { path: DRAFT, absolute: path.join(source, DRAFT), size: draftBytes.length, sha256: '' },
    ],
  }),
);
mkdirSync(build, { recursive: true });
copyFileSync(path.join(root, 'target', 'debug', 'examples', 'fake_llama_server.exe'), path.join(build, 'llama-server.exe'));
write(path.join(build, 'fake.txt'), 'build=100\nmode=ok\n');
save(build, 'engine.json', { engine: 'llama_cpp', version: 'b100', backend: 'cpu', commit: null, mode: 'downloaded', external_dir: null, imported_from: null, created_at: '2026-01-01T00:00:00.000Z' });
save(data, 'settings.json', { schema: 1, library_roots: [lib], active_library: lib, gateway_port, language: 'en', telemetry: false, endpoints: ['http://127.0.0.1:1'] });
save(data, 'desktop-ui.json', { theme: 'light', ui_language: 'en', onboarding: { done: true, step: 8, choices: {} }, notifications: false, update_mode: 'manual', hf_update_check: false });

const env = {
  PLINTH_LEGACY_DIR: path.join(base, 'empty-legacy'),
  PLINTH_ENGINE_SCAN: path.join(base, 'empty-engines'),
  PLINTH_RUN_KEY: 'Software\\PlinthFixture291' + gateway_port,
  PLINTH_CHECK_DELAY_SECS: '999999',
  PLINTH_MAX_NEW_BYTES: '10000000',
  PLINTH_WORK: base,
  NO_PROXY: 'localhost,127.0.0.1',
  HTTPS_PROXY: 'http://127.0.0.1:1',
  HTTP_PROXY: 'http://127.0.0.1:1',
};
const open = async () => launch({ data, port: await freePort(), env });
let app = await open();
let page = app.page;
const invoke = (cmd, req) => page.evaluate(([c, r]) => window.__TAURI_INTERNALS__.invoke(c, r ? { req: r } : {}), [cmd, req]);
const inst = async () => (await invoke('instance_status')).instance;
const waitState = async (want, timeout = 30000) => {
  const end = Date.now() + timeout;
  for (;;) {
    const i = await inst();
    if (i.state === want) return i;
    if (Date.now() > end) throw new Error(`timeout waiting for ${want}: ${JSON.stringify(i)}`);
    await page.waitForTimeout(200);
  }
};
const read = (p) => readFileSync(p, 'utf8');
const modelMeta = () => JSON.parse(read(path.join(rev, 'plinth.model.json')));
const sameSource = () => readFileSync(path.join(source, MAIN)).equals(mainBytes) && readFileSync(path.join(source, DRAFT)).equals(draftBytes);

try {
  await page.waitForFunction(() => window.__plinth?.S?.settings?.library_root, null, { timeout: 30000 });
  check('isolated library is active', (await invoke('settings_get')).library_root === lib);
  // 1. The library row is the import in place, with the main model and its MTP companion.
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForSelector('.lib-list > li', { timeout: 15000 });
  const rowText = (await page.locator('.lib-list > li').first().innerText()).replace(/\s+/g, ' ');
  const rowFiles = await page.evaluate(() => window.__plinth.S.library[0].files.map((f) => ({ name: f.name, kind: f.kind })));
  check('the library row lists the main GGUF and its MTP companion', rowText.includes(MAIN) && /2 files/.test(rowText) && rowFiles.some((f) => f.name === MAIN && f.kind === 'model') && rowFiles.some((f) => f.name === DRAFT && f.kind === 'draft'), JSON.stringify(rowFiles));
  // Use the row from the interface: one main file, so this selects the main model itself.
  await page.click('.lib-list [data-action="asset-use"]');
  await page.waitForTimeout(1200);
  const selected = (await invoke('settings_get')).current_model;
  check('Use it selects the listed main file with its library id', selected?.repo === REPO && selected?.file === MAIN && selected?.library_id === MAIN_ID, JSON.stringify(selected));

  // 2. Save a launch profile through the parameters page, then make it the model's default.
  await page.evaluate((id) => { location.hash = '#/models/params/' + encodeURIComponent(id); }, MAIN_ID);
  await page.waitForSelector('#ctx-num', { timeout: 15000 });
  await page.fill('#ctx-num', '2048');
  await page.locator('#ctx-num').press('Tab');
  await page.waitForTimeout(400);
  await page.fill('#params-prof-name', '128k-q8');
  await page.click('[data-action="params-save-profile"]');
  await page.waitForFunction(() => JSON.stringify(window.__plinth?.S?.settings || {}).length > 0);
  await page.waitForTimeout(800);
  await page.evaluate(async (id) => { const h = await import('/js/hub.js'); await h.setDefaultProfile(id, '128k-q8'); }, MAIN_ID);
  await page.waitForTimeout(500);
  const meta = modelMeta();
  const entry = meta.models?.[MAIN];
  check('the saved profile lives under the main file entry only', !!entry && entry.default_profile === '128k-q8' && entry.profiles?.[0]?.context === 2048 && !(DRAFT in (meta.models || {})), JSON.stringify(meta));
  const metaBefore = read(path.join(rev, 'plinth.model.json'));
  const profile = await page.evaluate(async ([repo, file, id]) => (await import('/js/hub.js')).defaultProfileFor(repo, file, 'llama_cpp', null, id), [REPO, MAIN, MAIN_ID]);
  check('the UI default-profile lookup names the saved profile', profile === '128k-q8', String(profile));

  // 3. Close and reopen the app; the saved selection and the profile are still there and Studio starts with it.
  await app.close(true);
  app = await open();
  page = app.page;
  await page.waitForFunction(() => window.__plinth?.S?.settings?.library_root, null, { timeout: 30000 });
  const reopened = (await invoke('settings_get')).current_model;
  check('reopening keeps the saved main selection', reopened?.file === MAIN && reopened?.library_id === MAIN_ID, JSON.stringify(reopened));
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForSelector('#slab-main', { timeout: 15000 });
  await page.click('#slab-main');
  const ran = await waitState('running');
  check('Studio starts the referenced main file with its saved default profile', ran.file === MAIN && ran.library_id === MAIN_ID && ran.profile === '128k-q8' && ran.ctx === 2048, JSON.stringify(ran));
  check('the engine answers /health on the loopback port', (await fetch(`http://127.0.0.1:${ran.port}/health`)).ok);
  await page.screenshot({ path: path.join(out, 'main-running.png') });
  await invoke('instance_stop');
  await waitState('stopped');
  check('the source files and the saved main settings were not changed by the start', sameSource() && read(path.join(rev, 'plinth.model.json')) === metaBefore);

  // 4. An old saved selection of the family's MTP companion belongs to the main model: it reads the main profile and
  //    starts the main file's identity, not the companion's own entry.
  await invoke('settings_set', { patch: { current_model: { repo: REPO, file: DRAFT, engine: 'llama_cpp', library_id: DRAFT_ID } } });
  await app.close(true);
  app = await open();
  page = app.page;
  await page.waitForFunction(() => window.__plinth?.S?.settings?.library_root, null, { timeout: 30000 });
  const companion = (await invoke('settings_get')).current_model;
  const ids = await page.evaluate(async ([repo, file, id]) => {
    const h = await import('/js/hub.js');
    const p = await import('/js/screens/params.js');
    return { exact: h.exactIdOf({ repo, file, engine: 'llama_cpp', library_id: id }), profile: await h.defaultProfileFor(repo, file, 'llama_cpp', null, id), pageId: (window.__plinth.S.current = { repo, file, engine: 'llama_cpp', library_id: id }, p.currentId()) };
  }, [REPO, DRAFT, DRAFT_ID]);
  check('the companion selection resolves to the main model identity in the UI', companion?.file === DRAFT && ids.exact === MAIN_ID && ids.pageId === MAIN_ID && ids.profile === '128k-q8', JSON.stringify(ids));
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForSelector('#slab-main', { timeout: 15000 });
  await page.click('#slab-main');
  const ranCompanion = await waitState('running');
  check('starting the companion selection loads the main model with the main saved profile', ranCompanion.library_id === MAIN_ID && ranCompanion.profile === '128k-q8' && ranCompanion.ctx === 2048, JSON.stringify(ranCompanion));
  check('the engine answers /health after the companion start', (await fetch(`http://127.0.0.1:${ranCompanion.port}/health`)).ok);
  await page.screenshot({ path: path.join(out, 'companion-running.png') });
  await invoke('instance_stop');
  await waitState('stopped');
  const metaAfter = modelMeta();
  check('the companion start did not rewrite the settings or the source files', sameSource() && JSON.stringify(metaAfter) === JSON.stringify(JSON.parse(metaBefore)) && !(DRAFT in (metaAfter.models || {})), JSON.stringify(metaAfter));
} finally {
  try { if ((await inst()).state === 'running') await invoke('instance_stop'); } catch { /* already closed */ }
  await app.close(true);
  rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 });
}

const failed = checks.filter((c) => !c.ok);
const transcript = checks.map((c) => `${c.ok ? 'PASS' : 'FAIL'}  ${c.name}${c.detail ? `  — ${c.detail}` : ''}`).join('\n') + `\n\n${checks.length - failed.length}/${checks.length} checks passed\n`;
write(path.join(out, 'transcript.txt'), transcript);
console.log(transcript);
if (failed.length) process.exitCode = 1;
