// Self-update proof on a real install: the INSTALLED Plinth (per-user folder from the Windows uninstall entry, the real profile in %APPDATA%\Plinth,
// the real Credential Manager prefix `Plinth`) finds a GitHub Release, downloads it, checks the signature and installs it.
// Follows docs/release-test-selfupdate.md. Run it one phase at a time, between the manual steps of that page:
//   node tools/proof-selfupdate.mjs negative   a COPY of the installed program (own profile, own Credential Manager prefix, own WebView2 folder)
//                                              is pointed at a latest.json whose signature does not match; it must refuse (needs rc.5 published)
//   node tools/proof-selfupdate.mjs baseline   installed rc.4: versions, settings, the two Credential Manager entries, the check BEFORE the release exists
//   node tools/proof-selfupdate.mjs update     installed rc.4 -> check, download, signature, close, start again, installer, rc.5; what survived; a chat
//   node tools/proof-selfupdate.mjs after      the installed program only: versions, entries, chat (no update step)
//   node tools/proof-selfupdate.mjs cleanup    removes the dummy Hugging Face token entry this proof made
// Env: PLINTH_WORK (default: folder above the checkout), PLINTH_PLAYWRIGHT_FROM (a file next to a node_modules with playwright-core),
//      PLINTH_SU_DIR (scratch, default <work>/tmp/selfupdate), PLINTH_SU_RELEASE (folder with test-release\<version> outputs).
// Nothing is printed or written that holds a token value: the Credential Manager entries are compared by a short SHA-256 fingerprint of the
// stored value. Text output goes through scrub.mjs (clean-logs.mjs); pictures show only the Updates card, the About header or a chat answer.
import './clean-logs.mjs';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { scrub } from './scrub.mjs';
import { WORK } from './workdir.mjs';
import { fakeInstaller, makeKeyPair, signBytes, trustedComment } from './updater-fixture.mjs';

