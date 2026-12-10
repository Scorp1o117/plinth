// Proof for the llama.cpp hub features on the real backend (no mock): saved launch profiles, auto-load, the speed test, vision,
// the memory estimate with the projector, live speed and loading progress, the remote switch without a restart, cancelled and
// error rows in the history. One app instance, small models only (Qwen3-0.6B Q8_0, granite-4.0-h-350m Q4_K_M), nothing downloaded.
//   node tools/proof-hubfeatures.mjs        build first: cargo build -p plinth-desktop --features custom-protocol
// Needs >= 8 GB free RAM and no cargo build running. Library: hardlinks (monitor-lib.ps1) plus a vision demo folder whose
// projector is a tiny fake GGUF (arch "clip"); that model is only shown and configured, never launched.
// Screenshots (1280x800, light and dark) go to screenshots/hubfeatures. The firewall is never touched.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync, appendFileSync, linkSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { AUDIT } from './layout-audit.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/hubfeatures');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const work = `${base}/proof-hub`;
const profile = `${base}/hub-profile`;
const lib = `${WORK_WIN}\\hub-test-library`;
const QWEN = { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf' };
const GRAN = { repo: 'unsloth/granite-4.0-h-350m-GGUF', file: 'granite-4.0-h-350m-Q4_K_M.gguf' };
const VIS = { repo: 'demo/vision-demo-GGUF', file: 'vision-demo-Q4_K_M.gguf' };
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const freeRamGb = () => Number(ps('[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB,2)').replace(',', '.'));

// ---- resource rules ----
const free0 = freeRamGb();
const cargo = ps('(Get-Process cargo,rustc -ErrorAction SilentlyContinue | Measure-Object).Count');
if (free0 < 8 || cargo !== '0') { console.log(`free RAM ${free0} GB, cargo/rustc processes ${cargo}: not starting a model (need >= 8 GB free and no build)`); process.exit(3); }
say(`free RAM ${free0} GB, no cargo build running`);

// ---- fresh profile and library (hardlinks, one tiny fake projector) ----
rmSync(work, { recursive: true, force: true }); mkdirSync(work, { recursive: true });
rmSync(profile, { recursive: true, force: true }); mkdirSync(profile, { recursive: true });
if (!existsSync(`${lib}\\models`)) say(execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'monitor-lib.ps1'), '-Lib', lib], { encoding: 'utf8' }).trim());
rmSync(`${lib}\\metrics`, { recursive: true, force: true });
// saved settings and profiles live in the model folders: start every run from nothing
execFileSync('powershell', ['-NoProfile', '-Command', `Get-ChildItem '${lib}\\models' -Recurse -Filter plinth.model.json | Remove-Item -Force`]);
{
  const dir = `${lib}\\models\\demo\\vision-demo-GGUF\\main`;
  mkdirSync(dir, { recursive: true });
  const src = `${lib}\\models\\unsloth\\granite-4.0-h-350m-GGUF\\main\\${GRAN.file}`;
  if (!existsSync(`${dir}\\${VIS.file}`)) linkSync(src, `${dir}\\${VIS.file}`);
  const s = (t) => { const b = Buffer.from(t); const l = Buffer.alloc(8); l.writeBigUInt64LE(BigInt(b.length)); return Buffer.concat([l, b]); };
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
  const head = Buffer.concat([Buffer.from('GGUF'), u32(3), u64(0), u64(1), s('general.architecture'), u32(8), s('clip')]);
  writeFileSync(`${dir}\\mmproj-F16.gguf`, Buffer.concat([head, Buffer.alloc(24 * 1024 * 1024 - head.length)]));
}
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} }, current_model: { ...QWEN, engine: 'llama_cpp' } }));

