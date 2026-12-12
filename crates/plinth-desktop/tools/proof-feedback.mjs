// Feedback, diagnostics and the secret-handling checks against a FAKE GitHub on this machine (nothing is starred or
// filed on the real GitHub; the browser is replaced by PLINTH_OPEN_LOG, so addresses are only written to a file).
// Usage: node tools/proof-feedback.mjs      (needs a debug build: cargo build -p plinth-desktop --features custom-protocol)
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/feedback');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const data = `${base}/proof-feedback-profile`;
const openLog = `${base}/proof-feedback-open.log`;
const ghLog = `${base}/proof-feedback-github.log`;
const PORT = 8124;
const CRED = 'Plinth/test-proof';
const SECRET_HF = 'hf_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
const SECRET_GH = 'ghp_0123456789abcdefghijklmnopqrstuvwxyz';
const SECRET_PW = 'p4ssw0rd-very-secret';
const USER = process.env.USERNAME || 'user';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const ps = (c) => { try { return execFileSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8' }).trim(); } catch (e) { return String(e.stdout || ''); } };
// the GitHub token entry itself (the settings secrets of this profile live under `${CRED}/secret/...`)
const credExists = () => /target=Plinth\/test-proof\s*$/im.test(ps(`cmdkey /list`));
const dropSecrets = () => ['hf_token', 'remote_access_key', 'remote_management_key'].forEach((n) => ps(`cmdkey /delete:${CRED}/secret/${n}`));

for (const f of [openLog, ghLog]) rmSync(f, { force: true });
rmSync(data, { recursive: true, force: true });
ps(`cmdkey /delete:${CRED}`);
const gh = spawn('node', [path.join(here, 'update-test/fake-github.mjs'), ghLog, String(PORT), '2'], { stdio: 'ignore' });
await sleep(700);

const app = await launch({ data, port: 9241, env: { PLINTH_OPEN_LOG: openLog, PLINTH_CRED_TARGET: CRED, PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const opened = () => (existsSync(openLog) ? readFileSync(openLog, 'utf8').trim().split('\n').filter(Boolean) : []);
const go = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(900); };
try {
  await page.waitForTimeout(3500);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.reload();
  await page.waitForTimeout(1500);

  // ---- the repository this build is configured with (release-config.env): Scorp1o117/plinth, no sign-in
  let info = await inv('feedback_info');
  check('default build: the repository is Scorp1o117/plinth, and there is no GitHub sign-in', info.repo === 'Scorp1o117/plinth' && info.repo_published === true && info.can_sign_in === false, JSON.stringify({ repo: info.repo, repo_published: info.repo_published, can_sign_in: info.can_sign_in }));
  check('default build: the links point at that repository, the model-discussion link still works', info.links.repo === 'https://github.com/Scorp1o117/plinth' && info.links.issues === 'https://github.com/Scorp1o117/plinth/issues' && info.links.discussions === 'https://github.com/Scorp1o117/plinth/discussions' && info.links.bug.startsWith('https://github.com/Scorp1o117/plinth/issues/new') && info.links.hf_discussions.startsWith('https://huggingface.co/'), JSON.stringify(info.links));
  await go('#/help/feedback');
  check('the Help page does not say the repository is unpublished', (await page.locator('[data-role=not-published]').count()) === 0);
  await go('#/settings');
  await page.click('.preferences-nav [data-group=project]');
  await page.waitForSelector('#h-star');
  check('without a sign-in the Star card shows one Star button, no sign-in badge and no second "repository page only" button', (await page.locator('[data-action=fb-star]').count()) === 1 && (await page.locator('[data-action=fb-star-page]').count()) === 0 && (await page.locator('#h-star + .badge').count()) === 0);
  await page.screenshot({ path: `${shots}/feedback-default.png` });
  const opens00 = opened().length;
  const r0 = await inv('github_star', { req: {} });
  check('Star in the default build only opens the repository page', r0.action === 'opened_repo' && opened().length === opens00 + 1 && opened().at(-1) === 'https://github.com/Scorp1o117/plinth', JSON.stringify(r0));

  // ---- a repository set in Settings (a fork or a test server) takes the place of the built-in one
  await inv('settings_set', { req: { patch: { feedback_repo: 'test-owner/test-repo' } } });
  info = await inv('feedback_info');
  check('a repository in Settings takes the place of the built-in one', info.repo === 'test-owner/test-repo' && info.repo_published === true, info.repo);
  check('links: bug and feature templates, discussions, HF discussion page', info.links.bug.endsWith('/issues/new?template=bug.yml') && info.links.feature.endsWith('template=feature.yml') && info.links.discussions.endsWith('/discussions') && info.links.hf_discussions.startsWith('https://huggingface.co/') && info.links.hf_discussions.endsWith('/discussions'), JSON.stringify(info.links));
  await go('#/help/feedback');
  await page.screenshot({ path: `${shots}/feedback-page.png` });

  // ---- Star without sign-in: opens the repository page
  let r = await inv('github_star', { req: {} });
  check('Star without sign-in opens the repository page', r.action === 'opened_repo' && opened().at(-1) === 'https://github.com/test-owner/test-repo', JSON.stringify(r));

  // ---- bad addresses for the sign-in are refused
  let refused = '';
  try { await inv('settings_set', { req: { patch: { github_api_base: 'http://evil.example.com' } } }); } catch (e) { refused = String(e); }
  check('a plain-http non-local GitHub address is refused (the token goes there)', refused.includes('settings_bad_github_url'), refused);

  // ---- device flow against the fake GitHub
  await inv('settings_set', { req: { patch: { github_client_id: 'test-client-id', github_api_base: `http://127.0.0.1:${PORT}`, github_login_base: `http://127.0.0.1:${PORT}` } } });
  await page.evaluate(() => { window.__gh = []; window.__TAURI_INTERNALS__.invoke('plugin:event|listen', { event: 'github://state', target: { kind: 'Any' }, handler: window.__TAURI_INTERNALS__.transformCallback((e) => window.__gh.push(e.payload)) }); });
  r = await inv('github_star', { req: {} });
  check('Star with a client id starts the device flow and shows the code', r.action === 'signin' && r.device?.user_code === 'WDJB-MJHT', JSON.stringify(r.device));
  await go('#/help/feedback');
  await page.waitForTimeout(600);
  await page.screenshot({ path: `${shots}/device-code.png` });
  check('the browser was sent to the verification page (not a real star yet)', opened().some((u) => u.startsWith(`http://127.0.0.1:${PORT}/login/device`)), opened().at(-1));
  for (let i = 0; i < 20; i++) { const ev = await page.evaluate(() => window.__gh.map((x) => x.state)); if (ev.includes('starred')) break; await sleep(1000); }
  const states = await page.evaluate(() => window.__gh.map((x) => x.state));
  check('device flow: pending → signed_in → starred', ['pending', 'signed_in', 'starred'].every((s) => states.includes(s)), states.join(' → '));
  check('the token is in Windows Credential Manager', credExists());
  const ghText = existsSync(ghLog) ? readFileSync(ghLog, 'utf8') : '';
  check('the star went to the (fake) GitHub API with the token', /PUT \/user\/starred\/test-owner\/test-repo .*token=gho_/.test(ghText));
  await go('#/help/feedback');
  await page.screenshot({ path: `${shots}/signed-in.png` });

  // ---- issue prefill: short
  await inv('settings_set', { req: { patch: { github_login_base: 'https://github.com' } } });
  let v = await inv('issue_prefill', { req: { what: 'Download failed', why: `HTTP 500 token ${SECRET_GH}`, step: '下载' } });
  const u = new URL(v.url);
  check('issue URL: bug template, title, version, hardware, step and logs are filled', u.pathname === '/test-owner/test-repo/issues/new' && u.searchParams.get('template') === 'bug.yml' && u.searchParams.get('title').startsWith('[Bug] Download failed') && u.searchParams.get('version') && u.searchParams.get('hardware') && u.searchParams.get('step').includes('下载') && u.searchParams.has('logs'), `${v.length} chars, ${v.log_lines_included} log lines`);
  check('issue URL carries no secret', !v.url.includes(SECRET_GH) && !decodeURIComponent(v.url).includes(SECRET_GH));
  check('short issue: no need for the diagnostics zip', v.attach_diagnostics === false);

  // ---- issue prefill: long logs (many failed update checks with a long address)
  await inv('settings_set', { req: { patch: { update_mode: 'remind', update_endpoint: `http://127.0.0.1:9/${'x'.repeat(350)}/latest.json?token=${SECRET_HF}&user=C:\\Users\\${USER}\\secret` } } });
  for (let i = 0; i < 24; i++) { try { await inv('update_check', { req: { manual: true } }); } catch { /* expected: nothing listens on port 9 */ } }
  v = await inv('issue_prefill', { req: { what: 'Everything fails', why: 'long log test', step: '更新' } });
  check('long logs: the URL is cut to the limit and the diagnostics zip is asked for', v.attach_diagnostics === true && v.length <= v.limit && v.log_lines_included < v.log_lines_total, `${v.length}/${v.limit} chars, ${v.log_lines_included}/${v.log_lines_total} lines`);
  writeFileSync(`${shots}/issue-long.txt`, JSON.stringify({ length: v.length, limit: v.limit, included: v.log_lines_included, total: v.log_lines_total, attach_diagnostics: v.attach_diagnostics, title: v.title, step: v.step, hardware: v.hardware }, null, 2));
  const lines = v.logs_text.split('\n').filter((l) => !l.startsWith('('));
  check('the issue carries only warnings and errors, at most 20 lines, as the preview shows them', lines.length > 0 && lines.length <= 20 && lines.every((l) => / \[(warn|error)\] /.test(l)) && decodeURIComponent(v.url).includes(lines.at(-1)), `${lines.length} lines; ${lines.at(-1)?.slice(0, 100)}`);
  const off = await inv('issue_prefill', { req: { what: 'no logs', why: '', step: 'x', include_logs: false } });
  check('with the log option off the issue has no log lines', off.log_lines_total === 0 && off.logs_text === '' && new URL(off.url).searchParams.get('logs') === '', `${off.log_lines_total} lines`);
  // The browser opens only after the preview: no preview id, a wrong id, and a used id open nothing.
  const opens0 = opened().length;
  const req0 = { what: 'Everything fails', why: 'long log test', step: '更新' };
  const noId = await inv('issue_open', { req: req0 });
  const wrong = await inv('issue_open', { req: { ...req0, preview_id: 'not-a-preview' } });
  check('issue_open without a shown preview opens nothing and returns a new preview', noId.opened === false && !!noId.preview_id && wrong.opened === false && opened().length === opens0, `${noId.opened}/${wrong.opened}`);
  v = await inv('issue_prefill', { req: req0 });
  check('prefill only builds the address: nothing is opened', v.opened === false && !!v.preview_id && opened().length === opens0);
  const o = await inv('issue_open', { req: { ...req0, preview_id: v.preview_id } });
  check('issue_open with the shown preview opens exactly that address', o.opened === true && o.url === v.url && opened().length === opens0 + 1 && opened().at(-1) === v.url && opened().at(-1).startsWith('https://github.com/test-owner/test-repo/issues/new?template=bug.yml'), opened().at(-1)?.slice(0, 110));
  const twice = await inv('issue_open', { req: { ...req0, preview_id: v.preview_id } });
  check('the same preview does not open a second time', twice.opened === false && opened().length === opens0 + 1);
  const redacted = !decodeURIComponent(v.url).includes(SECRET_HF) && !decodeURIComponent(v.url).toLowerCase().includes(`\\users\\${USER.toLowerCase()}`);
  check('issue URL: token and user-name path are redacted', redacted);

  // ---- diagnostics zip
  await inv('settings_set', { req: { patch: { token: SECRET_HF, proxy: `http://proxyuser:${SECRET_PW}@127.0.0.1:9` } } });
  const dz = await inv('diagnostics_export');
  check('diagnostics zip written', existsSync(dz.path), `${dz.path} (${dz.files?.join(', ')})`);
  const dir = `${base}/proof-feedback-unzipped`;
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  execFileSync('tar', ['-xf', dz.path, '-C', dir]);
  const all = [];
  const walk = (d) => { for (const f of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, f.name); f.isDirectory() ? walk(p) : all.push(p); } };
  walk(dir);
  const blob = all.map((f) => readFileSync(f, 'utf8')).join('\n');
  const names = all.map((f) => path.relative(dir, f));
  check('zip holds logs, settings and a hardware summary', names.some((n) => /log/i.test(n)) && names.some((n) => /settings/i.test(n)) && names.some((n) => /hardware|summary/i.test(n)), names.join(', '));
  for (const [label, s] of [['Hugging Face token', SECRET_HF], ['proxy password', SECRET_PW], ['GitHub token (test)', 'gho_FAKE_TEST_TOKEN_0000'], ['GitHub token (pasted)', SECRET_GH]]) check(`zip does not contain the ${label}`, !blob.includes(s));
  check(`zip does not contain the Windows user name "${USER}" in paths`, !new RegExp(`users[\\\\/]+${USER}`, 'i').test(blob) && !blob.includes(`\\\\${USER}\\\\`), (blob.match(new RegExp(`.{20}${USER}.{20}`, 'i')) || [''])[0]);
  check('zip shows that redaction happened', blob.includes('<redacted>'));
  const ui = readFileSync(`${data}/desktop-ui.json`, 'utf8');
  check('the sign-in token is not in desktop-ui.json or settings.json', !ui.includes('gho_') && !readFileSync(`${data}/settings.json`, 'utf8').includes('gho_'));
  const logsText = (await inv('logs_tail', { req: { n: 2000 } })).map((l) => l.text).join('\n');
  check('the sign-in token and the device code are not in the app log', !logsText.includes('gho_') && !logsText.includes('WDJB-MJHT') && !logsText.includes('DEV-CODE'));

  // ---- error state with the report button
  try { await inv('instance_start', { req: { repo: 'local/none', file: 'missing.gguf', engine: 'llama_cpp', preset: null } }); } catch { /* shown as a state */ }
  await go('#/workspace');
  await page.waitForTimeout(1500);
  const btn = await page.locator('[data-action="report-issue"]').count();
  check('an error state shows the "report this problem" button', btn > 0, `${btn} button(s)`);
  await page.screenshot({ path: `${shots}/error-report-button.png` });
  // the button shows the text first; the browser opens only on OK
  const opensUi = opened().length;
  await page.locator('[data-action="report-issue"]').first().click();
  await page.waitForSelector('#dlg-confirm[open] #issue-confirm', { timeout: 8000 }).catch(() => {});
  const dlgText = (await page.locator('#dlg-confirm').textContent().catch(() => '')) || '';
  check('Report this problem shows the title, version, hardware, step and logs first, and opens nothing', (await page.locator('#issue-confirm').count()) === 1 && /Bug/.test(dlgText) && (await page.locator('#issue-confirm-logs').count()) === 1 && opened().length === opensUi, dlgText.replace(/\s+/g, ' ').slice(0, 140));
  await page.screenshot({ path: `${shots}/issue-preview-dialog.png` });
  await page.click('#dc-cancel');
  await page.waitForTimeout(500);
  check('Cancel in the preview opens nothing', opened().length === opensUi);
  await page.locator('[data-action="report-issue"]').first().click();
  await page.waitForSelector('#dlg-confirm[open] #issue-confirm', { timeout: 8000 }).catch(() => {});
  await page.click('#dc-ok');
  await page.waitForTimeout(1200);
  check('OK in the preview opens the issue page once', opened().length === opensUi + 1 && opened().at(-1).startsWith('https://github.com/test-owner/test-repo/issues/new?template=bug.yml'), opened().at(-1)?.slice(0, 90));

  // ---- sign out
  await inv('github_signout');
  check('sign-out removes the token from Credential Manager', !credExists());
} finally {
  await app.close(true);
  gh.kill();
  ps(`cmdkey /delete:${CRED}`);
  dropSecrets();
}
writeFileSync(`${shots}/feedback-proof.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + '\n\nfake GitHub log:\n' + (existsSync(ghLog) ? readFileSync(ghLog, 'utf8') : '') + '\naddresses the browser would have opened:\n' + opened().map((x) => x.slice(0, 160)).join('\n') + '\n');
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);


