// Update flow against a local server (old 0.1.0 -> new 0.2.0), with the local test key. Needs the build made by
// `tools/update-test/build-test-exe.ps1` (the test public key compiled in) and `tools/update-test/prepare.ps1`.
// Cases: nothing newer, tampered package, package signed with another key, an old manifest whose notes are the placeholder
// "Plinth <version>", then a valid update in "only remind" and in "auto download, install on next start" mode, then the
// restart that installs it (the installer is a stand-in that only writes a line to a log). The manifest notes are multi-line
// (English first, then Chinese), and the Updates card is checked for the notes, the expand control and the release link in
// the available and the ready state, with 1280x800 screenshots in both themes. Usage: node tools/proof-update.mjs
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/update');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const srv = `${base}/update-server`;
const data = `${base}/proof-update-profile`;
const instLog = `${base}/proof-update-installer.log`;
const PORT = 8123;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };

rmSync(data, { recursive: true, force: true });
rmSync(instLog, { force: true });
rmSync(`${srv}/requests.log`, { force: true });
const server = spawn('node', [path.join(here, 'update-test/update-server.mjs'), srv, String(PORT)], { stdio: 'ignore' });
await sleep(700);
const env = { PLINTH_FAKE_INSTALL_LOG: instLog, PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_OPEN_LOG: `${base}/proof-update-open.log` };

