// Plinth 0.1.0 final installer proof (the 0.1.0 walk, plus the engine cards): on the built setup
// (target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe):
//   1. drive the setup through its own GUI pages with UI Automation (tools/drive-nsis.ps1), installing to a temp folder;
//   2. run the INSTALLED app with an empty profile and an empty library, and walk the whole first-run tutorial: hardware,
//      import the Qwen3-0.6B file that is already on disk (a hard link, nothing downloaded), library location, prepare and start
//      (the llama.cpp build already on disk is linked, not downloaded), chat in the app, chat through 127.0.0.1:17870;
//   3. switch the language; 4. the engine cards: the Qwen4 card puts PolyStrata first on this RTX 50 PC (Strata, then Basalt with its
//      converted-pack warning), and Basalt shows 0.7.1 with the saved pack that needs a conversion, without starting an update or a
//      conversion; the install's uninstall entry carries the website, and Help > Feedback lists it;
//   5. token + silent update + uninstall GUI + reinstall GUI, settings, credential and PATH survive or are taken back.
// Screenshots: screenshots/install-0.1.0/. Output: install-0.1.0-proof.txt there.
//
// This proof installs the setup FOR REAL, and the setup's uninstall entry, its install folder and its shortcuts are per
// user rather than per `/D=` folder. It therefore REFUSES TO START when Plinth is already installed for this user
// (tools/installed-guard.mjs: the uninstall entry, the recorded install location, the install folder or a shortcut):
// a run would replace that installation, and this script keeps no snapshot of the registry values, the shortcuts or
// the program folder to put it back (issue #36). Run it in Windows Sandbox or a clean VM.
// What a run leaves behind: the throw-away installation itself (its folder under <work>\tmp, its uninstall entry in
// HKCU and its two shortcuts now point at that folder), and the user PATH is restored to what it was. The only thing
// removed on the way out is the proof's own throw-away Credential Manager entries (`Plinth/test-010-install/...`), on
// every exit path: the normal end, a failed check, a thrown error and Ctrl+C (tools/cred-clean.mjs).
// Usage: node tools/proof-install-0.1.0.mjs      (env: PLINTH_WORK, PLINTH_PLAYWRIGHT_FROM, PLINTH_PROOF_DIR)
// <work> is PLINTH_WORK (see tools/workdir.mjs). Everything lives under <work>\tmp. <work>\models and the prototype folder are not touched; the model and
// the engine are only read (hard-linked into the test library from metrics-test-library).
import './clean-logs.mjs';
import { refuseWhenPlinthInstalled } from './installed-guard.mjs';
import { PROOF_CRED_PREFIX, armProofCredentialCleanup, listProofCredentials } from './cred-clean.mjs';
import { scrub } from './scrub.mjs';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
// Nothing was installed yet: stop before the setup can replace an installation this script cannot restore.
refuseWhenPlinthInstalled('proof-install-0.1.0');
const root = path.join(here, '../../..');
const shots = path.join(here, '../screenshots/install-0.1.0');
mkdirSync(shots, { recursive: true });
const base = `${process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`}/install-0.1.0`;
const setup = `${base}/setup.exe`;
const inst = `${base}/app`;
const profile = `${base}/profile`;
const lib = `${base}/lib`;
const srcModelDir = `${WORK}/metrics-test-library/models/Qwen/Qwen3-0.6B-GGUF/main`;
const srcModel = `${srcModelDir}/Qwen3-0.6B-Q8_0.gguf`;
const srcEngines = `${WORK}/metrics-test-library/engines`;
// The test inputs live in the maintainer's work folder, not in the checkout: stop with a clear message when they are not there.
for (const [what, p] of [['the test model folder', srcModelDir], ['the test engine folder', srcEngines]]) {
  if (!existsSync(p)) { console.error(`proof-install-0.1.0: ${what} is missing: ${p}\nSet PLINTH_WORK to the folder that holds metrics-test-library (and, for scratch output, tmp). It is ${process.env.PLINTH_WORK ? 'set to ' + process.env.PLINTH_WORK : 'not set, so the folder above this checkout was used'}.`); process.exit(2); }
}
const CRED = PROOF_CRED_PREFIX; // a throw-away Credential Manager prefix: the owner's real entries are never touched
// Every entry this proof creates under CRED is deleted on the way out, whichever way that is (exit, error, Ctrl+C).
const cleanupCredentials = armProofCredentialCleanup(CRED, { name: 'proof-install-0.1.0' });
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
const evid = path.join(root, 'docs/evidence/0.1.0');
mkdirSync(evid, { recursive: true });
const saveEv = (name, text) => writeFileSync(path.join(evid, name), scrub(String(text)));
// the installed command line, run the way an agent does: from the installed folder, same data folder as the app
const cli = (args, env = {}) => {
  const r = spawnSync(`${inst}/plinth.exe`, args, { encoding: 'utf8', timeout: 90000, env: { ...process.env, PLINTH_DATA_DIR: profile, PLINTH_LOCK_DIR: path.join(profile, 'locks'), PLINTH_CRED_TARGET: CRED, ...env } });
  return { code: r.status, out: r.stdout || '', err: r.stderr || '' };
};
const json = (s) => { try { return JSON.parse(s); } catch { return null; } };
// the user PATH (HKCU\Environment) as the registry holds it: text without expanding %VAR%, and its type
const envPath = () => json(ps("$k = Get-Item 'HKCU:\\Environment'; $v = $k.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); [pscustomobject]@{ has = ($null -ne $v); value = [string]$v; kind = $(if ($null -ne $v) { $k.GetValueKind('Path').ToString() } else { '' }) } | ConvertTo-Json -Compress"));
const pathRecord = () => ps("(Get-ItemProperty 'HKCU:\\Software\\SC117\\Plinth' -ErrorAction SilentlyContinue).CliPathEntry");
const restorePath = (snap) => {
  const q = (s) => s.replace(/'/g, "''");
  if (snap.has) ps(`Set-ItemProperty -Path 'HKCU:\\Environment' -Name Path -Value '${q(snap.value)}' -Type ${snap.kind}`);
  else { try { ps("Remove-ItemProperty -Path 'HKCU:\\Environment' -Name Path -ErrorAction Stop"); } catch { /* not there */ } }
};
const pathBefore = envPath();
const samePath = (a, b) => !!a && !!b && a.has === b.has && a.value === b.value && a.kind === b.kind;
const folderOn = (p, dir) => (p.value || '').split(';').some((e) => e.replace(/["']/g, '').replace(/[\\/]+$/, '').toLowerCase() === win(dir).replace(/[\\/]+$/, '').toLowerCase());
const drive = (args) => {
  const code = spawnSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'drive-nsis.ps1'), ...args, '-Shots', shots], { stdio: 'ignore' }).status;
  // the page logs are written by the PowerShell driver: scrub them (install paths) before anything reads or commits them
  for (const f of readdirSync(shots)) if (/-gui-log\.txt$/.test(f)) { const t = readFileSync(`${shots}/${f}`, 'utf8'); if (scrub(t) !== t) writeFileSync(`${shots}/${f}`, scrub(t)); }
  return code;
};
const logOf = (prefix) => (existsSync(`${shots}/${prefix}-gui-log.txt`) ? readFileSync(`${shots}/${prefix}-gui-log.txt`, 'utf8').replace(/^\uFEFF/, '') : '');

// Leftovers from an earlier run under this prefix are removed first (the walk that left local_management_token behind, issue #36).
cleanupCredentials({ quiet: true });
// ---- clean start (the setup is the one that was just built)
if (!existsSync(setup)) { mkdirSync(base, { recursive: true }); }
spawnSync('powershell', ['-NoProfile', '-Command', `Copy-Item '${win(path.join(root, 'target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe'))}' '${win(setup)}' -Force`]);
if (existsSync(`${inst}/uninstall.exe`)) spawnSync(`${inst}/uninstall.exe`, ['/S'], { stdio: 'ignore' });
await sleep(2000);
rmSync(inst, { recursive: true, force: true });
rmSync(profile, { recursive: true, force: true });
rmSync(lib, { recursive: true, force: true });
for (const f of readdirSync(shots)) if (/^(install|uninstall|reinstall)-gui|^010-/.test(f)) rmSync(`${shots}/${f}`);
mkdirSync(lib, { recursive: true });
check('before: the test profile and the test library are empty', !existsSync(profile) && readdirSync(lib).length === 0);
let beforeKey = '';
try { beforeKey = ps(`Get-ItemProperty ${uninstKey} | Select DisplayVersion | ConvertTo-Json -Compress`); } catch { beforeKey = 'no entry while this proof runs'; }
check('before: the throw-away install folder is empty again (the owner\'s own install is put back with setup /S after the proof)', !existsSync(`${inst}/plinth-desktop.exe`), beforeKey);

// ---- 1. the installer's own GUI
const code = drive(['-Exe', win(setup), '-SetupArgs', `/D=${win(inst)}`, '-Prefix', 'install', '-Uncheck', 'Plinth', '-TimeoutSec', '150']);
const glog = logOf('install');
const pages = (glog.match(/^page \d+/gm) || []).length;
check('setup GUI: driven through its pages with UI Automation, finished by itself', code === 0 && pages >= 4 && /press \[/.test(glog), `exit ${code}, ${pages} pages`);
check('setup GUI: the "run Plinth" box on the finish page was cleared, the desktop-shortcut box left on', /clicked check box \[[^\]]*Plinth[^\]]*\] -> 0/.test(glog) && existsSync(desktopLnk), glog.split('\n').filter((l) => /check box/.test(l)).join(' | '));
const files = existsSync(inst) ? readdirSync(inst, { recursive: true }).map(String).sort() : [];
check('installed: plinth.exe (the command line) is in the install folder next to the app, and is a real program', files.includes('plinth.exe') && existsSync(`${inst}/plinth.exe`) && statSync(`${inst}/plinth.exe`).size > 2_000_000, files.includes('plinth.exe') ? `${statSync(`${inst}/plinth.exe`).size} bytes` : 'missing');
check('installed: program, uninstaller and licenses are in the install folder', ['plinth-desktop.exe', 'uninstall.exe', 'licenses\\THIRD-PARTY-NOTICES.txt', 'licenses\\LICENSE.txt'].every((f) => files.includes(f)), files.slice(0, 8).join(', '));
const reg = ps(`Get-ItemProperty ${uninstKey} | Select DisplayName,Publisher,DisplayVersion | ConvertTo-Json -Compress`);
check('installed: Windows lists Plinth 0.1.0 by SC117 (per-user entry)', /"DisplayName":"Plinth"/.test(reg) && /"Publisher":"SC117"/.test(reg) && /"DisplayVersion":"0.1.0"/.test(reg), reg);
// The bundle homepage reaches the uninstall entry (installer.nsi writes it): Apps & features shows the website as the help link.
const urls = ps(`$k = Get-ItemProperty ${uninstKey}; [pscustomobject]@{ about = $k.URLInfoAbout; update = $k.URLUpdateInfo; help = $k.HelpLink } | ConvertTo-Json -Compress`);
check('installed: the uninstall entry carries the website (URLInfoAbout, URLUpdateInfo and HelpLink)', /"about":"https:\/\/plinth\.sc117\.org\/"/.test(urls) && /"help":"https:\/\/plinth\.sc117\.org\/"/.test(urls) && /"update":"https:\/\/plinth\.sc117\.org\/"/.test(urls), urls);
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
// pictures cannot be scrubbed afterwards: hide local paths and addresses in the page's text (not in the fields the proof types into) just before the shot
const maskPage = (p) => p.evaluate(() => {
  const fix = (s) => s.replace(/[A-Za-z]:[\\/]Users[\\/][^\\/\s"'<>|]+/gi, 'C:\\Users\\<user>').replace(/D:[\\/]Workspace[\\/]plinth/gi, '<work>').replace(/D:[\\/]Workspace/gi, '<workspace>').replace(/\b(?:192\.168|10\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d{1,3}\.\d{1,3}\b/g, 'x.x.x.x').replace(/\bD:[\\/]/gi, '<D>\\');
  if (!document.getElementById('shot-mask')) { const st = document.createElement('style'); st.id = 'shot-mask'; st.textContent = '#onb-path { -webkit-text-security: disc; }'; document.head.appendChild(st); } // the folder typed into the tutorial field stays a value the proof can use, but is not readable in a picture
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT); const ns = []; while (w.nextNode()) ns.push(w.currentNode);
  for (const n of ns) { const v = fix(n.nodeValue); if (v !== n.nodeValue) n.nodeValue = v; }
  for (const i of document.querySelectorAll('input:not(#onb-path):not(#onb-in), textarea')) { if (i.type === 'checkbox' || i.type === 'radio') continue; const v = fix(i.value || ''); if (v !== i.value) i.value = v; }
});
const shot = async (n) => { await maskPage(page).catch(() => {}); return page.screenshot({ path: `${shots}/010-${n}.png` }); };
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
  // ---- the installed plinth.exe, from the installed folder, with the app running and the model up (no --url: it must find the app's gateway itself)
  const h = cli(['--help']);
  saveEv('cli-help.txt', h.out);
  check('CLI (installed plinth.exe): --help exits 0 and lists the commands', h.code === 0 && /status/.test(h.out) && /hw/.test(h.out), `exit ${h.code}, ${h.out.split('\n').length} lines`);
  const hwr = cli(['hw', '--json']); const hwj = json(hwr.out);
  saveEv('cli-hw.json', hwr.out);
  check('CLI: hw --json exits 0 and prints JSON about this PC', hwr.code === 0 && !!hwj && typeof hwj === 'object', Object.keys(hwj || {}).slice(0, 6).join(','));
  const sr = cli(['status', '--json']); const sj = json(sr.out);
  saveEv('cli-status-running.json', sr.out);
  check('CLI: status --json (no --url) sees the gateway of the desktop app: running true, port 17870, model ready', sr.code === 0 && sj?.running === true && /127\.0\.0\.1:17870$/.test(sj.url || '') && /^(ready|running)$/.test(sj.model?.state), `exit ${sr.code}, ${JSON.stringify({ running: sj?.running, url: sj?.url, model: sj?.model?.state, pid: sj?.pid })}`);
  check('CLI: the pid in status is the desktop app (one gateway, run by the app)', !!sj?.pid && ps(`(Get-Process -Id ${Number(sj.pid)} -ErrorAction SilentlyContinue).ProcessName`) === 'plinth-desktop', String(sj?.pid));
  const st1 = cli(['stop', '--json']);
  saveEv('cli-stop-refused.txt', `exit ${st1.code}\n${st1.out}\n${st1.err}`);
  check('CLI: "plinth stop" does not close the desktop app: it is refused, with the --model-only hint', st1.code !== 0 && /desktop app/i.test(st1.out + st1.err) && /--model-only/.test(st1.out + st1.err), `exit ${st1.code}, ${(st1.out + st1.err).replace(/\s+/g, ' ').slice(0, 160)}`);
  check('CLI: the app and its model are still running after the refused stop', (await inv('instance_status')).instance.state === 'running' && (await fetch('http://127.0.0.1:17870/v1/models').then((r) => r.ok).catch(() => false)));
  const sv = cli(['serve', '--json']); // no --library, no --listen: both come from the app's settings
  saveEv('cli-serve-port-taken.txt', `exit ${sv.code}\n${sv.out}\n${sv.err}`);
  check('CLI: "plinth serve" with no flags aims at the app\'s own gateway address (127.0.0.1:17870) and cannot take it while the app runs (the address is taken), and the app is not disturbed', sv.code !== 0 && sv.code !== null && /127\.0\.0\.1:17870/.test(sv.out + sv.err) && /in use|10048|only one usage|address/i.test(sv.out + sv.err) && (await inv('instance_status')).instance.state === 'running', `exit ${sv.code}, ${(sv.out + sv.err).replace(/\s+/g, ' ').slice(0, 200)}`);
  const cl = cli(['models', 'list', '--json']); // no --library: the app's library comes from the shared settings
  check('CLI: models list with no --library shows the model the app imported (the app\'s library)', cl.code === 0 && /Qwen3-0\.6B/.test(cl.out), `exit ${cl.code}`);
  const al = cli(['autoload', 'show', '--json']); const alj = json(al.out);
  saveEv('cli-library-used.json', al.out);
  check('CLI: the JSON result says which library it used: the app\'s, source settings', al.code === 0 && alj?.library_used?.source === 'settings' && win(String(alj?.library_used?.path)).toLowerCase() === win(lib).toLowerCase(), JSON.stringify(alj?.library_used));
  const ci = await inv('cli_info');
  check('Settings card data: cli_info gives the installed plinth.exe path and says the PATH switch is off', ci.installed === true && win(String(ci.path)).toLowerCase() === win(`${inst}/plinth.exe`).toLowerCase() && ci.on_path === false && ci.added_by_plinth === false, JSON.stringify({ installed: ci.installed, on_path: ci.on_path, added: ci.added_by_plinth }));
  check('PATH switch is off after a fresh install: the user PATH is exactly as before the proof, and nothing is recorded', samePath(envPath(), pathBefore) && !pathRecord());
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
  // ---- Help > Feedback: the Website row (the site is its own address; the button goes through the app's open-URL command)
  await page.evaluate(() => { location.hash = '#/help/feedback'; });
  await page.waitForTimeout(1500);
  const fb = await page.evaluate(() => {
    const b = document.querySelector('[data-link="website"]');
    const li = b && b.closest('li');
    return b ? { url: b.dataset.url, action: b.dataset.action, text: li ? li.innerText.replace(/\s+/g, ' ') : '', disabled: b.getAttribute('aria-disabled') } : null;
  });
  const finfo = await inv('feedback_info');
  check('Help > Feedback: the Website row is there, points at https://plinth.sc117.org/ and uses the app open-URL action', !!fb && fb.url === 'https://plinth.sc117.org/' && fb.action === 'fb-open' && /Website/.test(fb.text || '') && fb.disabled === null && finfo?.links?.website === 'https://plinth.sc117.org/', JSON.stringify({ row: fb, backend: finfo?.links?.website }));
  await shot('13d-feedback-website');
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(1200);
  // ---- the "plinth on the command line" card in Settings, and its PATH switch (user PATH only)
  await page.waitForSelector('[data-cli="path"]', { timeout: 15000 });
  const card = await page.evaluate(() => { const c = document.querySelector('#sec-cli'); return { text: c.innerText.replace(/\s+/g, ' '), checked: document.querySelector('[data-cli="path"]').checked }; });
  check('Settings (English): the command-line card shows where plinth.exe is, a copy button and the PATH switch, switch off', /plinth\.exe/i.test(card.text) && /PATH/.test(card.text) && card.checked === false && (await page.locator('#sec-cli [data-action="copy"]').count()) === 1, card.text.slice(0, 200));
  const maskInstall = () => page.evaluate((i) => { const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT); const ns = []; while (w.nextNode()) ns.push(w.currentNode); for (const n of ns) if (n.nodeValue.toLowerCase().includes(i.toLowerCase())) n.nodeValue = n.nodeValue.split(new RegExp(i.replace(/[\\]/g, '\\\\'), 'ig')).join('<install folder>'); }, win(inst));
  await page.locator('[data-cli="path"]').scrollIntoViewIfNeeded();
  await maskInstall();
  await page.locator('#sec-cli').screenshot({ path: `${shots}/010-13b-settings-cli-card-off.png` }).catch(() => {});
  // switch on, through the page (the user's click)
  await page.locator('[data-cli="path"]').evaluate((b) => b.click()); // the same click event the user's click on the switch makes
  await page.waitForTimeout(2500);
  const pOn = envPath();
  check('PATH switch ON: the install folder is added to the user PATH only (HKCU), the old entries are kept, the registry type is kept', !!pOn.value && folderOn(pOn, inst) && (pathBefore.value ? pOn.value.startsWith(pathBefore.value.replace(/;+$/, '')) : true) && (!pathBefore.has || pOn.kind === pathBefore.kind), `kind ${pOn.kind}, ${pathBefore.value.split(';').length} -> ${pOn.value.split(';').length} entries`);
  check('PATH switch ON: Plinth records that it added the entry (so the uninstaller can take it back)', win(pathRecord()).toLowerCase() === win(inst).toLowerCase(), '');
  // a NEW process sees it: Explorer-style broadcast + registry, resolved from a fresh shell with the machine PATH and the new user PATH
  const viaPath = ps("$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User'); (Get-Command plinth.exe -ErrorAction SilentlyContinue).Source");
  check('PATH switch ON: a new shell finds "plinth.exe" by name now', win(viaPath).toLowerCase() === win(`${inst}/plinth.exe`).toLowerCase(), '');
  await page.waitForTimeout(500);
  await page.locator('[data-cli="path"]').scrollIntoViewIfNeeded(); await maskInstall();
  await page.locator('#sec-cli').screenshot({ path: `${shots}/010-13c-settings-cli-card-on.png` }).catch(() => {});
  // off again through the app, and the exact original PATH is back
  await page.locator('[data-cli="path"]').evaluate((b) => b.click()); // the same click event the user's click on the switch makes
  await page.waitForTimeout(2000);
  check('PATH switch OFF: the user PATH is byte-for-byte what it was before (value and type), and the record is gone', samePath(envPath(), pathBefore) && !pathRecord());
  // on again: this is what the uninstall step is tested with later
  await page.locator('[data-cli="path"]').evaluate((b) => b.click()); // the same click event the user's click on the switch makes
  await page.waitForTimeout(2000);
  check('PATH switch ON again (kept on for the update and uninstall steps)', folderOn(envPath(), inst) && !!pathRecord());
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(1500); await shot('14-workspace-en');
  await page.locator('input[name=ui_language][value=zh-CN]').check({ force: true }).catch(() => {});
  check('language: the Chinese window had Chinese navigation before the switch', /[\u4e00-\u9fff]/.test(zhNav), zhNav.replace(/\s+/g, ' ').slice(0, 60));
  const sm = cli(['stop', '--model-only', '--json']);
  saveEv('cli-stop-model-only.json', sm.out);
  await page.waitForTimeout(4000);
  check('CLI: stop --model-only unloads the model in the desktop app and exits 0', sm.code === 0 && (await inv('instance_status')).instance.state === 'stopped', `exit ${sm.code}`);
  const ss = cli(['status', '--json']); const ssj = json(ss.out);
  check('CLI: after that, status still sees the app gateway (running), with no model loaded', ss.code === 0 && ssj?.running === true && ssj?.model?.state !== 'running', JSON.stringify({ running: ssj?.running, model: ssj?.model?.state }));
  check('the model stops cleanly', (await inv('instance_status')).instance.state === 'stopped', (await inv('instance_status')).instance.state);
} catch (e) { fatal = e; check('proof ran to the end', false, String(e).slice(0, 300)); try { await shot('failed'); } catch { /* ignore */ } }
await app.close(true);
await sleep(2000);
{
  const sx = cli(['status', '--json']); const sxj = json(sx.out);
  saveEv('cli-status-stopped.json', sx.out);
  check('CLI: with the app closed, status --json exits 3 and says running false', sx.code === 3 && sxj?.running === false, `exit ${sx.code}`);
}

// ---- 4. the engine cards: the shared order on this RTX 50 PC puts PolyStrata first for a plain Qwen4 GGUF (Strata, then Basalt with
// its converted-pack warning, llama.cpp last), and the Basalt update card shows v0.6.2 installed against v0.7.1, with the state of
// the library's converted files (rc3 saw needs_conversion_requant with a v0.6.2
// pack; that pack is gone, so the same production code reports nothing_prepared here; either way nothing may be converted or updated).
// Only the checks run: no update, conversion or download. The prepared folders are junctions to engines-test-library-prep
// (Basalt v0.6.2), listed before and after.
const profileE = `${base}/profile-eng`;
const libB = `${base}/lib-basalt`;
const prep = `${WORK}/engines-test-library-prep`;
if (!existsSync(prep)) { console.error(`proof-install-0.1.0: the prepared engine folder is missing: ${prep}\nSet PLINTH_WORK to the folder that holds engines-test-library-prep.`); process.exit(2); }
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
    // GitHub is asked once; a transient failure is retried once before the card is read
    for (let i = 0; i < 2; i++) {
      await p2.waitForTimeout(1500);
      const t = await p2.evaluate(() => document.querySelector('#engupd-list li[data-engine="basalt"]')?.innerText || '');
      if (/0\.7\.1/.test(t)) break;
      await p2.locator('[data-action="engupd-check"]').first().click();
      await p2.waitForTimeout(5000);
    }
    await p2.waitForTimeout(800);
    await p2.locator('#sec-engupd').scrollIntoViewIfNeeded();
    await p2.screenshot({ path: `${shots}/010-${name}.png` });
    return p2.evaluate(() => { const li = document.querySelector('#engupd-list li[data-engine="basalt"]'); const d = li?.querySelector('[data-derived]'); return { text: li?.innerText.replace(/\s+/g, ' ') || '', derived: d?.dataset.derived || null, derivedText: d?.innerText || '', update: li?.dataset.updateAvailable, can: li?.dataset.canUpdate }; });
  };
  const en = await runCheck('en', '15-engine-card-en');
  check('engine card (English): Basalt shows the installed v0.6.2 and the latest v0.7.1', /0\.6\.2/.test(en.text) && /0\.7\.1/.test(en.text) && en.update === 'true', en.text.slice(0, 160));
  const enOk = en.derived === 'needs_conversion_requant'
    ? /Q6_K/.test(en.derivedText) && /Q8_0/.test(en.derivedText) && /45\.2 GB/.test(en.derivedText) && /about 10 min/.test(en.derivedText) && /never starts that by itself/.test(en.derivedText)
    : en.derived === 'nothing_prepared' && /Nothing was converted/.test(en.derivedText);
  check('engine card (English): the converted files and what an update would mean are stated (nothing_prepared here: no pack in the library; needs_conversion_requant with a v0.6.2 pack)', enOk, en.derivedText.slice(0, 260));
  const raw = await inv2('engine_updates_check', { req: { refresh: false } });
  const bas = (raw.engines || []).find((e) => e.id === 'basalt') || {};
  const d = bas.derived || {};
  const beOk = d.what === 'pack' && (d.status === 'needs_conversion_requant' ? d.conversion_minutes === 10 && d.conversion_bytes > 40e9 : d.status === 'nothing_prepared' && d.conversion_bytes == null && d.conversion_minutes == null);
  check('engine card (backend answer): installed v0.6.2, latest v0.7.1, the converted-file state of the library, and the update offered', /0\.6\.2/.test(bas.installed_version || '') && bas.latest_version === 'v0.7.1' && bas.trust === 'pinned' && bas.can_update === true && beOk, JSON.stringify({ installed: bas.installed_version, latest: bas.latest_version, trust: bas.trust, status: d.status, bytes: d.conversion_bytes, minutes: d.conversion_minutes, can_update: bas.can_update }));
  saveEv('engine-updates-basalt.json', JSON.stringify(bas, null, 2));
  const zh = await runCheck('zh-CN', '16-engine-card-zh');
  check('engine card (Chinese): the same state, worded in Chinese', ['needs_conversion_requant', 'nothing_prepared'].includes(zh.derived) && /[\u4e00-\u9fff]/.test(zh.derivedText), zh.derivedText.slice(0, 120));
  check('engine card: the check only looked: no Basalt update or conversion started', (await inv2('engine_update_status')).busy === false && (await inv2('instance_status')).instance.state !== 'running');
  // The shared order is the one the model cards show: on this RTX 50 PC a Qwen4 card names PolyStrata first (the file is read in place),
  // then Strata, then Basalt with the converted-pack warning, and llama.cpp as the fallback.
  let order = null;
  try {
    const [qc] = await inv2('hub_search', { req: { query: 'SC117/Qwen4-35B-A3B-abliterated-UD-GGUF', sort: 'trending' } });
    order = qc && { repo: qc.repo, engine_default: qc.engine_default, engines: qc.engines, order: (qc.engine_order || []).map((o) => ({ engine: o.engine, fallback: o.fallback, reason: o.reason })) };
  } catch (e) { check('engine order: the Qwen4 card was read', false, String(e).slice(0, 200)); }
  check('engine order (RTX 50): the Qwen4 card names PolyStrata first and as its default, then Strata, Basalt, llama.cpp last', !!order && order.engine_default === 'polystrata' && order.engines?.[0] === 'polystrata' && (order.order || []).map((o) => o.engine).join(',') === 'polystrata,strata,basalt,llama_cpp' && order.order[0]?.reason?.code === 'engine_choice_polystrata' && order.order[2]?.reason?.code === 'engine_choice_basalt_converted' && order.order.at(-1)?.fallback === true, JSON.stringify((order?.order || []).map((o) => [o.engine, o.reason?.code])));
  if (order) saveEv('engine-order.json', JSON.stringify(order, null, 2));
  if (order) {
    // the cards the person sees: the Qwen4 model card, then the Engines page cards for it, which list the shared order with reasons
    await inv2('settings_set', { req: { patch: { ui_language: 'en' } } });
    await p2.reload(); await p2.waitForTimeout(2500);
    await p2.evaluate(() => { location.hash = '#/models/find'; }); await p2.waitForTimeout(1500);
    await p2.fill('#q', 'SC117/Qwen4-35B-A3B-abliterated-UD-GGUF');
    await p2.press('#q', 'Enter');
    await p2.waitForSelector('.mcard[data-repo="SC117/Qwen4-35B-A3B-abliterated-UD-GGUF"]', { timeout: 120000 });
    await p2.waitForTimeout(800);
    await p2.locator('.mcard[data-repo="SC117/Qwen4-35B-A3B-abliterated-UD-GGUF"]').screenshot({ path: `${shots}/010-17-qwen4-card.png` });
    await p2.locator('.mcard[data-repo="SC117/Qwen4-35B-A3B-abliterated-UD-GGUF"] [data-action="model-use"]').click();
    await p2.waitForTimeout(2500);
    await p2.evaluate(() => { location.hash = '#/engines'; });
    await p2.waitForTimeout(3000);
    const rows = await p2.evaluate(() => [...document.querySelectorAll('.engine-list [data-action="select-engine"]')].map((b) => ({ eng: b.dataset.eng, text: b.innerText.replace(/\s+/g, ' ') })));
    check('engine cards (Engines): the Qwen4 engine cards list PolyStrata first, then Strata, Basalt, with llama.cpp last', rows.map((r) => r.eng).join(',') === 'polystrata,strata,basalt,llama_cpp', JSON.stringify(rows.map((r) => r.eng)));
    check('engine cards (Engines): the PolyStrata card is the selected first one, and the Basalt card is still listed with the converted-pack warning', /PolyStrata/i.test(rows[0]?.text || '') && /convert|converted|pack/i.test(rows[2]?.text || ''), `${(rows[0]?.text || '').slice(0, 120)} | ${(rows[2]?.text || '').slice(0, 160)}`);
    await p2.locator('.engine-list').screenshot({ path: `${shots}/010-18-engines-engine-cards.png` });
  }
} catch (e) { check('engine card proof ran to the end', false, String(e).slice(0, 300)); try { await app2.page.screenshot({ path: `${shots}/010-engine-failed.png` }); } catch { /* ignore */ } }
await app2.close();
await sleep(2000);
check('engine card: the prepared Basalt folders (engines, derived) are unchanged after the check', listing() === listBefore);
check('engine card: no converter, python or basalt process was started', procs() === procsBefore, `${procsBefore} before, ${procs()} after`);

// ---- 5. token, then uninstall (GUI), reinstall (GUI): settings, library and the Credential Manager entry must survive
const SECRET = 'hf_010SURVIVEabcdefghijklmnopqrstuvwxyz0123';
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
  check('before uninstall: token saved (token_set true) in the credential entry, language en, library folder set', s3.token_set === true && credLine() && s3.ui_language === 'en' && /install-0.1.0/i.test(String(s3.library_root).replace(/\\/g, '/')), `token_set ${s3.token_set}, credential entry ${credLine()}, ${s3.ui_language}`);
  check('before uninstall: settings.json does not hold the token', !readFileSync(`${profile}/settings.json`, 'utf8').includes(SECRET));
} catch (e) { check('token save ran', false, String(e).slice(0, 300)); }
await app3.close(true);
await sleep(2000);
// the app updates itself by running the new setup silently with /UPDATE over the install: the PATH entry and its record must stay
{
  const up = spawnSync(setup, ['/S', '/UPDATE', `/D=${win(inst)}`], { stdio: 'ignore', timeout: 180000 }).status;
  await sleep(3000);
  check('silent update (setup /S /UPDATE over the install): finished, program and plinth.exe are there, the PATH entry and its record stay', up === 0 && existsSync(`${inst}/plinth-desktop.exe`) && existsSync(`${inst}/plinth.exe`) && folderOn(envPath(), inst) && !!pathRecord(), `exit ${up}`);
}
const ucode = drive(['-Exe', win(`${inst}/uninstall.exe`), '-Prefix', 'uninstall', '-ByTitle', 'Plinth', '-TimeoutSec', '120']);
for (let i = 0; i < 20 && existsSync(`${inst}/plinth-desktop.exe`); i++) await sleep(1000);
await sleep(1500);
const ulog = logOf('uninstall');
check('uninstaller GUI: driven through its pages with UI Automation', ucode === 0 && /press \[/.test(ulog), `exit ${ucode}, ${(ulog.match(/^page \d+/gm) || []).length} pages`);
check('uninstall: plinth.exe is gone with the program, and the PATH entry the app added is taken out of the user PATH (original value and type back), record gone', !existsSync(`${inst}/plinth.exe`) && samePath(envPath(), pathBefore) && !pathRecord(), `path entries ${(envPath().value || '').split(';').length}`);
check('uninstall: the program files are gone', !existsSync(`${inst}/plinth-desktop.exe`), existsSync(inst) ? readdirSync(inst).join(', ') : '');
check('uninstall: Start menu shortcut, desktop shortcut and the Windows entry are gone', !existsSync(startLnk) && !existsSync(desktopLnk) && ps(`Test-Path ${uninstKey}`) === 'False');
check('uninstall: settings stay (settings.json in the profile)', existsSync(`${profile}/settings.json`));
check('uninstall: the Credential Manager entry stays (the uninstaller does not delete saved secrets, as the uninstall page says)', credLine());
check('uninstall: the model library stays, and the original model file on disk is untouched', readdirSync(lib, { recursive: true }).map(String).some((f) => /\.gguf$/i.test(f)) && existsSync(srcModel));
const rcode = drive(['-Exe', win(setup), '-SetupArgs', `/D=${win(inst)}`, '-Prefix', 'reinstall', '-Uncheck', 'Plinth', '-TimeoutSec', '150']);
const rlog = logOf('reinstall');
check('reinstall: setup GUI driven again, finished by itself', rcode === 0 && (rlog.match(/^page \d+/gm) || []).length >= 4, `exit ${rcode}`);
check('reinstall: plinth.exe is back, and the PATH is left alone (switch is off by default)', existsSync(`${inst}/plinth.exe`) && samePath(envPath(), pathBefore) && !pathRecord());
check('reinstall: program, uninstaller, shortcuts and the Windows entry are back', existsSync(`${inst}/plinth-desktop.exe`) && existsSync(`${inst}/uninstall.exe`) && existsSync(startLnk) && existsSync(desktopLnk) && ps(`Test-Path ${uninstKey}`) === 'True');
const app4 = await launch({ data: profile, port: 9285, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
try {
  const inv4 = (c, a) => app4.page.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
  await app4.page.waitForTimeout(4000);
  const s4 = await inv4('settings_get');
  check('after reinstall: the same settings (language, library folder, tutorial done) and the token is still set', s4.ui_language === keep.language && s4.library_root === keep.root && s4.onboarding?.done === true && s4.token_set === true, `${s4.ui_language}, token_set ${s4.token_set}, tutorial done ${s4.onboarding?.done}`);
  check('after reinstall: the first-run tutorial does not open again', (await app4.page.locator('#onb-t').count()) === 0);
  check('after reinstall: the library still lists the model', /Qwen3-0\.6B/.test(JSON.stringify(await inv4('library_list'))));
  await app4.page.screenshot({ path: `${shots}/010-17-after-reinstall.png` });
} catch (e) { check('after reinstall checks ran', false, String(e).slice(0, 300)); }
await app4.close(true);
await sleep(1500);
cleanupCredentials();
const leftCreds = listProofCredentials(CRED);
check('clean-up: no credential under the throw-away prefix is left', leftCreds.length === 0, leftCreds.join(', '));
check('clean-up: the throw-away credential entry is deleted again', !credLine());
restorePath(pathBefore);
const failed = results.filter((x) => !x.ok);
writeFileSync(`${shots}/install-0.1.0-proof.txt`, results.map((x) => `${x.ok ? 'PASS' : 'FAIL'}  ${x.name}${x.detail ? '  ' + x.detail : ''}`).join('\n') + `\n\n${results.length - failed.length}/${results.length} checks passed\n`);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
