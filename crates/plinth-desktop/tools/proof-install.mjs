// Installer proof: silent-install the release NSIS setup into a temp folder, run the INSTALLED app on a temp profile, check
// that it opens, that the first-run tutorial shows, that it finds the small model library, that Qwen3-0.6B answers through
// the gateway, that the UI language follows Windows; then uninstall and check that the program is gone and user data stays.
//   node tools/proof-install.mjs        build first: tauri build --bundles nsis (see docs/release-readiness.md)
// Everything lives under <workspace>\tmp. The model library is made of hard links (no new bytes). The real
// %APPDATA%\Plinth, the model folder and the prototype folder are not touched.
// It installs the setup for real, so it refuses to start when Plinth is already installed for this user (issue #36,
// tools/installed-guard.mjs): run it in Windows Sandbox or a clean VM.
// The app it starts keeps its credential under its own `Plinth/test-install` prefix, and every entry there is deleted on
// the way out (tools/cred-clean.mjs); the shared `Plinth-fixture` prefix and the owner's `Plinth/` entries are not touched.
import { execFileSync, spawnSync } from 'node:child_process';
import { armProofCredentialCleanup, listProofCredentials } from './cred-clean.mjs';
import { refuseWhenPlinthInstalled } from './installed-guard.mjs';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
// Nothing is installed yet: stop before the setup replaces an installation this proof cannot put back.
refuseWhenPlinthInstalled('proof-install');
const root = path.join(here, '../../..');
const shots = path.join(here, '../screenshots/install');
mkdirSync(shots, { recursive: true });
const base = `${WORK}/tmp`;
const setup = path.join(root, 'target/release/bundle/nsis/Plinth_0.1.0_x64-setup.exe');
const inst = `${base}/install-test`;
const profile = `${base}/install-profile`;
const lib = `${base}/install-lib`;
// The app this proof starts would otherwise fall back to the shared `Plinth-fixture` prefix (a throw-away data dir
// without PLINTH_CRED_TARGET does; see plinth_runtime::local_token::user_store). Give this proof its own prefix under
// Plinth/test-* and delete everything under it on the way out, as the 0.1.0 walk does.
const CRED = 'Plinth/test-install'; // a throw-away Credential Manager prefix: Plinth-fixture and the owner's entries are not touched
const cleanupCredentials = armProofCredentialCleanup(CRED, { name: 'proof-install' });
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const ps = (c) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', c], { encoding: 'utf8' }).trim();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dirSize = (d) => readdirSync(d, { withFileTypes: true }).reduce((n, e) => n + (e.isDirectory() ? dirSize(path.join(d, e.name)) : statSync(path.join(d, e.name)).size), 0);
const mb = (n) => (n / 1048576).toFixed(2);
const desktopLnk = path.join(process.env.USERPROFILE, 'Desktop', 'Plinth.lnk');
const startLnk = path.join(process.env.APPDATA, 'Microsoft/Windows/Start Menu/Programs/Plinth.lnk');
const uninstKey = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Plinth';

// ---- clean start
cleanupCredentials({ quiet: true }); // leftovers from an earlier run under this prefix
rmSync(inst, { recursive: true, force: true });
rmSync(profile, { recursive: true, force: true });
ps(`& '${here}/monitor-lib.ps1' -Lib '${lib}' -Remove | Out-Null`);
ps(`& '${here}/monitor-lib.ps1' -Lib '${lib}' | Out-Null`);
check('the test library is hard links of the small models (no new bytes)', existsSync(`${lib}/models/Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf`));

// ---- install
const r = spawnSync(setup, ['/S', `/D=${inst.replace(/\//g, '\\')}`], { stdio: 'ignore' });
check('silent install (/S /D=) finished with exit code 0', r.status === 0, `exit ${r.status}`);
const files = existsSync(inst) ? readdirSync(inst, { recursive: true }).map(String).sort() : [];
check('program, uninstaller and licenses are in the install folder', ['plinth-desktop.exe', 'uninstall.exe', 'licenses\\THIRD-PARTY-NOTICES.txt', 'licenses\\LICENSE.txt'].every((f) => files.includes(f)), files.join(', '));
const reg = ps(`Get-ItemProperty ${uninstKey} | Select DisplayName,Publisher,DisplayVersion | ConvertTo-Json -Compress`);
check('Windows lists Plinth 0.1.0 by SC117 (per-user entry, no admin)', /"DisplayName":"Plinth"/.test(reg) && /"Publisher":"SC117"/.test(reg) && /"DisplayVersion":"0.1.0"/.test(reg), reg);
check('Start menu shortcut exists', existsSync(startLnk));
const sizes = { setup_mb: mb(statSync(setup).size), installed_mb: mb(dirSize(inst)), exe_mb: mb(statSync(`${inst}/plinth-desktop.exe`).size) };
console.log('sizes', JSON.stringify(sizes));