let app = await launch({ data, env, port: 9231 });
let page = app.page;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const point = (p, mode = 'auto') => inv('settings_set', { req: { patch: { update_endpoint: `http://127.0.0.1:${PORT}/${p}/latest.json`, update_mode: mode } } });
const pending = () => existsSync(`${data}/updates/pending.bin`);
const RELEASE = 'https://github.com/Scorp1o117/plinth/releases/tag/v0.2.0';
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
/** The window at 1280x800 with the Updates card in view, light and dark. */
const shotUpdate = async (name) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.locator('#sec-update').scrollIntoViewIfNeeded().catch(() => {});
  for (const t of ['light', 'dark']) {
    await theme(t); await page.waitForTimeout(300);
    await page.screenshot({ path: `${shots}/${name}-${t}.png` });
  }
  await theme('light');
};
try {
  await page.waitForTimeout(3500);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.reload();
  await page.waitForTimeout(1500);
  let st = await inv('update_status');
  check('the test public key is compiled in and the old version is 0.1.0', st.key_configured === true && st.current === '0.1.0', `current ${st.current}, key_configured ${st.key_configured}`);
  // the build's own source (release-config.env): the latest release of Scorp1o117/plinth. Nothing is asked from it here (no network).
  check('default build: the update source is the latest GitHub release of Scorp1o117/plinth, and no setting overrides it', (await inv('settings_get')).update_endpoint === '' && st.source_configured === true && st.endpoint === 'https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json', JSON.stringify({ endpoint: st.endpoint, source_configured: st.source_configured }));

  await point('same');
  st = await inv('update_check', { req: { manual: true } });
  check('nothing newer: "already the newest"', st.state === 'none', JSON.stringify({ state: st.state, message: st.message }));

  await point('badsig');
  let err = '';
  try { st = await inv('update_check', { req: { manual: true } }); } catch (e) { err = String(e); }
  st = await inv('update_status');
  check('package changed after signing is rejected', st.state === 'error' && st.rejected === true && !pending(), `${st.state}: ${st.message}`);
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(800);
  await page.screenshot({ path: `${shots}/update-rejected.png` });

  await point('foreignkey');
  try { await inv('update_check', { req: { manual: true } }); } catch (e) { err = String(e); }
  st = await inv('update_status');
  check('package signed with another key is rejected', st.state === 'error' && !pending(), `${st.state}: ${st.message}`);
  check('nothing was installed after the two rejections', !existsSync(instLog));

  // An old latest.json (the one published for 0.1.1) carries only the placeholder "Plinth <version>": the card must not
  // show that as an introduction, but the link to the release page must still be there.
  mkdirSync(`${srv}/oldnotes`, { recursive: true });
  writeFileSync(`${srv}/oldnotes/latest.json`, JSON.stringify({ ...JSON.parse(readFileSync(`${srv}/ok/latest.json`, 'utf8')), notes: 'Plinth 0.2.0' }));
  await point('oldnotes', 'remind');
  st = await inv('update_check', { req: { manual: true } });
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(800);
  check('old latest.json with placeholder notes: the version is announced, no notes block is shown', st.state === 'available' && st.version === '0.2.0' && st.notes === 'Plinth 0.2.0' && (await page.locator('#upd-notes').count()) === 0, JSON.stringify({ state: st.state, notes: st.notes }));
  check('old latest.json with placeholder notes: "View release notes" still leads to the new version', st.release_url === RELEASE && (await page.locator('[data-action="upd-release-notes"]').isVisible()) && (await page.locator('[data-action="upd-release-notes"]').getAttribute('data-url')) === RELEASE, st.release_url);

  await point('ok', 'remind');
  st = await inv('update_check', { req: { manual: true } });
  check('"only remind": the new version is announced, not downloaded', st.state === 'available' && st.version === '0.2.0' && !pending(), `${st.state} ${st.version}`);
  check('available: update_status carries the release page of the new version', st.release_url === RELEASE, st.release_url);
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(800);
  await page.screenshot({ path: `${shots}/update-available.png` });
  const cardNotes = await page.locator('#upd-notes').innerText();
  check('available: the card says what changed, line by line, English first (the manifest notes)', cardNotes.includes('Update test 0.2.0: what changed') && cardNotes.includes('The Updates card shows these notes, line by line.') && cardNotes.indexOf('The Updates card shows') < cardNotes.indexOf('中文测试说明') && cardNotes.split('\n').filter((l) => l.trim()).length >= 4, JSON.stringify(cardNotes.split('\n').slice(0, 2)));
  check('available: the first eight lines are shown, so the last Chinese bullet waits for "show all notes"', !cardNotes.includes('还会给出这一版本的发布页链接'));
  const more = page.locator('[data-action="upd-notes-more"]');
  check('available: more than eight lines, so "show all notes" is offered', await more.isVisible());
  await more.click();
  await page.waitForTimeout(250);
  check('available: "show all notes" reveals the rest', (await page.locator('#upd-notes').innerText()).includes('还会给出这一版本的发布页链接') && (await more.getAttribute('aria-expanded')) === 'true');
  await more.click();
  await page.waitForTimeout(250);
  check('available: collapsing hides the rest again', !(await page.locator('#upd-notes').innerText()).includes('还会给出这一版本的发布页链接'));
  const link = page.locator('[data-action="upd-release-notes"]');
  check('available: "View release notes" is visible and points at the tag page of 0.2.0', (await link.isVisible()) && (await link.getAttribute('data-url')) === RELEASE, await link.getAttribute('data-url'));
  await shotUpdate('update-notes-available');

  await point('ok', 'auto');
  st = await inv('update_check', { req: { manual: true } });
  st = await inv('update_status');
  check('"auto": downloaded, verified, kept for the next start', st.state === 'ready' && pending() && st.pending?.version === '0.2.0', `${st.state}, pending ${JSON.stringify(st.pending)}`);
  check('ready: pending carries the notes and the release page of the downloaded version', (st.pending?.notes || '').includes('Update test 0.2.0: what changed') && st.pending?.release_url === RELEASE, JSON.stringify({ first: (st.pending?.notes || '').split('\n')[0], url: st.pending?.release_url }));
  const readyNotes = await page.locator('#upd-notes').innerText();
  check('ready: the card still shows the notes of the downloaded version', readyNotes.includes('Update test 0.2.0: what changed') && readyNotes.includes('中文测试说明'), JSON.stringify(readyNotes.split('\n').slice(0, 2)));
  const readyLink = page.locator('[data-action="upd-release-notes"]');
  check('ready: "View release notes" is visible for the downloaded version', (await readyLink.isVisible()) && (await readyLink.getAttribute('data-url')) === RELEASE, await readyLink.getAttribute('data-url'));
  check('the installer has not run yet', !existsSync(instLog));
  await page.waitForTimeout(600);
  await page.screenshot({ path: `${shots}/update-ready.png` });
  await shotUpdate('update-notes-ready');
} finally {
  await app.close(true);
}
await sleep(1500);

// restart: the pending package is verified again and the installer starts, the app exits
app = await launch({ data, env, port: 9232 });
let exited = false;
app.proc.on('exit', () => { exited = true; });
for (let i = 0; i < 40 && !exited; i++) await sleep(500);
await sleep(1500);
const log = existsSync(instLog) ? readFileSync(instLog, 'utf8').trim() : '';
check('next start: the stand-in installer ran with the updater arguments', /installer started, args: .*\/UPDATE/.test(log), log);
check('next start: the app exited to let the installer replace it', exited);
try { await app.close(true); } catch { /* already gone */ }

// a second start: the attempted package is dropped, not installed again
rmSync(instLog, { force: true });
app = await launch({ data, env, port: 9233 });
await sleep(4000);
const left = existsSync(`${data}/updates/pending.bin`);
check('second start does not run the installer again and drops the package', !existsSync(instLog) && !left, `installer log present: ${existsSync(instLog)}, package left: ${left}`);
await app.close(true);

const reqs = existsSync(`${srv}/requests.log`) ? readFileSync(`${srv}/requests.log`, 'utf8').trim().split('\n') : [];
writeFileSync(`${shots}/update-proof.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + '\n\nserver requests:\n' + reqs.join('\n') + '\n');
server.kill();
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);


