// Proof for the custom LAN access key (0.1.9, Plinth issue: the key was auto-generated only).
//
// Real app, real gateway, a throw-away profile with LAN on and keys required, real HTTP requests:
//   * Settings → 网络 accepts a key the person types, masked while typing, reveal without losing it;
//   * saving takes effect at once: the generated key answers 401, the new one 200, no overlap;
//   * the managed /admin settings surface replaces it again, with CSRF, and every admin session ends;
//   * a weak value is refused with a field error that never repeats it;
//   * the custom key survives a real restart of the app (settings + credential store), while the generated key stays gone;
//   * no key reaches settings.json, desktop-ui.json, the logs or the visible page.
//
// Build first: cargo build -p plinth-desktop --features custom-protocol
// Run: PLINTH_PLAYWRIGHT_FROM=<file next to node_modules with playwright-core> node tools/proof-access-key-019.mjs
// Env: PLINTH_PROOF_DIR (default <workspace>/tmp).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';
import { armProofCredentialCleanup } from './cred-clean.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/access-key-019');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const work = `${base}/proof-access-key-019`;
const profile = `${work}/profile`;
const CRED = 'Plinth/test-019-access-key';
const cleanupCredentials = armProofCredentialCleanup(CRED, { name: 'proof-access-key-019' });

const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok, detail });
  say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// A free port on this PC, so the proof never collides with a Plinth that is running.
const freePort = () => new Promise((resolve) => {
  const srv = createServer();
  srv.listen(0, '127.0.0.1', () => {
    const p = srv.address().port;
    srv.close(() => resolve(p));
  });
});

const code = async (url, headers = {}, method = 'GET', body = null) => {
  const init = { method, headers: { ...headers } };
  if (body !== null) {
    init.headers['content-type'] = 'application/json';
    init.body = typeof body === 'string' ? body : JSON.stringify(body);
  }
  const r = await fetch(url, init);
  const text = await r.text().catch(() => '');
  return { status: r.status, text, headers: r.headers };
};

const allText = (dir) => {
  const out = [];
  const walk = (d) => {
    for (const f of readdirSync(d, { withFileTypes: true })) {
      const p = `${d}/${f.name}`;
      if (f.isDirectory()) walk(p);
      else if (/\.(json|log|txt|md|jsonl)$/i.test(f.name)) out.push({ file: p, text: readFileSync(p, 'utf8') });
    }
  };
  if (existsSync(dir)) walk(dir);
  return out;
};

rmSync(work, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
const PORT = await freePort();
writeFileSync(`${profile}/settings.json`, JSON.stringify({
  schema: 1, gateway_port: PORT, language: 'en', telemetry: false,
  endpoints: ['https://hf-mirror.com', 'https://huggingface.co'],
}));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} } }));

const env = { PLINTH_CRED_TARGET: CRED, PLINTH_CHECK_DELAY_SECS: '99999' };
const common = { data: profile, env };

const app = await launch({ ...common, port: 9341 });
let { page } = app;
const inv = (c, a) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [c, a]);
const invReq = (c, req) => inv(c, { req });
const go = async (n) => {
  await page.evaluate((n) => { location.hash = `#/${n}`; }, n);
  await page.waitForTimeout(600);
};
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const shot = async (name) => {
  for (const t of ['light', 'dark']) {
    await theme(t);
    await page.waitForTimeout(350);
    await page.screenshot({ path: `${shots}/${name}-${t}.png` });
  }
  await theme('light');
};
const status = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__plinth.S.remote || {})));
const keys = () => page.evaluate(() => JSON.parse(JSON.stringify(window.__plinth.S.remoteKeys || {})));
const http = (p, key) => code(`http://127.0.0.1:${PORT}${p}`, key ? { authorization: `Bearer ${key}` } : {});