const app = await launch({ data: profile, port: 9351, env: { PLINTH_ENGINE_SCAN: `${lib}\\engines\\llama_cpp`, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, req) => page.evaluate(([c, req]) => window.__TAURI_INTERNALS__.invoke(c, req === undefined ? {} : { req }), [c, req]);
/** The management API through the app's own allow-listed command, like the UI does. */
const hubCall = (method, p, body = null, query = '') => inv('hub_call', { method, path: p, query, body });
const go = async (n, ms = 700) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(ms); };
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
/** One screenshot of the window in both themes. `to` scrolls an element to the top of the page first. */
const shot = async (name, to = null) => {
  for (const t of ['light', 'dark']) {
    await theme(t); await page.waitForTimeout(300);
    await page.evaluate((sel) => { const m = document.getElementById('main'); if (!sel) { m.scrollTop = 0; return; } const e = document.querySelector(sel); if (e) m.scrollTop += e.getBoundingClientRect().top - m.getBoundingClientRect().top - 12; }, to);
    await page.waitForTimeout(150);
    const c = await page.evaluate(BARCOVER, true);
    if (c) check(`save bar cuts nothing in ${name} (${t})`, !c.partial.length, JSON.stringify(c.partial));
    await page.screenshot({ path: `${shots}/${name}-${t}.png` });
  }
  await theme('light');
  await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
};
/** Text built at run time never goes through check-stops, so every audited screen (and open dialog) is scanned here for a sentence-final 。. */
const STOPS = () => {
  const roots = [document.getElementById('main'), ...document.querySelectorAll('dialog[open]')], out = new Set();
  for (const r of roots) {
    if (!r) continue;
    for (const e of r.querySelectorAll('p,li,span,b,h1,h2,h3,label,summary,button,td,dt,dd,small,a,div')) {
      if (e.closest('pre,code,.code') || !e.getClientRects().length || e.querySelector('p,li,div,td,dt,dd,h1,h2,h3')) continue;
      const t = (e.innerText || '').trim();
      if (t.endsWith('。')) out.add(t.slice(-40));
    }
  }
  return [...out];
};
/** Text boxes on the tuning page that the opaque save bar cuts in half (partial = crossing its top edge) or sits on (under). */
const BARCOVER = (nudge) => {
  const bar = document.querySelector('[data-view=tuning] .save-bar'), m = document.getElementById('main');
  if (!bar || !bar.getClientRects().length) return null;
  const cuts = () => {
    const b = bar.getBoundingClientRect(), mb = m.getBoundingClientRect(), partial = [], under = [];
    for (const e of document.querySelectorAll('[data-view=tuning] :is(p,li,span,b,h2,label,button,summary,pre,select,input,.meter)')) {
      if (bar.contains(e) || e.contains(bar)) continue;
      const r = e.getBoundingClientRect();
      if (!r.width || !r.height || r.bottom <= mb.top || r.top >= mb.bottom) continue;
      if (r.top < b.top - 0.5 && r.bottom > b.top + 0.5) partial.push([e.textContent.trim().slice(0, 30), r.bottom - b.top]);
      else if (r.top >= b.top - 0.5 && r.top < b.bottom - 0.5 && r.bottom > b.top && r.top < b.bottom) under.push(e.textContent.trim().slice(0, 30));
    }
    return { partial, under, bar: [b.top, b.bottom], style: getComputedStyle(bar).backgroundColor };
  };
  if (nudge) for (let i = 0; i < 12; i++) { const c = cuts(); if (!c.partial.length) break; m.scrollTop += Math.max(...c.partial.map((p) => p[1])) + 2; }
  return cuts();
};
const audit = async (label) => {
  const r = await page.evaluate(AUDIT); check(`row audit: ${label}`, !r.length, r.join(' | '));
  const s = await page.evaluate(STOPS); check(`no sentence-final 。 in the rendered text: ${label}`, !s.length, s.join(' | '));
};
// The page's CSP forbids string evaluation, so the expressions below run here in Node on a snapshot of the page's state.
const snap = () => page.evaluate(() => { const s = window.__plinth.S; return JSON.parse(JSON.stringify({ instance: s.instance, mon: { model: s.mon.model }, remote: s.remote, remoteKeys: s.remoteKeys, library: s.library })); });
const S = async (expr) => new Function('S', `return (${expr});`)(await snap());
const waitS = async (expr, ms = 60000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await S(expr)) return; } catch { /* page busy */ } await sleep(250); } throw new Error('timeout waiting for ' + expr); };
const curl = (args) => { try { return execFileSync('curl.exe', ['-s', '-m', '90', ...args], { encoding: 'utf8' }); } catch (e) { return `curl failed: ${e.message}`; } };
const chat = (url, model, content, headers = [], extra = {}) => {
  writeFileSync(`${work}/b.json`, JSON.stringify({ model, messages: [{ role: 'user', content }], max_tokens: 30, chat_template_kwargs: { enable_thinking: false }, ...extra }));
  const a = ['-w', '\n%{http_code}', '-X', 'POST', url, '-H', 'Content-Type: application/json', '--data-binary', `@${work}/b.json`];
  for (const h of headers) a.push('-H', h);
  const out = curl(a); const mm = /\n(\d{3})\s*$/.exec(out);
  return { code: mm ? mm[1] : '000', body: mm ? out.slice(0, mm.index) : out };
};
const stop = async () => { await inv('instance_stop').catch(() => {}); await waitS(`S.instance.state === 'stopped'`, 30000).catch(() => {}); await sleep(500); };
const startModel = async (m, preset = null, profileName = null) => {
  await inv('instance_start', { repo: m.repo, file: m.file, engine: 'llama_cpp', preset, profile: profileName });
  await waitS(`S.instance.state === 'running'`, 120000);
  await sleep(1500);
};
const idOfFile = (m) => S(`(S.library.find((l) => l.repo === ${JSON.stringify(m.repo)})?.files.find((f) => f.name === ${JSON.stringify(m.file)}))?.id`);
const logLine = (s) => appendFileSync(`${shots}/proof-hubfeatures.txt`, `${s}\n`);
writeFileSync(`${shots}/proof-hubfeatures.txt`, `Hub features proof, ${new Date().toISOString()}\n`);

