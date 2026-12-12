// Engine updates in the desktop app, against a local fake GitHub (crates/plinth-engines/examples/fake_github.rs) and a fake
// llama-server (examples/fake_llama_server.rs). Nothing leaves the machine and no download is larger than a few hundred KB.
// Needs a debug build (PLINTH_TEST_GITHUB is read only there): cargo build -p plinth-engines --examples; cargo build -p plinth-desktop --features custom-protocol
// Usage: node tools/proof-engupd.mjs      (env: PLINTH_PROOF_DIR, PLINTH_PLAYWRIGHT_FROM)
// Cases: check (installed b100, latest b200; fake PolyStrata and Basalt builds with a newer release, Strata check-only), update with a model running (progress,
// start-up test with the user's model, model restarted), go back to the previous build, an update whose new build passes
// the version test but cannot load the model (automatic rollback, old build restarted), a build that crashes in the start-up
// test, a damaged download, and a build whose checksum cannot be verified (no button). Then PolyStrata and Basalt are updated through the same
// dialog (stand-in engine examples/fake_engine.rs), forced back, and shown again after a second update. Both languages.
import { spawn } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '../../..');
const shots = path.join(here, '../screenshots/engupd');
mkdirSync(shots, { recursive: true });
const base = `${process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`}/engupd-proof`;
const lib = `${base}/lib`;
const profile = `${base}/profile`;
const GH = 18190;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };

rmSync(base, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
// the installed llama.cpp: a fake build b100 (cpu), the way tests/update.rs installs one
const ex = path.join(root, 'target/debug/examples');
const b100 = `${lib}/engines/llama_cpp/b100-cpu`;
mkdirSync(b100, { recursive: true });
copyFileSync(`${ex}/fake_llama_server.exe`, `${b100}/llama-server.exe`);
writeFileSync(`${b100}/fake.txt`, 'build=100\nmode=ok\n');
writeFileSync(`${b100}/engine.json`, JSON.stringify({ engine: 'llama_cpp', version: 'b100', backend: 'cpu', commit: null, mode: 'downloaded', external_dir: null, imported_from: null, created_at: '2026-01-01T00:00:00.000Z' }));
// the user's model: a tiny GGUF header (version 3, two matrices, general.architecture = llama) the fake server accepts without reading it
function gguf() {
  const s = (x) => { const b = Buffer.from(x); const l = Buffer.alloc(8); l.writeBigUInt64LE(BigInt(b.length)); return Buffer.concat([l, b]); };
  const h = Buffer.alloc(24); h.write('GGUF'); h.writeUInt32LE(3, 4); h.writeBigUInt64LE(2n, 8); h.writeBigUInt64LE(1n, 16);
  const ty = Buffer.alloc(4); ty.writeUInt32LE(8);
  const matrix = (name, offset) => {
    const info = Buffer.alloc(32);
    info.writeUInt32LE(2); info.writeBigUInt64LE(4n, 4); info.writeBigUInt64LE(4n, 12); info.writeBigUInt64LE(offset, 24);
    return Buffer.concat([s(name), info]);
  };
  const body = Buffer.concat([h, s('general.architecture'), ty, s('llama'), matrix('a.weight', 0n), matrix('b.weight', 64n)]);
  return Buffer.concat([body, Buffer.alloc(4096 - body.length)]);
}
const tiny = `${lib}/models/org/tiny-GGUF/main/tiny.gguf`;
mkdirSync(path.dirname(tiny), { recursive: true });
writeFileSync(tiny, gguf());
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib.replace(/\//g, '\\')], active_library: lib.replace(/\//g, '\\'), gateway_port: 17871, language: 'zh-CN', telemetry: false }));

// the installed PolyStrata 0.1.66 and Basalt v0.6.2: stand-ins that answer what the start-up test asks (as tests/engine_update.rs installs them)
const fe = `${ex}/fake_engine.exe`;
const ej = (engine, version, server_exe, bin_dir, components) => JSON.stringify({ engine, version, backend: 'cuda13', commit: null, mode: 'downloaded', server_exe, bin_dir, components, imported_from: null, created_at: '2026-01-01T00:00:00.000Z' });
const poly0 = `${lib}/engines/polystrata/0.1.66-cuda13`;
mkdirSync(poly0, { recursive: true });
for (const n of ['strata-poly.exe', 'strata-vision.exe']) copyFileSync(fe, `${poly0}/${n}`);
writeFileSync(`${poly0}/version.txt`, 'poly.10');
for (const n of ['cudart64_13.dll', 'cublas64_13.dll', 'cublasLt64_13.dll']) writeFileSync(`${poly0}/${n}`, `old ${n}`);
writeFileSync(`${poly0}/engine.json`, ej('polystrata', '0.1.66', 'strata-poly.exe', '', {}));
const bas0 = `${lib}/engines/basalt/v0.6.2-cuda13`;
for (const d of ['src/bin', 'src/tools', 'runtime', 'converter']) mkdirSync(`${bas0}/${d}`, { recursive: true });
copyFileSync(fe, `${bas0}/src/bin/basalt.exe`);
writeFileSync(`${bas0}/src/bin/version.txt`, 'v0.6.2');
writeFileSync(`${bas0}/src/tools/model_file.py`, 'VERSION = 2\n');
writeFileSync(`${bas0}/runtime/cudart64_13.dll`, 'cuda');
writeFileSync(`${bas0}/converter/convert.py`, '# converter');
writeFileSync(`${bas0}/engine.json`, ej('basalt', 'v0.6.2', 'src/bin/basalt.exe', 'src/bin', { runtime_dir: 'root:runtime', converter_dir: 'root:converter', python: fe }));

const gh = spawn(`${ex}/fake_github.exe`, [String(GH)], { stdio: 'ignore' });
await sleep(800);
const ctl = async (q = '') => (await fetch(`http://127.0.0.1:${GH}/__ctl${q ? '?' + q : ''}`)).json();