const phase = process.argv[2];
// update mode of the `update` phase: auto = download, install on the next start; remind = notify only, then "Update now and restart"
const MODE = process.env.PLINTH_SU_MODE === 'remind' ? 'remind' : 'auto';
const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '../../..');
const evid = path.join(root, 'docs/evidence/selfupdate');
const shots = path.join(evid, 'screenshots');
mkdirSync(shots, { recursive: true });
const scratch = process.env.PLINTH_SU_DIR || `${WORK}/tmp/selfupdate`;
const releases = process.env.PLINTH_SU_RELEASE || `${WORK}/test-release`;
const lib = `${scratch}/lib`;
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(here, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const win = (p) => p.replace(/\//g, '\\');
const PS = spawnSync('pwsh', ['-NoProfile', '-Command', '1']).status === 0 ? 'pwsh' : 'powershell';
const ps = (c) => execFileSync(PS, ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', c], { encoding: 'utf8' }).trim();
const results = [];
const lines = [];
const out = (s) => { lines.push(s); console.log(s); };
const check = (name, ok, detail = '') => { results.push({ name, ok }); out(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const finish = () => {
  const n = results.filter((r) => r.ok).length;
  out(`\n${n} of ${results.length} checks passed`);
  writeFileSync(path.join(evid, phase === 'update' ? `update-${MODE}.txt` : `${phase}.txt`), scrub(lines.join('\n') + '\n'));
  process.exit(n === results.length ? 0 : 1);
};

// ---- the installed program
const uninst = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Plinth';
const regInfo = () => { try { return JSON.parse(ps(`Get-ItemProperty ${uninst} | Select DisplayName,Publisher,DisplayVersion,InstallLocation | ConvertTo-Json -Compress`)); } catch { return null; } };
const installDir = () => (regInfo()?.InstallLocation || '').replace(/"/g, '');
const cliVersion = (dir) => { const r = spawnSync(path.join(dir, 'plinth.exe'), ['--version'], { encoding: 'utf8', timeout: 20000 }); return (r.stdout || '').trim(); };

// ---- Credential Manager: which `Plinth/...` entries exist, and a short fingerprint of each stored value (never the value)
const FP = `
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices; using System.Security.Cryptography;
public static class CredFp {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct CRED { public uint Flags; public uint Type; public string TargetName; public string Comment; public long LastWritten; public uint BlobSize; public IntPtr Blob; public uint Persist; public uint AttrCount; public IntPtr Attrs; public string Alias; public string User; }
  [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool CredRead(string t, uint type, uint f, out IntPtr p);
  [DllImport("advapi32.dll")] static extern void CredFree(IntPtr p);
  public static string Get(string t) {
    IntPtr p; if (!CredRead(t, 1, 0, out p)) return "absent";
    try { var c = (CRED)Marshal.PtrToStructure(p, typeof(CRED)); var b = new byte[c.BlobSize]; if (c.BlobSize > 0) Marshal.Copy(c.Blob, b, 0, (int)c.BlobSize);
      var h = BitConverter.ToString(SHA256.Create().ComputeHash(b)).Replace("-", "").Substring(0, 12).ToLower();
      return "present sha256:" + h + " bytes:" + c.BlobSize + " written:" + DateTime.FromFileTimeUtc(c.LastWritten).ToString("yyyy-MM-ddTHH:mm:ssZ"); }
    finally { CredFree(p); } } }
'@
`;
const credFp = (targets) => { const r = {}; const o = ps(`${FP}\n${targets.map((t) => `"${t}=" + [CredFp]::Get('${t}')`).join('\n')}`).split(/\r?\n/); for (const l of o) { const i = l.indexOf('='); if (i > 0) r[l.slice(0, i)] = l.slice(i + 1); } return r; };
const realCreds = ['Plinth/secret/local_management_token', 'Plinth/secret/hf_token'];
const listPlinthCreds = () => (spawnSync('cmdkey', ['/list'], { encoding: 'utf8' }).stdout || '').split(/\r?\n/).map((l) => (l.match(/target=(Plinth[^\s]*)/i) || [])[1]).filter(Boolean).sort();

// ---- the app: start the installed exe with the WebView2 debug port (the only env change) and attach
async function attach(port, ms = 60000) {
  const t0 = Date.now();
  for (;;) {
    try {
      const browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
      const ctx = browser.contexts()[0];
      let page = ctx?.pages()[0];
      for (let i = 0; i < 20 && !page; i++) { await sleep(300); page = ctx.pages()[0]; }
      if (page) return { browser, page };
    } catch { /* not up yet */ }
    if (Date.now() - t0 > ms) return null;
    await sleep(500);
  }
}
const startApp = (exe, port, env = {}) => spawn(exe, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`, ...env }, stdio: 'ignore', detached: false });
const invoker = (page) => (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
// local paths and addresses never reach a picture: only an element is shot, and its text is masked first
const maskPage = (page) => page.evaluate(() => {
  const fix = (s) => s.replace(/[A-Za-z]:[\\/]Users[\\/][^\\/\s"'<>|]+/gi, 'C:\\Users\\<user>').replace(/D:[\\/]Workspace[\\/]plinth/gi, '<work>').replace(/D:[\\/]Workspace/gi, '<workspace>').replace(/\bD:[\\/]/gi, '<D>\\');
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT); const ns = []; while (w.nextNode()) ns.push(w.currentNode);
  for (const n of ns) { const v = fix(n.nodeValue); if (v !== n.nodeValue) n.nodeValue = v; }
  for (const i of document.querySelectorAll('input, textarea')) { if (i.type === 'checkbox' || i.type === 'radio') continue; const v = fix(i.value || ''); if (v !== i.value) i.value = v; }
});
const shotEl = async (page, sel, name) => { await maskPage(page).catch(() => {}); const el = page.locator(sel).first(); await el.scrollIntoViewIfNeeded().catch(() => {}); await el.screenshot({ path: `${shots}/${name}.png` }); };
const toRoute = async (page, hash, sel) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForSelector(sel, { timeout: 20000 }); await sleep(500); };
const setUiDone = async (inv, extra = {}) => { await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 }, ui_language: 'en', ...extra } } }); };
const fmtLog = (l) => `${new Date(l.ts_ms).toISOString().slice(11, 19)}Z [${l.level}] ${l.text}`;
const updLogs = async (inv) => (await inv('logs_tail', { req: { n: 400 } })).filter((l) => l.source === 'update').map(fmtLog);
// the app exits within milliseconds of its last log line when it hands over to the installer: take the lines from the app's own event, not by polling
async function captureEvents(page, store) {
  await page.exposeFunction('suLog', (l) => { if (l.source === 'update') { const s = fmtLog(l); if (!store.includes(s)) store.push(s); } });
  await page.evaluate(async () => { const cb = window.__TAURI_INTERNALS__.transformCallback((e) => window.suLog(e.payload)); await window.__TAURI_INTERNALS__.invoke('plugin:event|listen', { event: 'log://line', target: { kind: 'Any' }, handler: cb }); });
}
// collect every `update` log line the app shows while we work (the log is kept in memory only: a restart loses it)
function watchLogs(inv, store) { let stop = false; (async () => { while (!stop) { try { for (const l of await updLogs(inv)) if (!store.includes(l)) store.push(l); } catch { /* app gone */ } await sleep(250); } })(); return () => { stop = true; }; }
const sha256File = (f) => createHash('sha256').update(readFileSync(f)).digest('hex');
const waitState = async (inv, pred, ms, what) => { const t0 = Date.now(); let st; for (;;) { st = await inv('update_status'); if (pred(st)) return st; if (Date.now() - t0 > ms) throw new Error(`timed out: ${what}; last state ${JSON.stringify({ state: st.state, version: st.version })}`); await sleep(250); } };

// ====================================================================================================================
if (phase === 'negative') {
  // The release build only talks https (tauri-plugin-updater refuses http outside debug builds; seen in the first try of this proof:
  // "The update address must use https"). So no local server: the manifests are served by https://httpbin.org/base64/<manifest> (a public
  // echo service that returns the decoded text), and the package they name is the real rc.5 asset of the published GitHub release.
  const inst = installDir();
  const neg = `${scratch}/neg`;
  rmSync(neg, { recursive: true, force: true });
  mkdirSync(`${neg}/app`, { recursive: true });
  for (const f of ['plinth-desktop.exe', 'plinth.exe']) copyFileSync(path.join(inst, f), `${neg}/app/${f}`);
  out(`copy of the installed program: ${statSync(`${neg}/app/plinth-desktop.exe`).size} bytes, plinth --version: ${cliVersion(`${neg}/app`)}`);
  const rc5 = `${releases}/0.1.0-rc.5`;
  const rc4 = `${releases}/0.1.0-rc.4`;
  const sigOf = (dir, v) => readFileSync(`${dir}/Plinth_${v}_x64-setup.exe.sig`, 'utf8').trim();
  const file = 'Plinth_0.1.0-rc.5_x64-setup.exe';
  const assetUrl = `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0-rc.5/${file}`;
  const foreign = makeKeyPair();
  const pkgBytes = readFileSync(`${rc5}/${file}`);
  const cases = {
    'a': { sig: sigOf(rc4, '0.1.0-rc.4'), expectReject: true, what: 'the genuine signature of the rc.4 setup (real key) put on the rc.5 package' },
    'b': { sig: signBytes(foreign, pkgBytes, trustedComment(file, '0.1.0-rc.5')), expectReject: true, what: 'a well-formed signature of the rc.5 package made with a key that is not the one in the app' },
    'c': { sig: sigOf(rc5, '0.1.0-rc.5'), expectReject: false, what: 'CONTROL: the real rc.5 manifest content, same route, same package: accepted' },
  };
  const manifestUrl = (c) => { const m = JSON.stringify({ version: '0.1.0-rc.5', notes: 'negative test', pub_date: '2026-12-07T00:00:00Z', platforms: { 'windows-x86_64': { signature: c.sig, url: assetUrl } } }); return 'https://httpbin.org/base64/' + Buffer.from(m).toString('base64').replace(/\+/g, '-').replace(/\//g, '_'); };
  const profile = `${neg}/profile`;
  mkdirSync(profile, { recursive: true });
  const proc = startApp(`${neg}/app/plinth-desktop.exe`, 9334, { PLINTH_DATA_DIR: win(profile), PLINTH_LOCK_DIR: win(`${neg}/locks`), WEBVIEW2_USER_DATA_FOLDER: win(`${neg}/wv`), PLINTH_CHECK_DELAY_SECS: '99999' });
  const a = await attach(9334);
  if (!a) { proc.kill(); check('the copy started and could be attached', false); finish(); }
  const { page, browser } = a;
  const inv = invoker(page);
  try {
    await sleep(3500);
    await setUiDone(inv, { update_mode: 'auto' });
    await page.reload(); await sleep(1500);
    const st0 = await inv('update_status');
    check('the copy is rc.4 and has the real updater key built in', st0.current === '0.1.0-rc.4' && st0.key_configured === true, `${st0.current}, key_configured ${st0.key_configured}`);
    const pend = () => existsSync(`${profile}/updates/pending.bin`) || existsSync(`${profile}/updates/pending.json`);
    for (const [name, c] of Object.entries(cases)) {
      await inv('settings_set', { req: { patch: { update_endpoint: manifestUrl(c), update_mode: 'auto' } } });
      let err = '';
      try { await inv('update_check', { req: { manual: true } }); } catch (e) { err = String(e); }
      let st = await inv('update_status');
      if (!c.expectReject) st = await waitState(inv, (x) => ['ready', 'error'].includes(x.state), 120000, 'control download');
      const line = (await updLogs(inv)).filter((l) => /rejected|did not succeed|checks out/i.test(l)).slice(-1)[0] || '';
      if (c.expectReject) check(`refused: ${c.what}`, st.state === 'error' && st.rejected === true && !pend(), `state ${st.state}, rejected ${st.rejected}, package kept: ${pend()}; log: ${line}`);
      else check(c.what, st.state === 'ready' && pend(), `state ${st.state}, package kept: ${pend()}; log: ${line}`);
      if (name === 'a') { await toRoute(page, '#/settings', '#sec-update'); await maskPage(page); await page.evaluate(() => { const i = document.getElementById('s-upd-ep'); if (i) i.value = '(test manifest address)'; }); await shotEl(page, '#sec-update', 'negative-rejected'); }
    }
    out('\nupdate lines in the copy\'s log:');
    for (const l of await updLogs(inv)) out('  ' + l);
  } finally {
    try { await browser.close(); } catch { /* ignore */ }
    proc.kill();
    await sleep(1000);
    rmSync(`${neg}`, { recursive: true, force: true });
  }
  finish();
}

// ====================================================================================================================
if (phase === 'baseline' || phase === 'update' || phase === 'after') {
  const dir0 = installDir();
  const reg0 = regInfo();
  out(`phase ${phase}, ${new Date().toISOString()}`);
  out(`Windows: ${ps('(Get-CimInstance Win32_OperatingSystem | Select -Expand Caption) + " " + [Environment]::OSVersion.Version')}`);
  out(`Windows uninstall entry: ${JSON.stringify({ DisplayName: reg0?.DisplayName, Publisher: reg0?.Publisher, DisplayVersion: reg0?.DisplayVersion })}`);
  const entries = ps(`(Get-ChildItem HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall | ForEach-Object { (Get-ItemProperty $_.PSPath).DisplayName } | Where-Object { $_ -eq 'Plinth' } | Measure-Object).Count`);
  out(`Entries named exactly Plinth in Installed apps (HKCU; the old 0.3.1 entry has another name): ${entries}`);
  const exe = path.join(dir0, 'plinth-desktop.exe');
  const PORT = 9333;
  const dataDir = path.join(process.env.APPDATA, 'Plinth');
  const credBefore = credFp(realCreds);
  out(`Credential Manager before the start: ${JSON.stringify(credBefore)}`);
  const savedFile = `${scratch}/cred-before.json`;
  if (phase === 'update' && existsSync(savedFile)) { /* the fingerprints taken at the end of baseline are the reference */ }
  const logsSeen = [];
  let proc = startApp(exe, PORT);
  let a = await attach(PORT);
  if (!a) { proc.kill(); check('the installed app started and could be attached', false); finish(); }
  let { page, browser } = a;
  let inv = invoker(page);
  let stopWatch = () => {};
  try {
    await sleep(3500);
    const about = await inv('about_info');
    const st0 = await inv('update_status');
    check(`the app says ${phase === 'after' ? 'the new' : 'the installed'} version: ${st0.current}`, !!st0.current, `update_status.current ${st0.current}, about ${about.version}, uninstall entry ${reg0?.DisplayVersion}`);
    check('app, About, Windows entry and the bundled plinth --version agree', st0.current === about.version && about.version === reg0?.DisplayVersion && cliVersion(dir0).includes(about.version), `plinth --version: ${cliVersion(dir0)}`);
    out(`update address in the app: ${st0.endpoint}; key configured: ${st0.key_configured}; mode: ${st0.mode}`);

    if (phase === 'baseline') {
      // library: hard-linked copy of the test library (nothing downloaded); settings the proof then looks for after the update
      if (!existsSync(lib)) { out('the test library copy is missing: ' + lib); }
      await setUiDone(inv, { library_root: win(lib), update_mode: 'auto' });
      await inv('settings_set', { req: { patch: { token: 'hf_SELFUPDATEdummyTOKEN0123456789abcdefghij' } } });
      await page.reload(); await sleep(1500);
      const s = await inv('settings_get');
      check('settings saved: language en, library = the test library copy, update mode auto, a dummy Hugging Face token set', s.ui_language === 'en' && s.update_mode === 'auto' && s.token_set === true && String(s.library_root).toLowerCase() === win(lib).toLowerCase(), `ui_language ${s.ui_language}, update_mode ${s.update_mode}, token_set ${s.token_set}`);
      const cr = credFp(realCreds);
      out(`Credential Manager after the settings: ${JSON.stringify(cr)}`);
      check('Credential Manager holds the local management token and the Hugging Face token entry', /^present/.test(cr[realCreds[0]]) && /^present/.test(cr[realCreds[1]]));
      writeFileSync(savedFile, JSON.stringify({ cr, settings: { ui_language: s.ui_language, update_mode: s.update_mode, library_root: s.library_root, gateway_port: s.gateway_port } }));
      // the check before any release exists: the button, as a user presses it
      stopWatch = watchLogs(inv, logsSeen);
      await toRoute(page, '#/settings', '#sec-update');
      await page.click('[data-action="upd-check"]');
      const st = await waitState(inv, (x) => x.state !== 'checking' && x.state !== 'idle', 60000, 'baseline answer');
      await sleep(500);
      const text = await page.locator('#upd-state').innerText();
      out(`baseline answer (state ${st.state}), word for word: ${JSON.stringify(text.replace(/\s+/g, ' ').trim())}`);
      out(`baseline status message: ${JSON.stringify(st.message)}`);
      await shotEl(page, '#sec-update', 'rc4-baseline-no-release');
      check('baseline: with no release published the check ends in an error (the later success comes from the release)', st.state === 'error', `state ${st.state}`);
      for (const l of await updLogs(inv)) out('  log: ' + l);
    }

    if (phase === 'update') {
      const ref = existsSync(savedFile) ? JSON.parse(readFileSync(savedFile, 'utf8')) : null;
      check('rc.4 is what is installed and running', st0.current === '0.1.0-rc.4', st0.current);
      out(`update mode of this run: ${MODE}`);
      // what the user has set, as the app reports it, and the two files it lives in (compared after the update)
      const volatile = (k) => /last_check|checked|^version$/.test(k);
      const snap = async () => { const s = await inv('settings_get'); return Object.fromEntries(Object.entries(s).filter(([k]) => !volatile(k)).map(([k, v]) => [k, JSON.stringify(v)])); };
      await inv('settings_set', { req: { patch: { update_mode: MODE } } });
      const sBefore = await snap();
      const fileKeys = (f) => { try { return Object.keys(JSON.parse(readFileSync(path.join(dataDir, f), 'utf8'))).sort(); } catch { return []; } };
      const filesBefore = { 'settings.json': fileKeys('settings.json'), 'desktop-ui.json': fileKeys('desktop-ui.json') };
      stopWatch = watchLogs(inv, logsSeen);
      await captureEvents(page, logsSeen);
      await toRoute(page, '#/settings', '#settings-project');
      await page.click('.preferences-nav [data-group=project]');
      await page.waitForSelector('#about-card');
      await shotEl(page, '#about-card > header', `${MODE}-rc4-about`);
      await toRoute(page, '#/settings', '#sec-update');
      const t0 = Date.now();
      await page.click('[data-action="upd-check"]');
      let found;
      if (MODE === 'remind') found = await waitState(inv, (x) => ['available', 'error', 'none'].includes(x.state), 90000, 'update found');
      else found = await waitState(inv, (x) => ['available', 'downloading', 'ready', 'error', 'none'].includes(x.state), 90000, 'update found');
      out(`found after ${((Date.now() - t0) / 1000).toFixed(1)} s: state ${found.state}, version ${found.version}`);
      await sleep(400);
      if (MODE === 'remind') {
        check('"update available" with version 0.1.0-rc.5 and the test-build notes (English and Chinese)', found.state === 'available' && found.version === '0.1.0-rc.5' && /TEST BUILD 0\.1\.0-rc\.5/.test(found.notes || '') && /NOT the 0\.1\.0 release/.test(found.notes || '') && /[\u4e00-\u9fff]/.test(found.notes || ''), `state ${found.state}, notes ${JSON.stringify((found.notes || '').split(/\r?\n/)[0])}`);
        const shown = await page.locator('#upd-state').innerText();
        out(`what the Updates card says: ${JSON.stringify(shown.replace(/\s+/g, ' ').trim())}`);
        // What changed: the test-build notes in full (English first, then Chinese), and the release page of this version.
        const noteBlock = (await page.locator('#upd-notes').count()) ? await page.locator('#upd-notes').innerText() : '';
        const tagUrl = 'https://github.com/Scorp1o117/plinth/releases/tag/v0.1.0-rc.5';
        check('the card shows the notes as an introduction and links to the release page of rc.5', found.release_url === tagUrl && /TEST BUILD 0\.1\.0-rc\.5/.test(noteBlock) && /NOT the 0\.1\.0 release/.test(noteBlock) && /[\u4e00-\u9fff]/.test(noteBlock) && (await page.locator('[data-action="upd-release-notes"]').getAttribute('data-url')) === tagUrl, JSON.stringify({ release_url: found.release_url, first: noteBlock.split(/\r?\n/)[0] }));
        await shotEl(page, '#sec-update', `${MODE}-rc4-update-available`);
        check('notify mode: nothing was downloaded before the user pressed the button', !existsSync(path.join(dataDir, 'updates', 'pending.bin')));
      } else {
        check('the check found 0.1.0-rc.5 and started the download by itself (automatic mode)', ['available', 'downloading', 'ready'].includes(found.state) && found.version === '0.1.0-rc.5', `state ${found.state}, version ${found.version}`);
        const ready = await waitState(inv, (x) => ['ready', 'error'].includes(x.state), 180000, 'download');
        out(`ready after ${((Date.now() - t0) / 1000).toFixed(1)} s from the press: state ${ready.state}`);
        check('automatic mode: the package was downloaded and kept for the next start (state ready, pending.json names rc.5)', ready.state === 'ready' && ready.pending?.version === '0.1.0-rc.5', JSON.stringify({ state: ready.state, pending: ready.pending?.version }));
        const pn = ready.pending?.notes || '';
        check('the notes kept with the package are the test-build text (English and Chinese)', /TEST BUILD 0\.1\.0-rc\.5/.test(pn) && /NOT the 0\.1\.0 release/.test(pn) && /[\u4e00-\u9fff]/.test(pn), JSON.stringify(pn.split(/\r?\n/)[0]));
        const readyNotes = (await page.locator('#upd-notes').count()) ? await page.locator('#upd-notes').innerText() : '';
        const readyTag = 'https://github.com/Scorp1o117/plinth/releases/tag/v0.1.0-rc.5';
        check('ready: the card still shows the notes of the downloaded version and its release page', ready.release_url === readyTag && ready.pending?.release_url === readyTag && /TEST BUILD 0\.1\.0-rc\.5/.test(readyNotes) && (await page.locator('[data-action="upd-release-notes"]').getAttribute('data-url')) === readyTag, JSON.stringify({ release_url: ready.release_url, pending: ready.pending?.release_url, first: readyNotes.split(/\r?\n/)[0] }));
        await sleep(500);
        await shotEl(page, '#sec-update', `${MODE}-rc4-update-ready`);
        const pendBin = path.join(dataDir, 'updates', 'pending.bin');
        const dlHash = existsSync(pendBin) ? sha256File(pendBin) : '';
        check('the kept package is byte for byte the rc.5 setup that was built and published', dlHash === sha256File(`${releases}/0.1.0-rc.5/Plinth_0.1.0-rc.5_x64-setup.exe`), `${statSync(pendBin).size} bytes, sha256 ${dlHash}`);
      }
      const tq = Date.now();
      let ts;
      const installLines = [];
      if (MODE === 'remind') {
        // "Update now and restart": download, check the signature, stop the model, start the installer; the app exits by itself
        await page.click('[data-action="upd-install"]');
        for (let i = 0; i < 240 && proc.exitCode === null; i++) await sleep(500);
        await sleep(300);
        out(`the app exited by itself after ${((Date.now() - tq) / 1000).toFixed(0)} s (exit code ${proc.exitCode})`);
        check('the app downloaded, verified and handed over to the installer, then exited by itself', proc.exitCode !== null, `exit code ${proc.exitCode}`);
        stopWatch();
        ts = tq;
      } else {
        stopWatch();
        await inv('quit_app').catch(() => {});
        await browser.close().catch(() => {});
        for (let i = 0; i < 40 && proc.exitCode === null; i++) await sleep(500);
        check('the app closed completely (quit, not hidden to the tray)', proc.exitCode !== null, `exit code ${proc.exitCode}`);
        out(`plinth-desktop processes after quit: ${ps("(Get-Process plinth-desktop -ErrorAction SilentlyContinue | Measure-Object).Count")}`);
        ts = Date.now();
        proc = startApp(exe, PORT);
        // best effort: the process that runs the installer exits at once and its log is in memory only; try to read its update lines before it goes
        const probe = await attach(PORT, 8000).catch(() => null);
        if (probe) { const pinv = invoker(probe.page); await captureEvents(probe.page, installLines).catch(() => {}); const stopProbe = watchLogs(pinv, installLines); for (let i = 0; i < 30 && proc.exitCode === null; i++) await sleep(250); stopProbe(); await probe.browser.close().catch(() => {}); }
      }
      out('update lines seen in the process that ran the installer:');
      for (const l of [...logsSeen, ...installLines]) out('  log: ' + l);
      const seen = [...logsSeen, ...installLines];
      const base4 = [/\[info\] Found version 0\.1\.0-rc\.5 \(current 0\.1\.0-rc\.4\)$/, /\[info\] Downloading 0\.1\.0-rc\.5: https:\/\/github\.com\/Scorp1o117\/plinth\/releases\/download\/v0\.1\.0-rc\.5\/Plinth_0\.1\.0-rc\.5_x64-setup\.exe$/, /\[info\] The update package 0\.1\.0-rc\.5 was downloaded \(\d+ bytes\) and its signature checks out$/];
      const expectOrder = MODE === 'remind'
        ? base4.slice(0, 2) // the next two lines (downloaded + signature checks out, Installing) are written within milliseconds of the exit: the page cannot hand them over in time. The auto-mode run shows them.
        : [...base4, /\[info\] Installing the update 0\.1\.0-rc\.5 downloaded last time$/, /\[info\] Installing 0\.1\.0-rc\.5: stopping the running model first, then starting the installer$/];
      let at = -1; let okOrder = true; for (const re of expectOrder) { const i = seen.findIndex((l, ix) => ix > at && re.test(l)); if (i < 0) { okOrder = false; out(`  (missing: ${re})`); break; } at = i; }
      check(MODE === 'remind' ? 'log, in this order: found, downloading from the GitHub asset URL (the lines after it are lost to the exit of the process, see the auto-mode run)' : 'log, in this order: found, downloading from the GitHub asset URL, downloaded with signature check, installing the update downloaded last time, installing', okOrder);
      // the installer runs in passive mode and starts the new program
      let flipped = null;
      for (let i = 0; i < 360 && flipped === null; i++) { if (regInfo()?.DisplayVersion === '0.1.0-rc.5') flipped = i; else await sleep(1000); }
      out(`Windows entry reads 0.1.0-rc.5 ${flipped === null ? 'never' : `${((Date.now() - ts) / 1000).toFixed(0)} s after the ${MODE === 'remind' ? 'button press' : 'second start'}`}`);
      check('the installer replaced rc.4 by rc.5 (Windows entry)', flipped !== null);
      const newApp = await attach(PORT, 120000);
      check('the installer relaunched the program (the debug port of the first one is inherited)', !!newApp);
      if (!newApp) { finish(); }
      ({ browser, page } = newApp); inv = invoker(page);
      await sleep(3500);
      out(`from the close/press to rc.5 running: ${((Date.now() - tq) / 1000).toFixed(0)} s`);
      const after = await inv('update_status');
      const about2 = await inv('about_info');
      const dir1 = installDir();
      check('rc.5 is running: update_status.current, About, Windows entry, bundled plinth --version', after.current === '0.1.0-rc.5' && about2.version === '0.1.0-rc.5' && regInfo()?.DisplayVersion === '0.1.0-rc.5' && cliVersion(dir1).includes('0.1.0-rc.5'), `${after.current} / ${about2.version} / ${regInfo()?.DisplayVersion} / ${cliVersion(dir1)}`);
      check('one Plinth entry in Installed apps, install folder unchanged', ps(`(Get-ChildItem HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall | ForEach-Object { (Get-ItemProperty $_.PSPath).DisplayName } | Where-Object { $_ -eq 'Plinth' } | Measure-Object).Count`) === '1' && dir1 === dir0);
      const lg = await updLogs(inv);
      out('update lines in the log of the new process:');
      for (const l of lg) out('  log: ' + l);
      out(`pending files after the update: bin ${existsSync(path.join(dataDir, 'updates', 'pending.bin'))}, json ${existsSync(path.join(dataDir, 'updates', 'pending.json'))}`);
      await toRoute(page, '#/settings', '#settings-project');
      await page.click('.preferences-nav [data-group=project]');
      await page.waitForSelector('#about-card');
      await shotEl(page, '#about-card > header', `${MODE}-rc5-about`);
      await toRoute(page, '#/settings', '#sec-update');
      await shotEl(page, '#sec-update', `${MODE}-rc5-updates-card`);
      await page.click('[data-action="upd-check"]');
      const again = await waitState(inv, (x) => x.state !== 'checking', 60000, 'second check');
      await sleep(400);
      check('"Check for updates" again on rc.5: already the latest version', again.state === 'none', `state ${again.state}, ${JSON.stringify(again.message)}`);
      await shotEl(page, '#sec-update', `${MODE}-rc5-already-latest`);
      for (const l of await updLogs(inv)) if (/Already the latest/.test(l)) out('  log: ' + l);
      // what survived
      const sAfter = await snap();
      const diff = Object.keys({ ...sBefore, ...sAfter }).filter((k) => sBefore[k] !== sAfter[k]);
      check(`settings survived: every setting the app reports is unchanged (${Object.keys(sBefore).length} values; language ${sAfter.ui_language}, update mode ${sAfter.update_mode}, library, gateway port, token_set ${sAfter.token_set})`, diff.length === 0, diff.length ? `changed: ${diff.join(', ')}` : '');
      const filesAfter = { 'settings.json': fileKeys('settings.json'), 'desktop-ui.json': fileKeys('desktop-ui.json') };
      check('the settings files keep every key they had (settings.json, desktop-ui.json)', Object.keys(filesBefore).every((f) => filesBefore[f].every((k) => filesAfter[f].includes(k))), `settings.json ${filesBefore['settings.json'].length} -> ${filesAfter['settings.json'].length} keys, ui.json ${filesBefore['desktop-ui.json'].length} -> ${filesAfter['desktop-ui.json'].length} keys`);
      const cr2 = credFp(realCreds);
      out(`Credential Manager after the update: ${JSON.stringify(cr2)}`);
      const refCr = ref?.cr || credBefore;
      check('Credential Manager: local management token and Hugging Face token entry are still there with the same stored values (fingerprint and write time)', realCreds.every((t) => /^present/.test(cr2[t]) && cr2[t] === refCr[t]), realCreds.map((t) => `${t.split('/').pop()}: ${cr2[t] === refCr[t] ? 'same' : 'DIFFERENT'}`).join(', '));
    }

    if (phase === 'update' || phase === 'after') {
      // a quick chat on the small local model of the test library (nothing is downloaded)
      const s = await inv('settings_get');
      out(`library in use: ${String(s.library_root).toLowerCase() === win(lib).toLowerCase() ? 'the test library copy' : 'another folder'}`);
      await inv('instance_start', { req: { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf', engine: 'llama_cpp' } });
      let inst; const tm = Date.now();
      for (;;) { inst = (await inv('instance_status')).instance; if (inst.state === 'running' || inst.state === 'error' || Date.now() - tm > 120000) break; await sleep(500); }
      check('the model started on the new version', inst.state === 'running', `${inst.state} after ${((Date.now() - tm) / 1000).toFixed(0)} s, ${inst.file || ''}`);
      if (inst.state === 'running') {
        const port = s.gateway_port || 17870;
        const res = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ model: 'plinth', messages: [{ role: 'user', content: 'Reply with one short sentence about the sea.' }], max_tokens: 40, chat_template_kwargs: { enable_thinking: false } }) });
        const body = await res.json().catch(() => ({}));
        const text = body.choices?.[0]?.message?.content || '';
        check('chat through the app\'s gateway works', res.ok && text.trim().length > 0, `HTTP ${res.status}, reply ${JSON.stringify(text.slice(0, 80))}`);
        await inv('instance_stop').catch(() => {});
      }
    }
    if (phase === 'after') {
      const cr = credFp(realCreds);
      out(`Credential Manager: ${JSON.stringify(cr)}`);
      check('Credential Manager entries present', realCreds.every((t) => /^present/.test(cr[t])));
    }
  } catch (e) {
    check('no unexpected error in the proof', false, String(e.stack || e).split('\n').slice(0, 3).join(' | '));
  } finally {
    stopWatch();
    // leave the app running only when asked: the owner's PC gets a closed app
    if (!process.env.PLINTH_SU_KEEP_RUNNING) { try { await invoker(page)('quit_app'); } catch { /* ignore */ } await sleep(2000); }
    try { await browser.close(); } catch { /* ignore */ }
  }
  finish();
}

if (phase === 'cleanup') {
  spawnSync('cmdkey', ['/delete:Plinth/secret/hf_token'], { stdio: 'ignore' });
  out(`dummy Hugging Face token entry removed; entries now: ${listPlinthCreds().join(', ')}`);
  finish();
}
console.error('usage: node tools/proof-selfupdate.mjs negative|baseline|update|after|cleanup');
process.exit(2);