// ---- run the installed app on a temp profile
process.env.PLINTH_EXE = `${inst}/plinth-desktop.exe`;
const { launch } = await import('./drive.mjs');
mkdirSync(profile, { recursive: true });
// a profile that points at the existing small library (the first-run tutorial itself is left to run)
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
const app = await launch({ data: profile, port: 9271, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED, PLINTH_OPEN_LOG: `${base}/install-open.log` } });
const { page } = app;
const inv = (c, a) => page.evaluate(([c2, a2]) => window.__TAURI_INTERNALS__.invoke(c2, a2), [c, a]);
let fatal = null;
try {
  await page.waitForTimeout(4000);
  check('the installed app opens a window', /Plinth/.test(await page.title()), await page.title());
  const dlg = await page.locator('#onb-t').first().textContent({ timeout: 8000 }).catch(() => null);
  check('the first-run tutorial shows on a fresh profile', !!dlg, dlg);
  const set = await inv('settings_get');
  const winUi = ps(`Add-Type -MemberDefinition '[DllImport("kernel32.dll")] public static extern ushort GetUserDefaultUILanguage();' -Name K -Namespace W; '{0:x4}' -f [W.K]::GetUserDefaultUILanguage()`);
  const expectZh = (parseInt(winUi, 16) & 0xff) === 0x04; // primary language 4 = Chinese
  check('the UI language follows Windows', set.ui_language_effective === (expectZh ? 'zh-CN' : 'en'), `Windows UI language id 0x${winUi}, app ${set.ui_language_effective}`);
  await page.screenshot({ path: `${shots}/installed-onboarding-welcome.png` });
  await page.locator('#onb-next').click();
  await page.waitForTimeout(2500);
  await page.screenshot({ path: `${shots}/installed-onboarding-hardware.png` });
  const hw = await inv('hardware_profile');
  check('the first-run tutorial moves on and the hardware check sees this PC', !!hw && (hw.ram || hw.gpus || hw.cpu), JSON.stringify(hw).slice(0, 140));
  // the existing small library
  const libList = JSON.stringify(await inv('library_list'));
  check('it finds the existing small model library (Qwen3-0.6B and granite)', /Qwen3-0\.6B/.test(libList) && /granite/i.test(libList), `${(libList.match(/"name":"[^"]+"/g) || []).slice(0, 4).join(' ')}`);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.reload();
  await page.waitForTimeout(2000);
  await page.screenshot({ path: `${shots}/installed-library.png` });
  // chat with Qwen3-0.6B through the gateway
  await inv('instance_start', { req: { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf', engine: 'llama_cpp', preset: null } });
  await page.waitForFunction(() => window.__plinth.S.instance.state === 'running', null, { timeout: 120000 });
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(1500);
  await page.screenshot({ path: `${shots}/installed-running.png` });
  const res = await fetch('http://127.0.0.1:17870/v1/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ model: 'x', messages: [{ role: 'user', content: 'Reply with the single word: pong' }], max_tokens: 24, chat_template_kwargs: { enable_thinking: false } }) });
  const body = await res.json().catch(() => ({}));
  const text = body.choices?.[0]?.message?.content || '';
  check('chat with Qwen3-0.6B works through the gateway at 127.0.0.1:17870', res.ok && text.trim().length > 0, `HTTP ${res.status}, reply: ${JSON.stringify(text.slice(0, 60))}`);
  await page.evaluate(() => { location.hash = '#/chat'; });
  await page.waitForTimeout(1200);
  await page.screenshot({ path: `${shots}/installed-chat.png` });
  const about = await inv('about_info');
  check('About (Settings) knows the version, publisher and has the third-party notices', about.version === '0.1.0' && about.publisher === 'SC117' && about.notices.length > 100000 && about.notices_path.replace(/^\\\\\?\\/, '').toLowerCase().startsWith(inst.replace(/\//g, '\\').toLowerCase()), `${about.notices.length} chars from ${about.notices_path}`);
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(1500);
  await page.click('.preferences-nav [data-group=project]');
  await page.click('#project-notices summary');
  await page.waitForTimeout(500);
  await page.locator('#about-card').scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${shots}/installed-about.png` });
  const upd = await inv('update_status');
  check('the installed app has the real update key and no update source (nothing configured)', upd.key_configured === true && upd.source_configured === false, JSON.stringify({ key_configured: upd.key_configured, source_configured: upd.source_configured }));
} catch (e) { fatal = e; check('proof ran to the end', false, String(e).slice(0, 300)); }
await app.close(true);
await sleep(1500);

// ---- uninstall
const before = { profile: existsSync(`${profile}/settings.json`) && existsSync(`${profile}/desktop-ui.json`), lib: existsSync(`${lib}/models/Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf`) };
spawnSync(`${inst}/uninstall.exe`, ['/S'], { stdio: 'ignore' });
for (let i = 0; i < 30 && existsSync(inst); i++) await sleep(1000);
await sleep(1500);
check('uninstall: the program files are gone (install folder removed)', !existsSync(inst), existsSync(inst) ? readdirSync(inst).join(', ') : '');
check('uninstall: Start menu shortcut, desktop shortcut and the Windows entry are gone', !existsSync(startLnk) && !existsSync(desktopLnk) && ps(`Test-Path ${uninstKey}`) === 'False');
check('uninstall: user data stays (settings and UI state in the profile)', before.profile && existsSync(`${profile}/settings.json`) && existsSync(`${profile}/desktop-ui.json`));
check('uninstall: the model library stays (the files are still there)', before.lib && existsSync(`${lib}/models/Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf`));
ps(`& '${here}/monitor-lib.ps1' -Lib '${lib}' -Remove | Out-Null`);
cleanupCredentials();
const leftCreds = listProofCredentials(CRED);
check('clean-up: no credential under the throw-away prefix is left', leftCreds.length === 0, leftCreds.join(', '));
const failed = results.filter((x) => !x.ok);
writeFileSync(`${shots}/install-proof.txt`, results.map((x) => `${x.ok ? 'PASS' : 'FAIL'}  ${x.name}${x.detail ? '  ' + x.detail : ''}`).join('\n') + `\n\nsizes: ${JSON.stringify(sizes)}\n${results.length - failed.length}/${results.length} checks passed\n`);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
