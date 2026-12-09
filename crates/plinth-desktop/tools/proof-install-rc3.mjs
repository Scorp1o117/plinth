// Release candidate 3 installer proof (the same walk as rc2, plus the engine card and the uninstall/reinstall round trip), on the built setup (target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe):
//   1. drive the setup through its own GUI pages with UI Automation (tools/drive-nsis.ps1), installing to a temp folder;
//   2. run the INSTALLED app with an empty profile and an empty library, and walk the whole first-run tutorial: hardware,
//      import the Qwen3-0.6B file that is already on disk (a hard link, nothing downloaded), library location, prepare and start
//      (the llama.cpp build already on disk is linked, not downloaded), chat in the app, chat through 127.0.0.1:17870;
//   3. switch the language; 4. drive the uninstaller through its GUI pages and check what stays.
// Screenshots: screenshots/install-rc3/. Output: install-rc3-proof.txt there.
// Phases: 1 setup GUI, 2 first-run tutorial and chat, 3 language, 4 engine update card (Basalt, no conversion), 5 token + uninstall GUI + reinstall GUI, settings and credential survive.
// Obsolete (0.1.0-rc3 walk, kept for the build record): it installs for real, so it refuses to start when Plinth is
// already installed for this user (issue #36, tools/installed-guard.mjs): run it in Windows Sandbox or a clean VM.
// Usage: node tools/proof-install-rc3.mjs      (env: PLINTH_WORK, PLINTH_PLAYWRIGHT_FROM, PLINTH_PROOF_DIR)
// <work> is PLINTH_WORK (see tools/workdir.mjs). Everything lives under <work>\tmp. <work>\models and the prototype folder are not touched; the model and
// the engine are only read (hard-linked into the test library from metrics-test-library).
import './clean-logs.mjs';
import { scrub } from './scrub.mjs';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { armProofCredentialCleanup, listProofCredentials } from './cred-clean.mjs';
import { refuseWhenPlinthInstalled } from './installed-guard.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
// Nothing is installed yet: stop before the setup replaces an installation this proof cannot put back.
refuseWhenPlinthInstalled('proof-install-rc3');
const root = path.join(here, '../../..');
const shots = path.join(here, '../screenshots/install-rc3');
mkdirSync(shots, { recursive: true });
const base = `${process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`}/install-rc3`;
const setup = `${base}/setup.exe`;
const inst = `${base}/app`;
const profile = `${base}/profile`;
const lib = `${base}/lib`;
const srcModelDir = `${WORK}/metrics-test-library/models/Qwen/Qwen3-0.6B-GGUF/main`;
const srcModel = `${srcModelDir}/Qwen3-0.6B-Q8_0.gguf`;
const srcEngines = `${WORK}/metrics-test-library/engines`;
// The test inputs live in the maintainer's work folder, not in the checkout: stop with a clear message when they are not there.
for (const [what, p] of [['the test model folder', srcModelDir], ['the test engine folder', srcEngines]]) {
  if (!existsSync(p)) { console.error(`proof-install-rc3: ${what} is missing: ${p}\nSet PLINTH_WORK to the folder that holds metrics-test-library (and, for scratch output, tmp). It is ${process.env.PLINTH_WORK ? 'set to ' + process.env.PLINTH_WORK : 'not set, so the folder above this checkout was used'}.`); process.exit(2); }
}
const CRED = 'Plinth/test-rc3-install'; // a throw-away Credential Manager prefix: the owner's real entries are never touched
// Every entry under this prefix is deleted on the way out, whichever way that is (exit, error, Ctrl+C).
const cleanupCredentials = armProofCredentialCleanup(CRED, { name: 'proof-install-rc3' });
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// PowerShell 7 when present (Windows PowerShell 5.1 loses its Security module under some launchers)
const PS = spawnSync('pwsh', ['-NoProfile', '-Command', '1']).status === 0 ? 'pwsh' : 'powershell';
const ps = (c) => execFileSync(PS, ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', c], { encoding: 'utf8' }).trim();
const desktopLnk = path.join(process.env.USERPROFILE, 'Desktop', 'Plinth.lnk');
const startLnk = path.join(process.env.APPDATA, 'Microsoft/Windows/Start Menu/Programs/Plinth.lnk');
const uninstKey = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Plinth';
const win = (p) => p.replace(/\//g, '\\');
const drive = (args) => {
  const code = spawnSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'drive-nsis.ps1'), ...args, '-Shots', shots], { stdio: 'ignore' }).status;
  // the page logs are written by the PowerShell driver: scrub them (install paths) before anything reads or commits them
  for (const f of readdirSync(shots)) if (/-gui-log\.txt$/.test(f)) { const t = readFileSync(`${shots}/${f}`, 'utf8'); if (scrub(t) !== t) writeFileSync(`${shots}/${f}`, scrub(t)); }
  return code;
};
const logOf = (prefix) => (existsSync(`${shots}/${prefix}-gui-log.txt`) ? readFileSync(`${shots}/${prefix}-gui-log.txt`, 'utf8').replace(/^\uFEFF/, '') : '');

cleanupCredentials({ quiet: true }); // leftovers from an earlier run under this prefix
// ---- clean start (the setup is the one that was just built)
if (!existsSync(setup)) { mkdirSync(base, { recursive: true }); }
spawnSync('powershell', ['-NoProfile', '-Command', `Copy-Item '${win(path.join(root, 'target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe'))}' '${win(setup)}' -Force`]);
if (existsSync(`${inst}/uninstall.exe`)) spawnSync(`${inst}/uninstall.exe`, ['/S'], { stdio: 'ignore' });
await sleep(2000);
rmSync(inst, { recursive: true, force: true });
rmSync(profile, { recursive: true, force: true });
rmSync(lib, { recursive: true, force: true });
for (const f of readdirSync(shots)) if (/^(install|uninstall|reinstall)-gui|^rc3-/.test(f)) rmSync(`${shots}/${f}`);
mkdirSync(lib, { recursive: true });
check('before: the test profile and the test library are empty', !existsSync(profile) && readdirSync(lib).length === 0);
check('before: no earlier Plinth install, shortcut or Windows entry on this PC', !existsSync(desktopLnk) && !existsSync(startLnk) && ps(`Test-Path ${uninstKey}`) === 'False');

// ---- 1. the installer's own GUI
const code = drive(['-Exe', win(setup), '-SetupArgs', `/D=${win(inst)}`, '-Prefix', 'install', '-Uncheck', 'Plinth', '-TimeoutSec', '150']);
const glog = logOf('install');
const pages = (glog.match(/^page \d+/gm) || []).length;
check('setup GUI: driven through its pages with UI Automation, finished by itself', code === 0 && pages >= 4 && /press \[/.test(glog), `exit ${code}, ${pages} pages`);
check('setup GUI: the "run Plinth" box on the finish page was cleared, the desktop-shortcut box left on', /clicked check box \[[^\]]*Plinth[^\]]*\] -> 0/.test(glog) && existsSync(desktopLnk), glog.split('\n').filter((l) => /check box/.test(l)).join(' | '));
const files = existsSync(inst) ? readdirSync(inst, { recursive: true }).map(String).sort() : [];
check('installed: program, uninstaller and licenses are in the install folder', ['plinth-desktop.exe', 'uninstall.exe', 'licenses\\THIRD-PARTY-NOTICES.txt', 'licenses\\LICENSE.txt'].every((f) => files.includes(f)), files.slice(0, 8).join(', '));
const reg = ps(`Get-ItemProperty ${uninstKey} | Select DisplayName,Publisher,DisplayVersion | ConvertTo-Json -Compress`);
check('installed: Windows lists Plinth 0.1.0 by SC117 (per-user entry)', /"DisplayName":"Plinth"/.test(reg) && /"Publisher":"SC117"/.test(reg) && /"DisplayVersion":"0.1.0"/.test(reg), reg);
check('installed: Start menu shortcut and desktop shortcut exist', existsSync(startLnk) && existsSync(desktopLnk));
check('installed: the setup is not Authenticode-signed (SmartScreen will warn), as the release notes say', ps(`(Get-AuthenticodeSignature '${win(setup)}').Status`) === 'NotSigned');

// ---- 2. the installed app, empty profile, empty library
process.env.PLINTH_EXE = `${inst}/plinth-desktop.exe`;
const { launch } = await import('./drive.mjs');
mkdirSync(profile, { recursive: true });
check('the profile folder has no settings.json before the first start', !existsSync(`${profile}/settings.json`));
const app = await launch({ data: profile, port: 9281, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_ENGINE_SCAN: win(srcEngines), PLINTH_CRED_TARGET: CRED, PLINTH_OPEN_LOG: `${base}/open.log` } });
const { page } = app;
const inv = (c, a) => page.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
const shot = (n) => page.screenshot({ path: `${shots}/rc3-${n}.png` });
const click = (action, sel = '') => page.locator(`[data-action="${action}"]${sel}`).first().click();
const ino = (p) => statSync(p, { bigint: true }).ino;
let fatal = null;
try {
  await page.waitForSelector('#onb-t', { timeout: 30000 });
  check('first start: the first-run tutorial opens on its own (empty profile)', true, (await page.locator('#onb-t').first().textContent()).trim());
  await shot('01-welcome');
  let st = await inv('settings_get');
  // the library lives in the empty test folder (the tutorial would offer D:\\Plinth, which this proof does not use)
  await inv('settings_set', { req: { patch: { library_root: win(lib) } } });
  await page.waitForTimeout(500);
  check('first start: the library is empty (no model listed, library folder has no files)', (await inv('library_list')).length === 0 && readdirSync(lib, { recursive: true }).map(String).filter((f) => /\.gguf$/i.test(f)).length === 0);
  await click('onb-next'); await page.waitForTimeout(1500); await shot('02-hardware');
  const hw = await inv('hardware_profile');
  check('tutorial: the hardware check sees this PC', !!hw && !!(hw.ram || hw.gpus || hw.cpu), JSON.stringify(hw).slice(0, 120));
  await click('onb-next'); await page.waitForTimeout(1500);
  await page.waitForSelector('#onb-path', { timeout: 30000 });
  await shot('03-models');
  // import the model that is already on disk
  await page.fill('#onb-path', win(srcModelDir));
  await page.press('#onb-path', 'Enter');
  await page.waitForSelector('[data-action="onb-import-use"]', { timeout: 60000 });
  await shot('04-import-found');
  await click('onb-import-use');
  await page.waitForFunction(() => !document.getElementById('onb-next')?.getAttribute('aria-disabled')?.includes('true'), null, { timeout: 120000 });
  const libList = JSON.stringify(await inv('library_list'));
  const inLib = readdirSync(lib, { recursive: true }).map(String).filter((f) => /\.gguf$/i.test(f));
  check('import: the Qwen3-0.6B file from disk is in the library (by link, not downloaded)', /Qwen3-0\.6B/.test(libList) && inLib.length === 1, inLib.join(', '));
  if (inLib.length === 1) check('import: it is a hard link of the file on disk (same file, no new bytes)', ino(`${lib}/${inLib[0].replace(/\\/g, '/')}`) === ino(srcModel) && statSync(`${lib}/${inLib[0].replace(/\\/g, '/')}`).size === statSync(srcModel).size, `${statSync(srcModel).size} bytes`);
  await shot('05-imported');
  await click('onb-next'); await page.waitForTimeout(1200); await shot('06-location');
  check('location: the library stays in the test folder', (await inv('settings_get')).library_root.toLowerCase() === win(lib).toLowerCase(), (await inv('settings_get')).library_root);
  await click('onb-next'); await page.waitForTimeout(800); await shot('07-prepare');
  await click('onb-run');
  await page.waitForTimeout(4000); await shot('08-preparing');
  const deadline = Date.now() + 5 * 60_000;
  let errText = '';
  while (Date.now() < deadline) {
    errText = await page.evaluate(() => [...document.querySelectorAll('#onb-body .err-block')].map((e) => e.innerText).join(' | '));
    if (errText) break;
    if (await page.evaluate(() => document.getElementById('onb-in') && !document.getElementById('onb-in').disabled)) break;
    await page.waitForTimeout(2000);
  }
  if (errText) { await shot('err'); check('prepare and start reached the chat step', false, errText.replace(/\s+/g, ' ').slice(0, 300)); throw new Error('prepare failed'); }
  await page.waitForSelector('#onb-in:not([disabled])', { timeout: 60000 });
  await shot('09-chat-ready');
  const engDirs = existsSync(`${lib}/engines/llama_cpp`) ? readdirSync(`${lib}/engines/llama_cpp`) : [];
  check('prepare: llama.cpp is in the new library from the build already on disk (nothing downloaded)', engDirs.length >= 1, engDirs.join(', '));
  const instState = (await inv('instance_status')).instance;
  check('start: the model runs on the installed app', instState.state === 'running' && /Qwen3-0\.6B/i.test(instState.file || instState.name || ''), `${instState.state} ${instState.file}`);
  await page.fill('#onb-in', '用一句话介绍你自己');
  await click('onb-send');
  await page.waitForFunction(() => document.getElementById('onb-send')?.dataset.action === 'onb-send' && document.querySelectorAll('#onb-list .msg').length >= 2, null, { timeout: 120000 });
  await page.waitForTimeout(800); await shot('10-chat-reply');
  const reply = await page.evaluate(() => [...document.querySelectorAll('#onb-list .msg')].map((m) => m.innerText).join(' || '));
  check('chat in the app: the model answered', reply.length > 20, reply.replace(/\s+/g, ' ').slice(0, 200));
  // from outside, through the fixed address
  const res = await fetch('http://127.0.0.1:17870/v1/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ model: 'plinth', messages: [{ role: 'user', content: 'Reply with the single word: pong' }], max_tokens: 24, chat_template_kwargs: { enable_thinking: false } }) });
  const body = await res.json().catch(() => ({}));
  const text = body.choices?.[0]?.message?.content || '';
  check('chat through 127.0.0.1:17870 works (OpenAI-style request from outside the app)', res.ok && text.trim().length > 0, `HTTP ${res.status}, reply ${JSON.stringify(text.slice(0, 60))}`);
  const models = await (await fetch('http://127.0.0.1:17870/v1/models')).json().catch(() => ({}));
  check('the gateway lists the model at /v1/models', (models.data || []).length >= 1, JSON.stringify((models.data || []).map((m) => m.id)).slice(0, 120));
  await click('onb-next'); await page.waitForTimeout(800); await shot('11-connect');
  for (let i = 0; i < 4 && (await page.locator('#onb-next').getAttribute('data-action')) === 'onb-next'; i++) { await click('onb-next'); await page.waitForTimeout(800); await shot('11-more-' + i); }
  await click('onb-finish'); await page.waitForTimeout(1500);
  check('tutorial: finished, the workspace opens and the tutorial does not come back', (await inv('settings_get')).onboarding?.done === true, JSON.stringify((await inv('settings_get')).onboarding));
  await shot('12-workspace-zh');
  // ---- 3. language
  const zhNav = await page.evaluate(() => document.querySelector('nav, #nav, .rail')?.innerText || document.body.innerText.slice(0, 300));
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(1200);
  await page.locator('input[name=ui_language][value=en]').check({ force: true });
  await page.waitForTimeout(2000);
  st = await inv('settings_get');
  const enText = await page.evaluate(() => document.body.innerText);
  check('language: switching to English changes the whole window without a restart', st.ui_language === 'en' && st.ui_language_effective === 'en' && /Settings/.test(enText) && /Workspace|Models/.test(enText) && !/[\u4e00-\u9fff]/.test(enText.replace(/中文|简体中文/g, '')), `ui_language ${st.ui_language}, effective ${st.ui_language_effective}`);
  await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
  await shot('13-settings-en');
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(1500); await shot('14-workspace-en');
  await page.locator('input[name=ui_language][value=zh-CN]').check({ force: true }).catch(() => {});
  check('language: the Chinese window had Chinese navigation before the switch', /[\u4e00-\u9fff]/.test(zhNav), zhNav.replace(/\s+/g, ' ').slice(0, 60));
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('instance_stop'));
  await page.waitForTimeout(4000);
  check('the model stops cleanly', (await inv('instance_status')).instance.state === 'stopped', (await inv('instance_status')).instance.state);
} catch (e) { fatal = e; check('proof ran to the end', false, String(e).slice(0, 300)); try { await shot('failed'); } catch { /* ignore */ } }
await app.close(true);
await sleep(2000);

// ---- 4. the engine update card: Basalt 0.7.1 offered, the saved Qwen4 pack (made by v0.6.2) needs a conversion with the requantize step.
// A throw-away library whose engines/ and derived/ are junctions to engines-test-library-prep (Basalt v0.6.2 and its prepared pack, no model files).
// Only the check is run. Nothing is updated and nothing is converted: the folders are listed before and after, and no converter process may appear.
const profileE = `${base}/profile-eng`;
const libB = `${base}/lib-basalt`;
const prep = `${WORK}/engines-test-library-prep`;
if (!existsSync(prep)) { console.error(`proof-install-rc3: the prepared engine folder is missing: ${prep}\nSet PLINTH_WORK to the folder that holds engines-test-library-prep.`); process.exit(2); }
rmSync(profileE, { recursive: true, force: true });
mkdirSync(libB, { recursive: true });
for (const d of ['engines', 'derived']) if (!existsSync(`${libB}/${d}`)) ps(`New-Item -ItemType Junction -Path '${win(libB)}\\${d}' -Target '${win(prep)}\\${d}' | Out-Null`);
const listing = () => ps(`Get-ChildItem '${win(prep)}\\derived','${win(prep)}\\engines' -Recurse -Depth 3 -Force | ForEach-Object { $_.FullName + '|' + $_.Length + '|' + $_.LastWriteTimeUtc.Ticks } | Out-String`);
const procs = () => ps(`(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -match '^(python|basalt|convert)' } | Measure-Object).Count`);
const listBefore = listing(); const procsBefore = procs();
const app2 = await launch({ data: profileE, port: 9283, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
try {
  const p2 = app2.page;
  const inv2 = (c, a) => p2.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
  await p2.waitForSelector('#onb-t', { timeout: 30000 });
  const runCheck = async (lang, name) => {
    await inv2('settings_set', { req: { patch: { library_root: win(libB), ui_language: lang, onboarding: { done: true, step: 8 } } } });
    await p2.reload(); await p2.waitForTimeout(2500);
    await p2.evaluate(() => { location.hash = '#/settings'; }); await p2.waitForTimeout(1500);
    await p2.locator('[data-action="engupd-check"]').first().click();
    await p2.waitForSelector('#engupd-list li[data-engine="basalt"]', { timeout: 120000 });
    await p2.waitForTimeout(800);
    await p2.locator('#sec-engupd').scrollIntoViewIfNeeded();
    await p2.screenshot({ path: `${shots}/rc3-${name}.png` });
    return p2.evaluate(() => { const li = document.querySelector('#engupd-list li[data-engine="basalt"]'); const d = li?.querySelector('[data-derived]'); return { text: li?.innerText.replace(/\s+/g, ' ') || '', derived: d?.dataset.derived || null, derivedText: d?.innerText || '', update: li?.dataset.updateAvailable, can: li?.dataset.canUpdate }; });
  };
  const en = await runCheck('en', '15-engine-card-en');
  check('engine card (English): Basalt shows the installed v0.6.2 and the latest v0.7.1', /0\.6\.2/.test(en.text) && /0\.7\.1/.test(en.text) && en.update === 'true', en.text.slice(0, 160));
  check('engine card (English): the saved files are marked "needs conversion (requantize)" with Q6_K, Q8_0, size and minutes', en.derived === 'needs_conversion_requant' && /Q6_K/.test(en.derivedText) && /Q8_0/.test(en.derivedText) && /45\.2 GB/.test(en.derivedText) && /about 10 min/.test(en.derivedText) && /never starts that by itself/.test(en.derivedText), en.derivedText.slice(0, 260));
  const raw = await inv2('engine_updates_check', { req: { refresh: false } });
  const bas = (raw.engines || []).find((e) => e.id === 'basalt') || {};
  const d = bas.derived || {};
  check('engine card (backend answer): installed v0.6.2, latest v0.7.1, derived status needs_conversion_requant, 45 GB class, about 10 minutes', /0\.6\.2/.test(bas.installed_version || '') && bas.latest_version === 'v0.7.1' && d.status === 'needs_conversion_requant' && d.what === 'pack' && d.conversion_minutes === 10, JSON.stringify({ installed: bas.installed_version, latest: bas.latest_version, trust: bas.trust, status: d.status, bytes: d.conversion_bytes, minutes: d.conversion_minutes, can_update: bas.can_update }));
  const zh = await runCheck('zh-CN', '16-engine-card-zh');
  check('engine card (Chinese): the same state, worded in Chinese', zh.derived === 'needs_conversion_requant' && /[\u4e00-\u9fff]/.test(zh.derivedText) && /Q6_K/.test(zh.derivedText), zh.derivedText.slice(0, 120));
  check('engine card: the check only looked: no Basalt update or conversion started', (await inv2('engine_update_status')).busy === false && (await inv2('instance_status')).instance.state !== 'running');
} catch (e) { check('engine card proof ran to the end', false, String(e).slice(0, 300)); try { await app2.page.screenshot({ path: `${shots}/rc3-engine-failed.png` }); } catch { /* ignore */ } }
await app2.close();
await sleep(2000);
check('engine card: the prepared Basalt folders (engines, derived) are unchanged after the check', listing() === listBefore);
check('engine card: no converter, python or basalt process was started', procs() === procsBefore, `${procsBefore} before, ${procs()} after`);

// ---- 5. token, then uninstall (GUI), reinstall (GUI): settings, library and the Credential Manager entry must survive
const SECRET = 'hf_RC3SURVIVEabcdefghijklmnopqrstuvwxyz0123';
const credLine = () => ps('cmdkey /list').toLowerCase().includes(`${CRED}/secret/hf_token`.toLowerCase());
const keep = { language: null, root: null };
const app3 = await launch({ data: profile, port: 9284, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
try {
  const inv3 = (c, a) => app3.page.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
  await app3.page.waitForTimeout(3000);
  await inv3('settings_set', { req: { patch: { ui_language: 'en', hf_token: SECRET } } });
  await app3.page.waitForTimeout(800);
  const s3 = await inv3('settings_get');
  keep.language = s3.ui_language; keep.root = s3.library_root;
  check('before uninstall: token saved (token_set true) in the credential entry, language en, library folder set', s3.token_set === true && credLine() && s3.ui_language === 'en' && /install-rc3/i.test(String(s3.library_root).replace(/\\/g, '/')), `token_set ${s3.token_set}, credential entry ${credLine()}, ${s3.ui_language}`);
  check('before uninstall: settings.json does not hold the token', !readFileSync(`${profile}/settings.json`, 'utf8').includes(SECRET));
} catch (e) { check('token save ran', false, String(e).slice(0, 300)); }
await app3.close(true);
await sleep(2000);
const ucode = drive(['-Exe', win(`${inst}/uninstall.exe`), '-Prefix', 'uninstall', '-ByTitle', 'Plinth', '-TimeoutSec', '120']);
for (let i = 0; i < 20 && existsSync(`${inst}/plinth-desktop.exe`); i++) await sleep(1000);
await sleep(1500);
const ulog = logOf('uninstall');
check('uninstaller GUI: driven through its pages with UI Automation', ucode === 0 && /press \[/.test(ulog), `exit ${ucode}, ${(ulog.match(/^page \d+/gm) || []).length} pages`);
check('uninstall: the program files are gone', !existsSync(`${inst}/plinth-desktop.exe`), existsSync(inst) ? readdirSync(inst).join(', ') : '');
check('uninstall: Start menu shortcut, desktop shortcut and the Windows entry are gone', !existsSync(startLnk) && !existsSync(desktopLnk) && ps(`Test-Path ${uninstKey}`) === 'False');
check('uninstall: settings stay (settings.json in the profile)', existsSync(`${profile}/settings.json`));
check('uninstall: the Credential Manager entry stays (the uninstaller does not delete saved secrets, as the uninstall page says)', credLine());
check('uninstall: the model library stays, and the original model file on disk is untouched', readdirSync(lib, { recursive: true }).map(String).some((f) => /\.gguf$/i.test(f)) && existsSync(srcModel));
const rcode = drive(['-Exe', win(setup), '-SetupArgs', `/D=${win(inst)}`, '-Prefix', 'reinstall', '-Uncheck', 'Plinth', '-TimeoutSec', '150']);
const rlog = logOf('reinstall');
check('reinstall: setup GUI driven again, finished by itself', rcode === 0 && (rlog.match(/^page \d+/gm) || []).length >= 4, `exit ${rcode}`);
check('reinstall: program, uninstaller, shortcuts and the Windows entry are back', existsSync(`${inst}/plinth-desktop.exe`) && existsSync(`${inst}/uninstall.exe`) && existsSync(startLnk) && existsSync(desktopLnk) && ps(`Test-Path ${uninstKey}`) === 'True');
const app4 = await launch({ data: profile, port: 9285, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
try {
  const inv4 = (c, a) => app4.page.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
  await app4.page.waitForTimeout(4000);
  const s4 = await inv4('settings_get');
  check('after reinstall: the same settings (language, library folder, tutorial done) and the token is still set', s4.ui_language === keep.language && s4.library_root === keep.root && s4.onboarding?.done === true && s4.token_set === true, `${s4.ui_language}, token_set ${s4.token_set}, tutorial done ${s4.onboarding?.done}`);
  check('after reinstall: the first-run tutorial does not open again', (await app4.page.locator('#onb-t').count()) === 0);
  check('after reinstall: the library still lists the model', /Qwen3-0\.6B/.test(JSON.stringify(await inv4('library_list'))));
  await app4.page.screenshot({ path: `${shots}/rc3-17-after-reinstall.png` });
} catch (e) { check('after reinstall checks ran', false, String(e).slice(0, 300)); }
await app4.close(true);
await sleep(1500);
cleanupCredentials();
const leftCreds = listProofCredentials(CRED);
check('clean-up: no credential under the throw-away prefix is left (the token and every other entry)', leftCreds.length === 0, leftCreds.join(', '));
const failed = results.filter((x) => !x.ok);
writeFileSync(`${shots}/install-rc3-proof.txt`, results.map((x) => `${x.ok ? 'PASS' : 'FAIL'}  ${x.name}${x.detail ? '  ' + x.detail : ''}`).join('\n') + `\n\n${results.length - failed.length}/${results.length} checks passed\n`);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
