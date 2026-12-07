// The Hugging Face access token (设置 › 网络): typed in the page, saved through settings_set, and then it must not come back
// in clear anywhere the app writes or shows: settings_get, desktop-ui.json, the page itself, the log, the diagnostics zip.
// Real backend, throw-away data dir, nothing leaves this machine (the token is never sent anywhere in this run).
//   node tools/proof-token.mjs        build first: cargo build -p plinth-desktop --features custom-protocol
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/token');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const data = `${base}/proof-token-profile`;
const SECRET = 'hf_PROOFtokenABCDEFGHIJKLMNOPQRSTUVWXYZ012345';
// The token lives in Windows Credential Manager. A throw-away prefix keeps this run away from the real entries.
const CRED = 'Plinth/test-proof-token';
const ps = (c) => { try { return execFileSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8' }); } catch { return ''; } };
const credNames = ['hf_token', 'remote_access_key', 'remote_management_key'];
const dropCreds = () => credNames.forEach((n) => ps(`cmdkey /delete:${CRED}/secret/${n}`));
const credSet = () => ps('cmdkey /list').toLowerCase().includes(`${CRED}/secret/hf_token`.toLowerCase());
rmSync(data, { recursive: true, force: true });
dropCreds();

const results = [];
const check = (name, ok, detail = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const app = await launch({ data, port: 9243, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const settle = (ms = 600) => page.waitForTimeout(ms);
const readAll = (dir) => { const out = []; const walk = (d) => { for (const f of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, f.name); if (f.isDirectory()) { if (f.name !== 'wv') walk(p); } else out.push(p); } }; walk(dir); return out; };
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(3500);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.reload(); await page.waitForTimeout(1500);
  await page.evaluate(() => { location.hash = '#/settings'; }); await settle(900);

  // the field before anything is saved
  check('no token saved yet: settings_get says token_set false', (await inv('settings_get')).token_set === false);
  check('the field is a masked input (type=password)', (await page.getAttribute('#s-hf-token', 'type')) === 'password');
  await page.locator('#f-hf-token').scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${shots}/1-empty.png` });

  // type, show with the eye, hide again
  await page.fill('#s-hf-token', SECRET);
  await page.click('[data-action="tok-toggle"]'); await settle(200);
  check('the eye shows what was typed', (await page.getAttribute('#s-hf-token', 'type')) === 'text' && (await page.inputValue('#s-hf-token')) === SECRET);
  await page.screenshot({ path: `${shots}/2-typed-shown.png` });
  await page.click('[data-action="tok-toggle"]'); await settle(200);
  check('...and hides it again', (await page.getAttribute('#s-hf-token', 'type')) === 'password');
  // an empty or spaced value is refused in the page
  await page.fill('#s-hf-token', 'hf_with space'); await page.click('[data-action="tok-save"]'); await settle(400);
  check('a token with a space is refused, nothing saved', (await inv('settings_get')).token_set === false);
  await page.fill('#s-hf-token', SECRET);

  // save
  await page.click('[data-action="tok-save"]'); await settle(900);
  const s = await inv('settings_get');
  const sj = JSON.stringify(s);
  check('settings_get: token_set is true', s.token_set === true);
  check('settings_get does not contain the token, in any field', !sj.includes(SECRET) && !('hf_token' in s) && !('token' in s), `${Object.keys(s).filter((k) => /token/i.test(k)).join(',')}`);
  check('the page shows the saved state (dots, 更换, 清除) and no input', (await page.locator('#s-hf-token').count()) === 0 && (await page.locator('[data-action="tok-edit"]').count()) === 1 && (await page.locator('[data-action="tok-clear"]').count()) === 1);
  const html = await page.evaluate(() => document.documentElement.outerHTML + ' ' + [...document.querySelectorAll('input,textarea')].map((e) => e.value).join(' '));
  check('the page (markup and field values) does not contain the token', !html.includes(SECRET));
  await page.locator('#f-hf-token').scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${shots}/3-saved.png` });

  // the files the app writes
  const files = readAll(data).filter((f) => !/[\\/]wv[\\/]/.test(f));
  const ui = files.find((f) => /desktop-ui\.json$/.test(f));
  check('desktop-ui.json exists and does not contain the token', !!ui && !readFileSync(ui, 'utf8').includes(SECRET), ui || 'missing');
  const inSettings = files.filter((f) => /settings\.json$/.test(f)).filter((f) => readFileSync(f, 'utf8').includes(SECRET));
  check('the token is in Windows Credential Manager and settings.json does not contain it', credSet() && inSettings.length === 0, `credential: ${credSet()}, settings.json files with the token: ${inSettings.length}`);

  // logs
  const logs = JSON.stringify(await inv('logs_tail', { req: { n: 800 } }));
  check('the log (logs_tail) does not contain the token', !logs.includes(SECRET));
  check('no file the app wrote contains the token', files.every((f) => { try { return !readFileSync(f, 'utf8').includes(SECRET); } catch { return true; } }));

  // diagnostics zip
  const dz = await inv('diagnostics_export');
  check('diagnostics zip written', existsSync(dz.path), dz.path);
  const dir = `${base}/proof-token-unzipped`;
  rmSync(dir, { recursive: true, force: true }); mkdirSync(dir, { recursive: true });
  execFileSync('tar', ['-xf', dz.path, '-C', dir]);
  const zfiles = readAll(dir);
  const blob = zfiles.map((f) => readFileSync(f, 'utf8')).join('\n');
  check('the zip holds settings.json, desktop-ui.json and the log', ['settings.json', 'desktop-ui.json', 'app.log'].every((n) => zfiles.some((f) => f.endsWith(n))), zfiles.map((f) => path.basename(f)).join(', '));
  check('the zip does not contain the token', !blob.includes(SECRET));
  check('...and settings.json in the zip shows <redacted> in its place', /"(hf_)?token"\s*:\s*"<redacted>"/.test(readFileSync(zfiles.find((f) => f.endsWith('settings.json')), 'utf8')));

  // replace and clear
  await page.click('[data-action="tok-edit"]'); await settle(300);
  check('更换 opens an empty input (the old token is not shown)', (await page.inputValue('#s-hf-token')) === '');
  await page.click('[data-action="tok-cancel"]'); await settle(300);
  await page.click('[data-action="tok-clear"]'); await settle(500);
  await page.click('#dc-ok'); await settle(900);
  check('清除 removes it: token_set false and the empty input is back', (await inv('settings_get')).token_set === false && (await page.locator('#s-hf-token').count()) === 1);
  check('...and the Credential Manager entry is gone', !credSet());
  await page.screenshot({ path: `${shots}/4-cleared.png` });
  check('no console errors', !app.logs.some((l) => /error/i.test(l)), app.logs.filter((l) => /error/i.test(l)).join(' | '));
} finally {
  await app.close(true);
}

// ---- an earlier build kept the token in settings.json: the first start moves it into Credential Manager
{
  writeFileSync(`${data}/settings.json`, JSON.stringify({ hf_token: SECRET }));
  const app2 = await launch({ data, port: 9244, env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED } });
  try {
    await app2.page.waitForTimeout(3500);
    const inv2 = (c, r) => app2.page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
    check('migration: the token from the old settings.json is in use (token_set)', (await inv2('settings_get')).token_set === true);
    check('migration: it is in Credential Manager', credSet());
    check('migration: settings.json no longer contains it', !readFileSync(`${data}/settings.json`, 'utf8').includes(SECRET));
    const lg = JSON.stringify(await inv2('logs_tail', { req: { n: 800 } }));
    check('migration: the log says it was moved, without the value', /Credential Manager/.test(lg) && !lg.includes(SECRET));
  } finally {
    await app2.close();
    dropCreds();
  }
}
const fails = results.filter((r) => !r).length;
console.log(fails ? `${fails} FAILED` : `all ${results.length} passed`);
process.exit(fails ? 1 : 0);