try {
  await page.setViewportSize({ width: 1600, height: 860 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await page.waitForTimeout(2000);

  // ===== 1. LAN on, keys required: a generated key to replace =====
  await go('settings');
  await page.waitForSelector('input[data-r="remote"]', { timeout: 15000 });
  await page.click('input[data-r="remote"]');
  await page.waitForSelector('#dlg-confirm[open]', { timeout: 10000 });
  await page.click('#dc-ok');
  await page.waitForFunction(() => window.__plinth.S.remote?.enabled, null, { timeout: 60000 });
  // key mode: the separate "require a key" switch (turning it on needs no extra confirm)
  await page.waitForSelector('input[data-r="lan_key"]', { timeout: 15000 });
  await page.click('input[data-r="lan_key"]');
  await page.waitForFunction(() => window.__plinth.S.remote?.lan?.require_key, null, { timeout: 60000 });
  await sleep(1500);
  const generated = (await keys()).access_key;
  check('the LAN mode is on with a generated key', !!(await status()).enabled && (await status()).lan?.require_key && !!generated && generated.length === 43, `${generated?.length} characters`);
  const generatedCode = (await http('/health', generated)).status;
  check('the generated key opens the gateway', generatedCode === 200, `HTTP ${generatedCode}`);
  const noKeyCode = (await http('/health')).status;
  check('no request is admitted without a key', noKeyCode === 401, `HTTP ${noKeyCode}`);

  // ===== 2. Settings: the key is masked, reveal works, and the person can type their own =====
  await go('settings');
  await page.waitForFunction(() => document.getElementById('rk-access'), null, { timeout: 15000 });
  await page.evaluate(() => document.getElementById('rk-access')?.scrollIntoView({ block: 'center' }));
  await page.waitForTimeout(600);
  await shot('01-settings-access-key-masked');
  const masked = await page.evaluate(() => {
    const box = document.getElementById('rk-access');
    const key = window.__plinth.S.remoteKeys?.access_key;
    return { text: box?.textContent || '', visible: document.body.innerText.includes(key), hasButton: !!document.querySelector('[data-action="rk-custom"]') };
  });
  check('the key is masked by default and not in the visible text', masked.text.length > 0 && !masked.text.includes(generated) && !masked.visible, `${masked.text.length} mask characters`);
  check('the "use your own key" action is offered beside reveal, copy and regenerate', masked.hasButton);
  await page.click('[data-action="rk-toggle"][data-k="access"]');
  const revealed = await page.evaluate((key) => document.getElementById('rk-access')?.textContent === key, generated);
  check('reveal shows the current key without saving it anywhere', revealed);
  await page.click('[data-action="rk-toggle"][data-k="access"]');

  const CUSTOM = 'my-own-lan-key-0123456789abcdef';
  await page.click('[data-action="rk-custom"]');
  await page.waitForSelector('#s-access-custom', { timeout: 5000 });
  const inputType = await page.evaluate(() => document.getElementById('s-access-custom')?.type);
  check('the field for a custom key is masked while typing', inputType === 'password', `type=${inputType}`);
  await page.fill('#s-access-custom', CUSTOM);
  await page.evaluate(() => document.getElementById('f-access-custom')?.scrollIntoView({ block: 'center' }));
  await page.waitForTimeout(300);
  await shot('02-settings-your-own-key');
  await page.click('[data-action="rk-custom-toggle"]');
  const revealInput = await page.evaluate(() => ({ type: document.getElementById('s-access-custom')?.type, value: document.getElementById('s-access-custom')?.value }));
  check('the eye reveals what was typed, without losing it', revealInput.type === 'text' && revealInput.value === CUSTOM);
  await page.click('[data-action="rk-custom-toggle"]');
  await page.click('[data-action="rk-custom-save"]');
  await page.waitForSelector('#dlg-confirm[open]', { timeout: 5000 });
  const confirmBody = await page.evaluate(() => document.getElementById('dc-body')?.innerText || '');
  check('saving asks first: the old key stops at once, with no overlap', /(没有重叠期|no overlap)/i.test(confirmBody), confirmBody.replace(/\s+/g, ' ').slice(0, 120));
  await page.click('#dc-ok');
  await page.waitForFunction((k) => window.__plinth.S.remoteKeys?.access_key === k && !document.getElementById('s-access-custom'), CUSTOM, { timeout: 30000 });
  await sleep(600);
  await page.evaluate(() => document.getElementById('rk-access')?.scrollIntoView({ block: 'center' }));
  await page.waitForTimeout(400);
  await shot('03-settings-access-key-replaced');

  const afterReplace = (await keys()).access_key;
  check('the typed key is the one in use', afterReplace === CUSTOM);
  const oldCode = (await http('/health', generated)).status;
  const newCode = (await http('/health', CUSTOM)).status;
  check('the previous key is refused and the new one accepted, at once', oldCode === 401 && newCode === 200, `old HTTP ${oldCode}, new HTTP ${newCode}`);
  const maskedAfter = await page.evaluate((k) => {
    const box = document.getElementById('rk-access');
    return { text: box?.textContent || '', visible: document.body.innerText.includes(k) };
  }, CUSTOM);
  check('the replaced key is masked again and never in the visible text', !maskedAfter.text.includes(CUSTOM) && !maskedAfter.visible);

  // ===== 3. The managed /admin settings surface replaces it again, with CSRF =====
  const adminBase = `http://127.0.0.1:${PORT}`;
  const login = await code(`${adminBase}/plinth/v1/admin/login`, { origin: adminBase }, 'POST', { key: CUSTOM });
  const cookie = (login.headers.getSetCookie?.() || []).map((c) => c.split(';')[0]).find((c) => c.startsWith('plinth_admin=')) || '';
  const csrf = (() => { try { return JSON.parse(login.text).csrf_token || ''; } catch { return ''; } })();
  check('the admin page signs in with the new access key (no management key is set)', login.status === 200 && cookie.length > 0 && csrf.length > 0, `HTTP ${login.status}`);
  const sessionOk = (await code(`${adminBase}/plinth/v1/admin/settings`, { origin: adminBase, cookie })).status;
  check('the session reads the managed settings', sessionOk === 200, `HTTP ${sessionOk}`);
  const noCsrf = (await code(`${adminBase}/plinth/v1/admin/settings`, { origin: adminBase, cookie }, 'POST', { secrets: { access_key: 'a-brand-new-access-key-0123456789' } })).status;
  check('without the CSRF token the admin page cannot change the key', noCsrf === 403, `HTTP ${noCsrf}`);

  const weak = await code(`${adminBase}/plinth/v1/admin/settings`, { origin: adminBase, cookie, 'x-plinth-csrf': csrf }, 'POST', { secrets: { access_key: 'short' } });
  const weakBody = (() => { try { return JSON.parse(weak.text); } catch { return {}; } })();
  check('a weak key is refused with the field named, never the value', weak.status === 400 && weakBody?.error?.params?.field === 'secrets.access_key' && !weak.text.includes('short'), `HTTP ${weak.status}`);

  const CUSTOM2 = 'admin-page-key-0123456789abcdef';
  const saved = await code(`${adminBase}/plinth/v1/admin/settings`, { origin: adminBase, cookie, 'x-plinth-csrf': csrf }, 'POST', { secrets: { access_key: CUSTOM2 } });
  const savedBody = (() => { try { return JSON.parse(saved.text); } catch { return {}; } })();
  check('the admin page saves a second custom key', saved.status === 200 && savedBody?.lan?.access_key_set === true, `HTTP ${saved.status}`);
  check('the admin answer never echoes the key', !saved.text.includes(CUSTOM2));
  const deadSession = (await code(`${adminBase}/plinth/v1/admin/settings`, { origin: adminBase, cookie })).status;
  check('every admin session ends at once (the old session is 401)', deadSession === 401, `HTTP ${deadSession}`);
  const oldAdminKey = (await http('/health', CUSTOM)).status;
  const newAdminKey = (await http('/health', CUSTOM2)).status;
  check('the admin-page key took effect at once and the old one stopped', oldAdminKey === 401 && newAdminKey === 200, `old HTTP ${oldAdminKey}, new HTTP ${newAdminKey}`);

  // No key reaches a file or the log: the proof look at the profile and the app's own console output.
  const texts = allText(profile);
  const leaks = texts.filter((f) => f.text.includes(generated) || f.text.includes(CUSTOM) || f.text.includes(CUSTOM2));
  check('no key is in settings.json, desktop-ui.json or any log in the profile', leaks.length === 0, leaks.map((f) => f.file).join(', '));
  const consoleLeaks = app.logs.filter((l) => l.includes(generated) || l.includes(CUSTOM) || l.includes(CUSTOM2));
  check('no key is in the page console', consoleLeaks.length === 0);

  // ===== 4. A real restart: the custom key survives, the old ones stay gone =====
  await app.close(true);
  await sleep(1200);
  const app2 = await launch({ ...common, port: 9342 });
  page = app2.page;
  await page.setViewportSize({ width: 1600, height: 860 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await page.waitForFunction(() => window.__plinth.S.remote?.enabled && window.__plinth.S.remote?.lan?.require_key, null, { timeout: 30000 });
  await page.waitForFunction(() => window.__plinth.S.remoteKeys?.access_key, null, { timeout: 30000 });
  await sleep(1200);
  const afterRestart = (await keys()).access_key;
  check('the custom key is the one after a restart', afterRestart === CUSTOM2, `${afterRestart?.length} characters`);
  const restartedOld = (await http('/health', generated)).status;
  const restartedNew = (await http('/health', CUSTOM2)).status;
  check('after the restart the generated key stays refused and the custom one works', restartedOld === 401 && restartedNew === 200, `old HTTP ${restartedOld}, custom HTTP ${restartedNew}`);
  const restartedTexts = allText(profile);
  const restartLeaks = restartedTexts.filter((f) => f.text.includes(CUSTOM2) || f.text.includes(CUSTOM));
  check('the custom key is still out of every profile file after the restart', restartLeaks.length === 0, restartLeaks.map((f) => f.file).join(', '));
  await go('settings');
  await page.waitForFunction(() => document.getElementById('rk-access'), null, { timeout: 15000 });
  await page.evaluate(() => document.getElementById('rk-access')?.scrollIntoView({ block: 'center' }));
  await page.waitForTimeout(600);
  await shot('04-settings-after-restart');
  const maskedRestart = await page.evaluate((k) => {
    const box = document.getElementById('rk-access');
    return { text: box?.textContent || '', visible: document.body.innerText.includes(k) };
  }, CUSTOM2);
  check('after the restart the key is masked again', !maskedRestart.text.includes(CUSTOM2) && !maskedRestart.visible);
  await app2.close();

  const failed = results.filter((r) => !r.ok);
  writeFileSync(`${work}/results.json`, JSON.stringify(results, null, 2));
  say(`${results.length - failed.length}/${results.length} checks passed`);
  writeFileSync(`${shots}/REPORT.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'} ${r.name}${r.detail ? ` -- ${r.detail}` : ''}`).join('\n') + '\n');
  if (failed.length) process.exitCode = 1;
} finally {
  cleanupCredentials();
}