const app = await launch({ data: profile, port: 9241, env: { PLINTH_TEST_GITHUB: `http://127.0.0.1:${GH}`, PLINTH_NO_MIRROR: '1', PLINTH_MAX_NEW_BYTES: '5000000000' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const shot = (n) => page.screenshot({ path: `${shots}/${n}.png` });
const card = () => page.evaluate(() => document.getElementById('sec-engupd')?.innerText || '');
const attr = (sel, a) => page.evaluate(([s, x]) => document.querySelector(s)?.getAttribute(x) ?? null, [sel, a]);
const exists = (sel) => page.evaluate((s) => !!document.querySelector(s), sel);
const inst = async () => (await inv('instance_status')).instance;
async function until(fn, ms = 30000, what = '') { const t0 = Date.now(); for (;;) { const v = await fn(); if (v) return v; if (Date.now() - t0 > ms) throw new Error(`timed out: ${what}`); await sleep(250); } }
const startModel = async (repo, file) => { await inv('instance_start', { req: { repo, file, engine: 'llama_cpp' } }); await until(async () => { const i = await inst(); if (i.state === 'error') throw new Error('model start failed: ' + JSON.stringify(i.message)); return i.state === 'running'; }, 40000, 'model running'); };
const stopModel = async () => { await inv('instance_stop'); await until(async () => (await inst()).state === 'stopped', 20000, 'model stopped'); };
const installedOf = async (id) => { const c = await inv('engine_updates_check', { req: { refresh: false } }); return c.engines.find((e) => e.id === id); };
const installed = () => installedOf('llama_cpp');
const toSettings = async () => { await page.evaluate(() => { location.hash = '#/settings'; }); await page.waitForSelector('#sec-engupd'); };
const clickCheck = async () => { await page.click('[data-action="engupd-check"]'); await page.waitForSelector('#engupd-list', { timeout: 20000 }); await until(async () => (await attr('[data-action="engupd-check"]', 'aria-disabled')) !== 'true', 20000, 'check done'); };
/** Opens the confirm dialog of an action, reads what it says, optionally takes a screenshot, and presses the main button. */
async function confirmThrough(action, shotName, engine = 'llama_cpp') {
  await page.click(`[data-action="${action}"][data-engine="${engine}"]`);
  await page.waitForSelector('#dlg-confirm[open]');
  const text = await page.evaluate(() => document.getElementById('dc-t').innerText + '\n' + document.getElementById('dc-body').innerText);
  if (shotName) await shot(shotName);
  await page.click('#dc-ok');
  return text;
}
let lastTs = null;
/** Waits for a result newer than the one already on screen (each result carries the time it was made). */
const waitResult = async (kind, ms = 60000) => {
  await page.waitForFunction(([k, prev]) => { const e = document.getElementById('engupd-result'); return e && e.dataset.kind === k && e.dataset.ts !== prev; }, [kind, lastTs], { timeout: ms });
  lastTs = await attr('#engupd-result', 'data-ts');
};
const logsSeen = () => app.logs.filter((l) => l.startsWith('[pageerror]'));

try {
  await page.waitForTimeout(3500);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.reload();
  await page.waitForTimeout(1500);
  // watch the progress card so the stages that really went by can be listed
  await page.evaluate(() => {
    window.__stages = [];
    new MutationObserver(() => {
      const p = document.getElementById('engupd-progress');
      const s = p?.getAttribute('data-stage');
      const q = p?.querySelector('.bar')?.getAttribute('data-p');
      if (s && window.__stages[window.__stages.length - 1] !== s) window.__stages.push(s);
      if (q) window.__lastPct = q;
    }).observe(document.body, { subtree: true, childList: true, attributes: true });
  });

  // ---- a) check ----
  await toSettings();
  check('before the first check the card says nothing was checked and offers no update', (await exists('#engupd-none')) && !(await exists('[data-action="engupd-update"]')));
  await shot('01-before-check-zh');
  await clickCheck();
  await sleep(400);
  const ll = await installed();
  check('check: llama.cpp shows the installed build b100 and the new build b200 with the download size', ll.installed_version === 'b100' && ll.latest_version === 'b200' && ll.update_available && ll.download_bytes > 0, `installed ${ll.installed_version}, latest ${ll.latest_version}, ${ll.download_bytes} bytes`);
  check('check: the checksum comes from GitHub (official digest) so the update button is offered', ll.trust === 'github_official' && ll.can_update && (await exists('[data-engine="llama_cpp"] [data-action="engupd-update"]')), `trust ${ll.trust}`);
  const ui1 = await card();
  check('check (zh): both versions and the size are on screen', /b100/.test(ui1) && /b200/.test(ui1) && /更新到 b200（[\d.]+ ?(MB|KB|GB)）/.test(ui1), ui1.replace(/\s+/g, ' ').slice(0, 300));
  const others = await page.evaluate(() => ['strata', 'polystrata', 'basalt'].map((id) => { const li = document.querySelector(`[data-engine="${id}"]`); return { id, update: li?.getAttribute('data-update-available') === 'true', can: li?.getAttribute('data-can-update') === 'true', derived: li?.querySelector('[data-derived]')?.getAttribute('data-derived') || null, button: !!li?.querySelector('button[data-action="engupd-update"]') }; }));
  check('check: Strata has no update button (its fake release has no engine feed or checksum)', others[0].button === false && others[0].can === false, JSON.stringify(others[0]));
  check('check: PolyStrata and Basalt offer one-click update (checksum from the release digest) and say what happens to prepared files', others[1].update && others[1].button && others[2].update && others[2].button && !!others[1].derived && !!others[2].derived, JSON.stringify(others.slice(1)));
  check('zh text has no 。 at the end of a line or text in the card', !/。\s*$/m.test(ui1), ui1.split(/\r?\n/).filter((x) => /。\s*$/.test(x)).join(' | '));
  await shot('02-check-zh');

  // ---- b) update with the model running ----
  await startModel('org/tiny-GGUF', 'tiny.gguf');
  check('a model (tiny.gguf) runs on build b100 before the update', (await inst()).state === 'running');
  await sleep(500);
  const dl0 = (await ctl()).dl_bytes;
  const confirmText = await confirmThrough('engupd-update', '03-confirm-update-zh');
  check('update asks first and says the running model stops and starts again', /tiny/.test(confirmText) && /停止/.test(confirmText) && /SHA-256/.test(confirmText), confirmText.replace(/\s+/g, ' '));
  await page.waitForSelector('#engupd-progress', { timeout: 20000 }).catch(() => {});
  await shot('04-updating-zh');
  await waitResult('update', 90000);
  await sleep(500);
  const r1 = await page.evaluate(() => ({ outcome: document.getElementById('engupd-result').dataset.outcome, state: document.getElementById('engupd-result').dataset.state, smoke: document.getElementById('engupd-smoke')?.dataset, model: document.getElementById('engupd-model')?.dataset, text: document.getElementById('engupd-result').innerText }));
  check('update: outcome "updated" b100 -> b200', r1.outcome === 'updated' && /b100/.test(r1.text) && /b200/.test(r1.text), r1.text.replace(/\s+/g, ' '));
  check('update: start-up test passed, using the user\'s model, with its steps', r1.smoke?.passed === 'true' && r1.smoke?.kind === 'model' && (await page.evaluate(() => [...document.querySelectorAll('#engupd-smoke [data-step]')].map((x) => x.dataset.step + ':' + x.dataset.ok).join(','))).includes('version:true'), JSON.stringify(r1.smoke));
  check('update: the running model was stopped and started again on the new build', r1.model?.restarted === 'true' && r1.model?.rolledBack === 'false' && (await inst()).state === 'running', JSON.stringify(r1.model));
  const stages = await page.evaluate(() => window.__stages);
  check('update: progress went through the stages (lookup ... switch)', ['lookup', 'download', 'smoke_test'].every((s) => stages.includes(s)), stages.join(' > '));
  const ctr = await ctl();
  check('update: only a few hundred KB were downloaded from the local fake', ctr.dl_bytes - dl0 > 0 && ctr.dl_bytes - dl0 < 5_000_000, `${ctr.dl_bytes - dl0} bytes, ${ctr.dl_hits} download request(s)`);
  let st = await installed();
  check('update: llama.cpp is on b200 now and b100 is kept as the previous build', st.installed_version === 'b200' && st.previous?.version === 'b100' && !st.update_available, `installed ${st.installed_version}, previous ${st.previous?.version}`);
  await shot('05-updated-zh');

  // ---- c) go back ----
  const rbText = await confirmThrough('engupd-back', '06-confirm-back-zh');
  check('go back asks first and names the model that stops', /b100/.test(rbText) && /tiny/.test(rbText), rbText.replace(/\s+/g, ' '));
  await waitResult('rollback', 60000);
  await sleep(500);
  st = await installed();
  const r2 = await attr('#engupd-result', 'data-outcome');
  check('go back: llama.cpp is on b100 again and the model is stopped', st.installed_version === 'b100' && (await inst()).state === 'stopped' && r2 === 'rolled_back', `installed ${st.installed_version}, outcome ${r2}`);
  await shot('07-back-zh');

  // ---- c2) PolyStrata and Basalt through the same dialog: update, go back, update again (the build is still there) ----
  for (const [id, nm, from, to, n] of [['polystrata', 'PolyStrata', '0.1.66', '0.1.66+e46c569f', 14], ['basalt', 'Basalt', 'v0.6.2', 'v0.7.1', 17]]) {
    const dl1 = (await ctl()).dl_bytes;
    const txt = await confirmThrough('engupd-update', `${n}-confirm-${id}-zh`, id);
    check(`${nm}: update asks first, names the engine and says where the checksum comes from`, txt.includes(nm) && /SHA-256/.test(txt), txt.replace(/\s+/g, ' '));
    await waitResult('update', 90000);
    await sleep(500);
    const u = await page.evaluate(() => ({ outcome: document.getElementById('engupd-result').dataset.outcome, engine: document.getElementById('engupd-progress')?.dataset.engine || null, smoke: document.getElementById('engupd-smoke')?.dataset, steps: [...document.querySelectorAll('#engupd-smoke [data-step]')].map((x) => x.dataset.step + ':' + x.dataset.ok).join(','), derived: document.getElementById('engupd-derived')?.dataset.derived || null, text: document.getElementById('engupd-result').innerText }));
    const s1 = await installedOf(id);
    check(`${nm}: updated ${from} -> ${to}, the old build is kept as the previous build`, u.outcome === 'updated' && s1.installed_version === to && s1.previous?.version === from, `${u.outcome}, installed ${s1.installed_version}, previous ${s1.previous?.version}`);
    check(`${nm}: the start-up test passed with its own steps`, u.smoke?.passed === 'true' && (id === 'basalt' ? u.steps.includes('flags:true') : u.steps.includes('vision:true') && u.steps.includes('engine:true')), u.steps);
    check(`${nm}: the result says what happens to prepared files`, !!u.derived, String(u.derived));
    check(`${nm}: only the release zip was downloaded (small)`, (await ctl()).dl_bytes - dl1 > 0 && (await ctl()).dl_bytes - dl1 < 5_000_000, `${(await ctl()).dl_bytes - dl1} bytes`);
    await shot(`${n + 1}-updated-${id}-zh`);
    const rb = await confirmThrough('engupd-back', null, id);
    check(`${nm}: go back asks first and names the engine`, rb.includes(nm) && rb.includes(from), rb.replace(/\s+/g, ' '));
    await waitResult('rollback', 60000);
    await sleep(500);
    const s2 = await installedOf(id);
    check(`${nm}: after go back ${from} is active again`, s2.installed_version === from, s2.installed_version);
    await shot(`${n + 2}-back-${id}-zh`);
    const dl2 = (await ctl()).dl_bytes;
    await confirmThrough('engupd-update', null, id);
    await waitResult('update', 90000);
    await sleep(500);
    const u2 = await page.evaluate(() => document.getElementById('engupd-result').dataset.outcome);
    const s3 = await installedOf(id);
    check(`${nm}: updating again switches to the build that is still there, no download`, u2 === 'switched' && s3.installed_version === to && (await ctl()).dl_bytes === dl2, `${u2}, installed ${s3.installed_version}, ${(await ctl()).dl_bytes - dl2} new bytes`);
  }

  // ---- d) the new build starts and passes the version test, but cannot load the model: automatic rollback ----
  rmSync(tiny); // no small plain model is left for the start-up test: it checks version and health only
  const split = `${lib}/models/org/split-GGUF/main/split-00001-of-00002.gguf`;
  mkdirSync(path.dirname(split), { recursive: true });
  writeFileSync(split, gguf());
writeFileSync(split.replace('00001-of', '00002-of'), gguf());
  await ctl('publish=300:model_crash');
  await startModel('org/split-GGUF', 'split-00001-of-00002.gguf');
  await clickCheck();
  st = await installed();
  check('model_crash build b300 is offered', st.latest_version === 'b300' && st.can_update, `latest ${st.latest_version}`);
  await confirmThrough('engupd-update');
  await waitResult('update', 90000);
  await sleep(1500);
  const r3 = await page.evaluate(() => ({ outcome: document.getElementById('engupd-result').dataset.outcome, smoke: document.getElementById('engupd-smoke')?.dataset, model: document.getElementById('engupd-model')?.dataset, text: document.getElementById('engupd-result').innerText }));
  check('rollback: the start-up test only checked version and health (no model to test with)', r3.smoke?.passed === 'true' && r3.smoke?.kind === 'version_and_health', JSON.stringify(r3.smoke));
  check('rollback: rolled_back = true and old_build_restarted = true', r3.model?.rolledBack === 'true' && r3.model?.oldBuildRestarted === 'true', JSON.stringify(r3.model));
  st = await installed();
  check('rollback: llama.cpp is back on b100 and the model runs again', st.installed_version === 'b100' && (await inst()).state === 'running', `installed ${st.installed_version}, instance ${(await inst()).state}`);
  await shot('08-auto-rollback-zh');
  check('rollback text says so in plain words', /回滚/.test(r3.text) && /旧版本/.test(r3.text), r3.text.replace(/\s+/g, ' '));

  // ---- e) a build that fails the start-up test ----
  await ctl('publish=400:crash');
  await clickCheck();
  await confirmThrough('engupd-update');
  await waitResult('update', 90000);
  await sleep(1000);
  const r4 = await page.evaluate(() => ({ outcome: document.getElementById('engupd-result').dataset.outcome, smoke: document.getElementById('engupd-smoke')?.dataset, text: document.getElementById('engupd-result').innerText }));
  st = await installed();
  check('crashing build: the start-up test fails, nothing is switched, b100 stays', r4.outcome === 'failed' && r4.smoke?.passed === 'false' && st.installed_version === 'b100', `${r4.outcome}, smoke ${JSON.stringify(r4.smoke)}, installed ${st.installed_version}`);
  check('crashing build: the model still runs', (await inst()).state === 'running', (await inst()).state);
  await shot('09-smoke-failed-zh');

  // ---- f) damaged download ----
  await ctl('corrupt=1&publish=500:ok');
  await clickCheck();
  await confirmThrough('engupd-update');
  await waitResult('update', 90000);
  await sleep(800);
  const r5 = await page.evaluate(() => ({ outcome: document.getElementById('engupd-result').dataset.outcome, text: document.getElementById('engupd-result').innerText }));
  st = await installed();
  check('damaged download: refused by the checksum, nothing installed', r5.outcome !== 'updated' && st.installed_version === 'b100', `${r5.outcome}: ${r5.text.replace(/\s+/g, ' ').slice(0, 200)}`);
  await shot('10-corrupt-zh');
  await ctl('corrupt=0');

  // ---- g) checksum that cannot be verified ----
  await ctl('no_digest=1&publish=600:ok');
  await clickCheck();
  st = await installed();
  const why = await attr('[data-engine="llama_cpp"] [data-why]', 'data-why');
  check('no verifiable checksum: no update button, the card says why', !st.can_update && !(await exists('[data-engine="llama_cpp"] [data-action="engupd-update"]')) && ['mirror_only', 'no_checksum'].includes(why), `trust ${st.trust}, blocked ${st.blocked}, why ${why}`);
  await shot('11-unverified-zh');
  const ws = await page.evaluate(() => { location.hash = '#/engines'; return true; });
  await ctl('no_digest=0&publish=700:ok');
  await toSettings();
  await clickCheck();
  st = await installed();
  check('digest back: the update is offered again', st.can_update && st.latest_version === 'b700');

  // ---- English ----
  await inv('settings_set', { req: { patch: { ui_language: 'en' } } });
  await page.reload();
  await page.waitForTimeout(2000);
  await toSettings();
  await clickCheck();
  const en = await card();
  check('English: the card has no Chinese and shows both versions', !/[\u4e00-\u9fff]/.test(en) && /b100/.test(en) && /b700/.test(en) && /Update to b700/.test(en), en.replace(/\s+/g, ' ').slice(0, 300));
  await shot('12-check-en');
  await page.evaluate(() => { location.hash = '#/engines'; });
  await page.waitForTimeout(1200);
  const note = await page.evaluate(() => document.getElementById('ws-engupd-note')?.innerText || '');
  check('the Engines page shows a note about the newer build, with a way to Settings', /b700/.test(note), note);
  await shot('13-engines-note-en');
  check('no script errors in the window', logsSeen().length === 0, logsSeen().join(' | '));
} catch (e) {
  check('proof run completed', false, e.stack || String(e));
  try { await shot('error'); } catch { /* ignore */ }
} finally {
  const c = await ctl().catch(() => ({}));
  writeFileSync(`${shots}/engupd-proof.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + `\n\nfake GitHub counters: ${JSON.stringify(c)}\n`);
  await app.close(true);
  gh.kill();
}
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);