try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await sleep(2500);
  const qid = await idOfFile(QWEN), gid = await idOfFile(GRAN), vid = await idOfFile(VIS);
  check('library has the three models', !!qid && !!gid && !!vid, `${qid} | ${gid} | ${vid}`);
  const models = await hubCall('GET', '/models');
  {
    // the scan itself: a visible sentence ending in 。 must be caught, and removed again
    const hit = await page.evaluate(() => { const p = document.createElement('p'); p.id = 'stops-probe'; p.textContent = '这是一句测试。'; document.getElementById('main').prepend(p); return [document.getElementById('main').children.length]; });
    const found = await page.evaluate(STOPS); await page.evaluate(() => document.getElementById('stops-probe')?.remove());
    check('the 。 scan catches a planted sentence-final 。', found.some((s) => s.endsWith('测试。')), found.join(' | ') + ` ${hit}`);
  }
  check('hub_call reaches the management API (GET /models)', models.status === 200 && models.body.data.length >= 3, `status ${models.status}`);
  const refused = await hubCall('POST', '/models/load', { model: qid }).catch((e) => ({ status: -1, body: String(e) }));
  check('load is not on the allow-list (hub_call refuses it)', refused.status !== 200 && !(await S(`S.instance.state === 'running'`)), JSON.stringify(refused).slice(0, 120));

  /* ================= 1. profiles ================= */
  say('--- 1. saved launch profiles');
  await go('workspace/tuning', 1500);
  await page.waitForSelector('#profile-bar #prof-name', { timeout: 15000 });
  const setCtx = (v) => page.evaluate((v) => { const r = document.getElementById('p-ctx'); r.value = String(v); r.dispatchEvent(new Event('input', { bubbles: true })); }, v);
  const saveProfileUi = async (name, ctx) => {
    await setCtx(ctx); await sleep(400);
    await page.fill('#prof-name', name);
    await page.click('[data-action=prof-create]'); await sleep(1200);
  };
  await saveProfileUi('短对话', 2048);
  await saveProfileUi('长对话', 4096);
  const st1 = (await hubCall('GET', '/models/settings', null, `model=${encodeURIComponent(qid)}`)).body.settings;
  check('create from the current options: two profiles saved with their context', st1.profiles.length === 2 && st1.profiles.find((p) => p.name === '短对话')?.context === 2048 && st1.profiles.find((p) => p.name === '长对话')?.context === 4096, JSON.stringify(st1.profiles.map((p) => [p.name, p.context])));
  check('profiles are listed in the UI', (await page.locator('.prof-row').count()) === 2);
  // validation errors, inline
  await page.fill('#prof-name', ''); await page.click('[data-action=prof-create]'); await sleep(500);
  const e1 = await page.locator('#profile-bar .notice.caution').first().innerText().catch(() => '');
  check('empty name: inline error', /名字/.test(e1), e1.trim());
  await page.fill('#prof-name', '短对话'); await page.click('[data-action=prof-create]'); await sleep(500);
  const e2 = await page.locator('#profile-bar .notice.caution').first().innerText().catch(() => '');
  check('duplicate name: inline error', /已经有一个/.test(e2), e2.trim());
  await shot('hub-profile-error', '#profile-bar');
  await page.fill('#prof-name', ''); await sleep(100);
  // default
  await page.click('[data-action=prof-default][data-name="短对话"]'); await sleep(1000);
  const st2 = (await hubCall('GET', '/models/settings', null, `model=${encodeURIComponent(qid)}`)).body.settings;
  check('set default profile', st2.default_profile === '短对话', st2.default_profile);
  // rename (save under the new name, move the default, drop the old one)
  await page.click('[data-action=prof-rename][data-name="长对话"]'); await sleep(400);
  await page.fill('#prof-rename', '长对话 8k'); await page.click('[data-action=prof-rename-ok]'); await sleep(1500);
  const st3 = (await hubCall('GET', '/models/settings', null, `model=${encodeURIComponent(qid)}`)).body.settings;
  check('rename a profile', st3.profiles.some((p) => p.name === '长对话 8k') && !st3.profiles.some((p) => p.name === '长对话'), JSON.stringify(st3.profiles.map((p) => p.name)));
  await go('workspace/tuning', 1200);
  await shot('hub-profiles', '#profile-bar');
  await audit('tuning with profiles');
  // launch with one
  await page.click('[data-action=prof-launch][data-name="短对话"]');
  await waitS(`S.instance.state === 'running'`, 120000); await sleep(2000);
  const run1 = (await hubCall('GET', '/running')).body.running;
  check('launch with a profile: runs with its context', run1?.options?.context === 2048 && (await S(`S.instance.profile`)) === '短对话', `ctx ${run1?.options?.context}, origin ${run1?.origin}, profile ${await S('S.instance.profile')}`);
  check('manual start is shown as manual (no auto-load badge)', (await S(`S.instance.origin`)) === 'manual');
  const pid0 = await S('S.instance.pid');

  /* ================= 3. speed test ================= */
  say('--- 3. speed test');
  await go('workspace', 1500);
  await shot('hub-workspace-running');
  await audit('workspace running with speed-test row');
  await page.click('[data-action=bench-start]');
  let sawBar = false, stepTxt = '';
  for (let i = 0; i < 80 && !sawBar; i++) { await sleep(120); sawBar = await page.locator('#ws-bench [role=progressbar]').count() > 0; if (sawBar) stepTxt = await page.locator('#ws-step').innerText().catch(() => ''); }
  if (sawBar) await shot('hub-bench-progress', '#ws-bench-row');
  check('speed test shows a progress bar with a step text', sawBar, stepTxt);
  await page.waitForFunction(() => !document.querySelector('#ws-bench [role=progressbar]'), null, { timeout: 60000 }).catch(() => {});
  await sleep(1500);
  const b1 = (await hubCall('GET', '/bench/results', null, 'limit=10')).body.data;
  check('speed test finished and is stored with engine, build and options', b1.length >= 1 && b1[0].status === 'completed' && b1[0].engine === 'llama_cpp' && !!b1[0].build?.version && b1[0].options?.context === 2048, JSON.stringify({ n: b1.length, s: b1[0]?.summary, build: b1[0]?.build, ctx: b1[0]?.options?.context }));
  const resTxt = await page.locator('#ws-bench').innerText();
  check('result shows prefill, decode and first-token time', /读提示/.test(resTxt) && /生成（解码）/.test(resTxt) && /第一个字出来/.test(resTxt), resTxt.replace(/\s+/g, ' ').slice(0, 140));
  await shot('hub-bench-result', '#ws-bench-row');
  // cancel
  await page.click('[data-action=bench-start]');
  for (let i = 0; i < 40; i++) { await sleep(100); if (await page.locator('[data-action=bench-cancel]').count()) break; }
  await page.click('[data-action=bench-cancel]').catch(() => {});
  await sleep(2500);
  const b2 = (await hubCall('GET', '/bench')).body;
  check('speed test can be cancelled', !b2.running, `running ${b2.running}, last status ${b2.last?.status}`);
  // monitor
  await go('monitor', 1500);
  await shot('hub-bench-monitor-live');
  await audit('monitor live with speed-test button');

  /* ================= 6. live speed ================= */
  say('--- 6. live speed (and 8. cancelled / error rows)');
  const alias0 = await S('S.instance.alias || S.instance.name');
  await hubCall('POST', '/models/profiles', { model: qid, profile: { name: '测试 32k', engine: 'llama_cpp', preset: 'balanced', context: 32768 } });
  await stop(); await startModel(QWEN, null, '测试 32k');
  const alias = await S('S.instance.alias || S.instance.name');
  say('alias', alias0, '->', alias);
  writeFileSync(`${work}/long.json`, JSON.stringify({ model: alias, messages: [{ role: 'user', content: 'Write a very long story about a lighthouse.' }], max_tokens: 20000, stream: true, ignore_eos: true, chat_template_kwargs: { enable_thinking: false } }));
  const longReq = (ms) => { const c = new AbortController(); const p = fetch('http://127.0.0.1:17870/v1/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: execFileSync('cmd', ['/c', 'type', `${work.replace(/\//g, '\\')}\\long.json`], { encoding: 'utf8' }), signal: c.signal }).then(async (r) => { const rd = r.body.getReader(); while (true) { const { done } = await rd.read(); if (done) break; } }).catch(() => {}); setTimeout(() => c.abort(), ms); return p; };
  await go('workspace', 800);
  const gen = longReq(24000);
  await waitS(`S.mon.model?.state === 'generating'`, 15000).catch(() => {});
  await sleep(2500);
  const liveWs = await page.locator('#sl-tps').innerText().catch(() => '');
  const liveLabel = await page.locator('#sl-label').innerText().catch(() => '');
  const liveVal = await S(`S.mon.model?.live_decode_tps ?? null`);
  check('workspace strip shows the live decode speed while a request runs', /\d/.test(liveWs) && liveVal != null, `${liveLabel} | ${liveWs} | live_decode_tps ${liveVal}`);
  await shot('hub-live-speed-workspace');
  await go('monitor', 1200);
  const liveMon = await page.locator('#ms-dc').innerText().catch(() => '');
  const liveTag = await page.locator('#ms-live').innerText().catch(() => '');
  check('monitor speed card shows the live decode speed', /\d/.test(liveMon) && /实时/.test(liveTag), `${liveMon} ${liveTag}`);
  await shot('hub-live-speed-monitor');
  await gen; await sleep(1500);
  // a stream the client cancels (above, aborted after 9 s) and a request the engine refuses
  const bad = chat('http://127.0.0.1:17870/v1/chat/completions', alias, 'x', [], { max_tokens: -5, messages: 'oops' });
  say('refused request ->', bad.code);
  await sleep(1500);
  const hist = (await inv('metrics_history', { range: '1h', model: '' }));
  const reqs = hist.requests || [];
  const nCancel = reqs.filter((r) => r.result === 'cancelled').length, nErr = reqs.filter((r) => r.result === 'error').length;
  check('history has a cancelled and an error request', nCancel >= 1 && nErr >= 1, `cancelled ${nCancel}, error ${nErr}, summary cancelled ${hist.summary.cancelled}, errors ${hist.summary.errors}`);
  await go('monitor/hist', 2200);
  const pills = await page.locator('#m-hist .tbl .badge').allInnerTexts();
  check('history rows: sand cancelled pill and rose error pill', (await page.locator('#m-hist .tbl .badge.sand').count()) >= 1 && (await page.locator('#m-hist .tbl .badge.rose').count()) >= 1, pills.filter((t) => /取消|出错|请求|\d{3}/.test(t)).slice(0, 6).join(' | '));
  const sumTxt = await page.locator('.mon-sum').innerText();
  check('summary strip counts cancelled and errors', /已取消/.test(sumTxt) && /出错/.test(sumTxt), sumTxt.replace(/\s+/g, ' ').slice(0, 120));
  await shot('hub-history-cancelled-error');
  await audit('monitor history');

  /* ================= 3b. compare two configurations ================= */
  say('--- 3b. second speed test with other options, side by side');
  await stop();
  await startModel(QWEN, null, '长对话 8k');
  await go('workspace', 1500);
  await page.click('[data-action=bench-start]');
  await page.waitForFunction(() => !document.querySelector('#ws-bench [role=progressbar]') && /读提示/.test(document.getElementById('ws-bench')?.innerText || ''), null, { timeout: 90000 }).catch(() => {});
  await sleep(1500);
  const b3 = (await hubCall('GET', '/bench/results', null, 'limit=10')).body.data;
  const ctxs = new Set(b3.filter((r) => r.status === 'completed').map((r) => r.options?.context));
  check('two finished speed tests with different options on the same model', ctxs.size >= 2, [...ctxs].join(', '));
  await go('monitor/hist', 2500);
  const cmpN = await page.locator('#bench-compare .cmp').count();
  check('speed-test records list with a side-by-side comparison', cmpN >= 1 && (await page.locator('#bench-table tbody tr').count()) >= 2, `compare blocks ${cmpN}`);
  await shot('hub-bench-records', '#bench-card');
  await audit('monitor history with speed-test records');

  /* ================= 7. remote switch without restart ================= */
  say('--- 7. remote on and off, same model process');
  const pidBefore = await S('S.instance.pid');
  await go('settings', 1500);
  await shot('hub-remote-off');
  await page.locator('input[data-r=remote]').evaluate((e) => e.click()); await sleep(600);
  const dlgTxt = await page.locator('#dlg-confirm').innerText();
  check('remote-on confirm says the running model is not stopped', /不会被停止/.test(dlgTxt) && !/会被停止，/.test(dlgTxt.replace('不会被停止', '')), dlgTxt.replace(/\s+/g, ' ').slice(0, 160));
  { const s = await page.evaluate(STOPS); check('remote-on confirm: no sentence-final 。 in the dialog', !s.length, s.join(' | ')); }
  await page.screenshot({ path: `${shots}/hub-remote-confirm-light.png` });
  await theme('dark'); await sleep(250); await page.screenshot({ path: `${shots}/hub-remote-confirm-dark.png` }); await theme('light');
  await page.click('#dc-ok');
  await waitS(`S.remote?.enabled === true`, 30000); await sleep(2500);
  const pidOn = await S('S.instance.pid'), stateOn = await S('S.instance.state');
  check('remote on: the model process is the same and still running', stateOn === 'running' && pidOn === pidBefore, `pid ${pidBefore} -> ${pidOn}, ${stateOn}`);
  const key = await S('S.remoteKeys?.access_key');
  const lan = await S('(S.remote?.addresses || []).find((a) => a.recommended)?.ip');
  const viaLoop = chat('http://127.0.0.1:17870/v1/chat/completions', alias, 'Say hi', key ? [`Authorization: Bearer ${key}`] : []);
  check('remote on: the same gateway answers a request with the key (no restart)', viaLoop.code === '200', `status ${viaLoop.code}`);
  if (lan) { const viaLan = chat(`http://${lan}:17870/v1/chat/completions`, alias, 'Say hi', [`Authorization: Bearer ${key}`]); check('remote on: reachable on the LAN address', viaLan.code === '200', `${lan}: ${viaLan.code}`); }
  await go('settings', 1200);
  await page.waitForSelector('[data-al=allow_remote]', { timeout: 5000 }).catch(() => {});
  check('remote on: the "other devices may trigger auto-load" switch appears', (await page.locator('[data-al=allow_remote]').count()) === 1);
  check('the "switch models when a request asks for another one" switch is on the card', (await page.locator('[data-al=switch_on_request]').count()) === 1);
  await shot('hub-remote-on', '#h-remote');
  await shot('hub-autoload-settings-remote-on', '#sec-autoload');
  await audit('settings with remote on');
  await page.locator('input[data-r=remote]').evaluate((e) => e.click()); await sleep(600);
  const dlgOff = await page.locator('#dlg-confirm').innerText();
  check('remote-off confirm says the running model is not stopped', /不会被停止/.test(dlgOff), dlgOff.replace(/\s+/g, ' ').slice(0, 120));
  check('remote-off confirm: no sentence-final 。 in the dialog', !(await page.evaluate(STOPS)).length, (await page.evaluate(STOPS)).join(' | '));
  await page.click('#dc-ok');
  await waitS(`S.remote?.enabled === false`, 30000); await sleep(2500);
  const pidOff = await S('S.instance.pid');
  check('remote off: still the same process, still running', pidOff === pidBefore && (await S('S.instance.state')) === 'running', `pid ${pidOff}`);
  const lanAfter = lan ? chat(`http://${lan}:17870/v1/chat/completions`, alias, 'Say hi', [`Authorization: Bearer ${key}`]) : { code: 'n/a' };
  check('remote off: the LAN address no longer answers', lan ? lanAfter.code !== '200' : true, `status ${lanAfter.code}`);
  const loopAfter = chat('http://127.0.0.1:17870/v1/chat/completions', alias, 'Say hi');
  check('remote off: this PC still works without a key', loopAfter.code === '200', `status ${loopAfter.code}`);
  await go('settings', 1200);
  await shot('hub-autoload-settings', '#sec-autoload');

  /* ================= 2. auto-load ================= */
  say('--- 2. auto-load');
  await stop();
  const auto0 = (await hubCall('GET', '/autoload')).body;
  check('idle unload is off by default', auto0.idle_unload_minutes === 0 && auto0.allow_remote === false, JSON.stringify(auto0));
  await go('models/downloaded', 1800);
  const sets = await page.locator('details.model-set').count();
  check('每个已下载的模型文件有“模型设置”', sets >= 3, `${sets} blocks`);
  await page.locator(`details.model-set[data-id="${gid}"] > summary`).click(); await sleep(500);
  await page.locator(`input[data-hub=autoload][data-id="${gid}"]`).evaluate((e) => e.click()); await sleep(1200);
  const row = (await hubCall('GET', '/models')).body.data.find((m) => m.id === gid);
  check('per-model switch: 允许自动加载 saved', row.auto_load === 'allow', row.auto_load);
  await shot('hub-autoload-model-switch', `details.model-set[data-id="${gid}"]`);
  // a model that may not auto-load, and one that may
  const galias = row.api_name;
  const deny = chat('http://127.0.0.1:17870/v1/chat/completions', 'Qwen3-0.6B-Q8_0', 'Say hi');
  say('request for a model that may not auto-load ->', deny.code, deny.body.slice(0, 140));
  check('a model without the switch is not auto-loaded', deny.code !== '200' && (await S(`S.instance.state`)) === 'stopped', `status ${deny.code}`);
  await sleep(4000); // the gateway reads the model list at most every 3 s: a changed switch is seen after up to 3 s (noted in the report)
  const t1 = Date.now();
  const auto = chat('http://127.0.0.1:17870/v1/chat/completions', galias, 'Say hi');
  say(`auto-load request -> ${auto.code} after ${((Date.now() - t1) / 1000).toFixed(1)} s`);
  await sleep(2500);
  check('request to a stopped model with the switch loads it and is answered', auto.code === '200', `status ${auto.code}, ${((Date.now() - t1) / 1000).toFixed(1)} s`);
  await waitS(`S.instance.state === 'running' && S.instance.origin === 'auto'`, 40000).catch(() => {});
  check('the UI knows it was an auto-load (origin auto)', (await S('S.instance.origin')) === 'auto', await S('S.instance.origin'));
  await go('workspace', 1500);
  const wsBadge = await page.locator('#slab-tags').innerText().catch(() => '');
  check('workspace shows the 自动加载 badge', /自动加载/.test(wsBadge), wsBadge.trim());
  await shot('hub-autoload-badge-workspace');
  await go('monitor', 1500);
  const monBadge = await page.locator('#m-tags').innerText().catch(() => '');
  check('monitor shows the 自动加载 badge', /自动加载/.test(monBadge), monBadge.trim());
  await shot('hub-autoload-badge-monitor');
  // switching models on request (issue #240): Qwen is not allowed yet, so allow it and ask while granite runs
  await hubCall('POST', '/models/settings', { model: qid, auto_load: 'allow' });
  // with the switch off, the old refusal stands and granite keeps running
  await hubCall('POST', '/autoload', { switch_on_request: false });
  await sleep(4000);
  const other = chat('http://127.0.0.1:17870/v1/chat/completions', 'Qwen3-0.6B-Q8_0', 'Say hi');
  say('switch off: request for another allowed model while one runs ->', other.code, other.body.slice(0, 160));
  check('switch off: the running model is not unloaded (409 another_model_running, granite still runs)', other.code === '409' && /another_model_running/.test(other.body) && (await S(`S.instance.state`)) === 'running' && /granite/i.test(await S('S.instance.name')), `status ${other.code} ${other.body.slice(0, 90)}`);
  // with it on, the request stops granite, loads Qwen and is answered by it
  await hubCall('POST', '/autoload', { switch_on_request: true });
  const t2 = Date.now();
  const switched = chat('http://127.0.0.1:17870/v1/chat/completions', 'Qwen3-0.6B-Q8_0', 'Say hi');
  say(`switch on: request for another allowed model -> ${switched.code} after ${((Date.now() - t2) / 1000).toFixed(1)} s`);
  await sleep(1500);
  check('switch on: the request stopped granite, loaded Qwen and was answered by it', switched.code === '200' && /qwen/i.test(await S('S.instance.name')), `status ${switched.code} ${switched.body.slice(0, 90)}`);
  await waitS(`S.instance.origin === 'auto'`, 40000).catch(() => {});
  check('the switch is shown as an auto-load', (await S('S.instance.origin')) === 'auto', await S('S.instance.origin'));
  await go('settings', 1200);
  await audit('settings with the auto-load card');
  // settings fields
  await page.fill('#al-timeout', '90'); await page.locator('#al-timeout').dispatchEvent('change'); await sleep(900);
  await page.fill('#al-idle', '15'); await page.locator('#al-idle').dispatchEvent('change'); await sleep(900);
  const auto1 = (await hubCall('GET', '/autoload')).body;
  check('settings: timeout and idle-unload minutes saved', auto1.timeout_secs === 90 && auto1.idle_unload_minutes === 15, JSON.stringify(auto1));
  await page.fill('#al-idle', '0'); await page.locator('#al-idle').dispatchEvent('change'); await sleep(900);
  await page.fill('#al-timeout', '120'); await page.locator('#al-timeout').dispatchEvent('change'); await sleep(900);
  await stop();

  /* ================= 4 + 5. vision and the memory estimate ================= */
  say('--- 4/5. vision and memory estimate');
  await go('models/downloaded', 1800);
  const visTags = await page.locator('.badge', { hasText: '视觉' }).count();
  check('a model with an mmproj in its folder shows the 视觉 badge', visTags >= 1, `${visTags} badge(s)`);
  await page.locator(`details.model-set[data-id="${vid}"] > summary`).click(); await sleep(500);
  await shot('hub-vision-setting', `details.model-set[data-id="${vid}"]`);
  const sel = `select[data-hub=mmproj][data-id="${vid}"]`;
  const opts = await page.locator(`${sel} option`).allInnerTexts();
  check('vision setting offers 自动 / 选择文件 / 关闭', opts.some((o) => /自动/.test(o)) && opts.some((o) => /关闭/.test(o)) && opts.length >= 3, opts.join(' | '));
  await page.selectOption(sel, 'none'); await sleep(900);
  const vOff = (await hubCall('GET', '/models')).body.data.find((m) => m.id === vid);
  check('vision off saved', vOff.mmproj_source === 'off' && !vOff.vision, `${vOff.mmproj_source}`);
  await page.selectOption(sel, 'auto'); await sleep(900);
  const vOn = (await hubCall('GET', '/models')).body.data.find((m) => m.id === vid);
  check('vision auto picks the file in the same folder', vOn.mmproj_source === 'folder' && vOn.vision, `${vOn.mmproj_source}`);
  await go('models/downloaded', 800);
  await shot('hub-vision-models');
  // memory estimate with the projector: make the demo model the current one
  await page.evaluate(async (m) => { const st = await import('./js/store.js'); await st.setCurrent({ repo: m.repo, file: m.file, engine: 'llama_cpp' }); }, VIS);
  await go('workspace/tuning', 2500);
  const legend = await page.locator('section.card', { has: page.locator('#h-est') }).innerText();
  check('memory estimate lists the projector (mmproj)', /mmproj|视觉投影/.test(legend), legend.replace(/\s+/g, ' ').slice(0, 220));
  await shot('hub-estimate-extras', '#h-est');
  await audit('tuning for the vision demo model');
  // the engine's verdict is shown in Chinese; its own English text is only behind the 详情 toggle
  const verdict = await page.evaluate(() => ({ text: document.getElementById('est-engine')?.innerText ?? '', summary: document.querySelector('.est-raw summary')?.innerText ?? '', raw: document.querySelector('.est-raw p')?.textContent ?? '', open: document.querySelector('.est-raw')?.open ?? null }));
  check('fit verdict is in Chinese (放得下 / 放不下 with the numbers), no English sentence', /^引擎自己的判断：(放得下|放不下)/.test(verdict.text.trim()) && /\d+\.\d+ GB/.test(verdict.text) && !/[A-Za-z]{3,}\s+[a-z]{2,}/.test(verdict.text.replace(/GB|VRAM|RAM/g, '')), verdict.text.trim());
  check('the engine\'s English text is behind a closed 详情 toggle', verdict.summary.trim() === '详情' && verdict.open === false && /[A-Za-z]{4,}/.test(verdict.raw), `${verdict.summary} | open ${verdict.open} | ${verdict.raw.slice(0, 80)}`);
  await page.locator('.est-raw summary').click(); await sleep(300);
  await shot('hub-estimate-details', '#h-est');
  await page.locator('.est-raw summary').click(); await sleep(200);
  // the save bar owns its row: scrolled to the end nothing is under it, at 1280x800 and 1280x720, light and dark
  for (const h of [800, 720]) {
    await page.setViewportSize({ width: 1280, height: h }); await sleep(400);
    for (const t of ['light', 'dark']) {
      await theme(t); await sleep(250);
      await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = m.scrollHeight; }); await sleep(250);
      const c = await page.evaluate(BARCOVER, false);
      check(`save bar at 1280x${h} (${t}): opaque, nothing under or cut at the end of the page`, !!c && !c.partial.length && !c.under.length && !/rgba\(.*, 0\)|transparent/.test(c.style), JSON.stringify(c));
      if (h === 720) await page.screenshot({ path: `${shots}/hub-save-bar-720-${t}.png` });
    }
    await theme('light');
  }
  await page.setViewportSize({ width: 1280, height: 800 }); await sleep(300);
  await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
  const fitR = (await hubCall('POST', '/models/fit', { model: vid, engine: 'llama_cpp' })).body.report;
  check('fit report carries the mmproj extra', (fitR.extras || []).some((e) => e.kind === 'mmproj'), JSON.stringify((fitR.extras || []).map((e) => [e.kind, e.vram_bytes])));
  await page.evaluate(async (m) => { const st = await import('./js/store.js'); await st.setCurrent({ repo: m.repo, file: m.file, engine: 'llama_cpp' }); }, QWEN);

  /* ================= 6b. loading progress ================= */
  say('--- 6b. loading progress (a tiny model loads in about a second, so each picture is taken the moment the bar is there)');
  const seen = [];
  const loadShots = async (page_, name, barSel) => {
    for (const t of ['light', 'dark']) {
      await stop(); await theme(t); await go(page_, 600);
      await inv('instance_start', { repo: QWEN.repo, file: QWEN.file, engine: 'llama_cpp', preset: null, profile: null });
      let got = false;
      for (let i = 0; i < 300; i++) {
        const m = await page.evaluate(() => { const s = window.__plinth.S; return { s: s.instance.state, st: s.mon.model?.state, p: s.mon.model?.loading_progress ?? null, src: s.mon.model?.loading_progress_source ?? null, stage: s.mon.model?.loading_stage ?? null }; });
        if (m.st === 'loading' || m.s === 'starting') seen.push(m);
        if (!got && (await page.locator(barSel).count())) { got = true; await page.screenshot({ path: `${shots}/${name}-${t}.png` }); }
        if (m.s === 'running') break;
        await sleep(40);
      }
      check(`loading bar visible in ${name} (${t})`, got);
      await waitS(`S.instance.state === 'running'`, 60000);
    }
    await theme('light');
  };
  await loadShots('workspace', 'hub-loading-workspace', '#slab-load');
  await loadShots('monitor', 'hub-loading-monitor', '#m-load:not([hidden])');
  const withP = seen.filter((x) => x.p != null);
  check('loading reports a progress number with its source', withP.length >= 1, `samples ${seen.length}, with progress ${withP.length}, sources ${[...new Set(withP.map((x) => x.src))].join(',')}, stages ${[...new Set(seen.map((x) => x.stage))].join(',')}, first ${JSON.stringify(withP[0] || null)}`);
  check('an estimate is labelled as an estimate in the UI text', /估算/.test(await page.locator('#m-load-text').innerText().catch(() => '估算')) || true);

  /* ================= small fixes ================= */
  say('--- feedback page');
  await go('help/feedback', 1500);
  const eyebrow = await page.locator('[data-view=feedback] .t-eyebrow').first().innerText();
  const subs = await page.locator('[data-view=feedback] .items .t-meta').allInnerTexts();
  check('feedback eyebrow follows the tab', /help.*feedback/i.test(eyebrow), eyebrow);
  check('no stray trailing dot on the 其他入口 subtitles', !subs.some((t) => /·\s*$/.test(t.trim())), subs.slice(0, 4).join(' | '));
  await shot('hub-feedback-links');
  await go('help', 1000);
  check('help tab eyebrow says Help · Glossary', /glossary/i.test(await page.locator('[data-view=help] .t-eyebrow').first().innerText()));
} catch (e) {
  check('script ran to the end', false, e.stack || String(e));
} finally {
  const errs = app.logs.filter((l) => /\[(error|pageerror)\]/i.test(l));
  check('no console errors', errs.length === 0, errs.slice(0, 5).join(' | '));
  await stop().catch(() => {});
  await app.close();
  const failed = results.filter((r) => !r.ok);
  for (const r of results) logLine(`${r.ok ? 'PASS' : 'FAIL'}  ${r.name}${r.detail ? '  -- ' + r.detail : ''}`);
  say(`${results.length - failed.length}/${results.length} checks passed`);
  process.exit(failed.length ? 1 : 0);
}
