// Proof for the monitor page and remote access, on the real backend with a small model (granite-4.0-h-350m, Qwen3-0.6B).
//   node tools/proof-monitor.mjs [granite|qwen]      build first: cargo build -p plinth-desktop --features custom-protocol
// Uses ONE app instance. Builds the throw-away library `monitor-test-library` out of hardlinks (monitor-lib.ps1) if it is missing.
// Never changes the firewall: the "放行这个端口" button is only followed up to its confirm dialog, then cancelled.
// Env: PLINTH_PLAYWRIGHT_FROM (any file next to a node_modules with playwright-core), PLINTH_PROOF_DIR (default <workspace>/tmp).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/monitor');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const work = `${base}/proof-monitor`;
const profile = `${base}/mon-profile`;
const lib = `${WORK_WIN}\\monitor-test-library`;
const csvPath = `${work}/export.csv`;
const pick = (process.argv[2] || 'qwen').toLowerCase();
const MODEL = pick === 'granite'
  ? { repo: 'unsloth/granite-4.0-h-350m-GGUF', file: 'granite-4.0-h-350m-Q4_K_M.gguf' }
  : { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf' };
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
say(`free RAM ${free0} GB, no cargo build running, model ${MODEL.file}`);

// ---- fresh profile and library ----
rmSync(work, { recursive: true, force: true }); mkdirSync(work, { recursive: true });
rmSync(profile, { recursive: true, force: true }); mkdirSync(profile, { recursive: true });
if (!existsSync(`${lib}\\models`)) say(execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'monitor-lib.ps1'), '-Lib', lib], { encoding: 'utf8' }).trim());
rmSync(`${lib}\\metrics`, { recursive: true, force: true });
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} }, current_model: { ...MODEL, engine: 'llama_cpp' } }));

const app = await launch({ data: profile, port: 9331, env: { PLINTH_ENGINE_SCAN: `${lib}\\engines\\llama_cpp`, PLINTH_EXPORT_PATH: csvPath, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, a) => page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [c, a]);
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(500); };
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const shot = async (name, opts = {}) => {
  for (const t of ['light', 'dark']) { await theme(t); await page.waitForTimeout(350); await page.screenshot({ path: `${shots}/${name}-${t}.png`, ...opts }); }
  await theme('light');
};
const state = () => page.evaluate(() => window.__plinth.S.mon.model?.state);
const curl = (args) => { try { return execFileSync('curl.exe', ['-s', '-m', '60', ...args], { encoding: 'utf8' }); } catch (e) { return `curl failed: ${e.message}`; } };
const code = (url, headers = [], method = 'GET', body = null) => {
  const a = ['-o', 'NUL', '-w', '%{http_code}', '-X', method, url]; for (const h of headers) a.push('-H', h);
  if (body) { writeFileSync(`${work}/body.json`, body); a.push('-H', 'Content-Type: application/json', '--data-binary', `@${work}/body.json`); }
  return curl(a).trim();
};
const cpuScript = "$p = Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'plinth-desktop.exe','msedgewebview2.exe' -and ($_.Name -eq 'plinth-desktop.exe' -or $_.CommandLine -like '*mon-profile*') }; $s = 0; foreach ($x in $p) { $q = Get-Process -Id $x.ProcessId -ErrorAction SilentlyContinue; if ($q) { $s += $q.TotalProcessorTime.TotalSeconds } }; @{ cpu = $s; n = @($p).Count } | ConvertTo-Json -Compress";
const cpuNow = () => JSON.parse(ps(cpuScript));
const cpuOver = async (ms) => { const a = cpuNow(), t = Date.now(); await sleep(ms); const b = cpuNow(); const secs = (Date.now() - t) / 1000; return { pct: ((b.cpu - a.cpu) / secs) * 100, n: b.n, secs }; };
const winState = (what) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'winstate.ps1'), '-Action', what], { encoding: 'utf8' }).trim();
const chatBody = (content, extra = {}) => JSON.stringify({ model: 'x', messages: [{ role: 'user', content }], max_tokens: 40, chat_template_kwargs: { enable_thinking: false }, ...extra });

try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await page.waitForTimeout(2500);

  // ===== 1. monitor page with no model (idle) =====
  await go('monitor'); await page.waitForTimeout(2500);
  await shot('01-monitor-live-idle');
  const idleSnap = await inv('metrics_snapshot');
  check('metrics available with no model (host built at start because a library is set)', idleSnap.available === true && idleSnap.model.state === 'idle', `state=${idleSnap.model.state} gpu=${idleSnap.sample?.gpus?.[0]?.name}`);
  check('15-minute series has samples', idleSnap.series.ts.length >= 1, `${idleSnap.series.ts.length} samples`);
  await go('monitor/hist'); await page.waitForTimeout(1200);
  await shot('01b-monitor-history-empty');
  check('empty history says so in plain words', (await page.evaluate(() => document.querySelector('#m-hist .empty')?.innerText || '')).includes('没有请求'), await page.evaluate(() => document.querySelector('#m-hist .empty')?.innerText.replace(/\s+/g, ' ')));
  await go('monitor/live');
  await go('workspace'); await shot('02-workspace-idle');

  // ===== 2. start the small model =====
  say('starting', MODEL.file);
  await page.evaluate((m) => window.__TAURI_INTERNALS__.invoke('instance_start', { req: { repo: m.repo, file: m.file, engine: 'llama_cpp', preset: null } }), MODEL);
  await page.waitForFunction(() => window.__plinth.S.instance.state === 'running', null, { timeout: 120000 });
  await page.waitForTimeout(2500);
  const alias = await page.evaluate(() => window.__plinth.S.instance.name);
  say('running as', alias, 'free RAM', freeRamGb());
  await go('monitor'); await page.waitForTimeout(1500);
  await shot('03-monitor-live-ready');
  check('model state pill reads ready', (await state()) === 'ready', `state=${await state()}`);
  await go('workspace'); await page.waitForTimeout(800);
  await shot('04-slab-strip-ready');
  const href = await page.evaluate(() => document.getElementById('slab-live')?.getAttribute('href'));
  check('slab strip is a link to the monitor page', href === '#/monitor', `href=${href}`);

  // ===== 3. chats =====
  // 3a. a few plain requests from outside (loopback, no key yet)
  for (const q of ['Say hello in five words.', 'Name three colours.', 'What is 12 times 12? Answer with the number only.']) {
    writeFileSync(`${work}/b.json`, chatBody(q));
    const r = curl(['-X', 'POST', 'http://127.0.0.1:17870/v1/chat/completions', '-H', 'Content-Type: application/json', '--data-binary', `@${work}/b.json`]);
    say('curl:', r.replace(/\s+/g, ' ').slice(0, 160));
  }
  // 3b. a long streamed one (cannot end early) to catch the generating state, then abort it (a client-abort row)
  const longBody = JSON.stringify({ model: alias, stream: true, max_tokens: 3000, ignore_eos: true, temperature: 0.8, messages: [{ role: 'user', content: 'Write a very long story about a dragon who learns to cook.' }], chat_template_kwargs: { enable_thinking: false } });
  const ac = new AbortController();
  const bg = fetch('http://127.0.0.1:17870/v1/chat/completions', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: longBody, signal: ac.signal })
    .then(async (r) => { for await (const _ of r.body) { /* drain */ } }).catch(() => {});
  await go('workspace');
  let gen = false;
  try { await page.waitForFunction(() => window.__plinth.S.mon.model?.state === 'generating', null, { timeout: 15000 }); gen = true; } catch { /* too fast */ }
  check('state pill reaches "generating" during a long request', gen);
  if (gen) {
    await page.waitForTimeout(1200);
    await shot('05-slab-strip-generating');
    check('slab strip shows VRAM and speed while generating', await page.evaluate(() => /GB/.test(document.getElementById('sl-vram')?.textContent || '')), await page.evaluate(() => document.getElementById('slab-live')?.innerText.replace(/\s+/g, ' ')));
    const pill = await page.evaluate(() => document.getElementById('status-text').textContent + document.getElementById('status-live').textContent);
    check('top status pill carries VRAM and speed while generating', /显存/.test(pill), pill);
    await shot('05b-status-pill-generating', { clip: { x: 0, y: 0, width: 1280, height: 70 } });
    await go('monitor'); await page.waitForTimeout(900);
    await shot('06-monitor-live-generating');
  }
  ac.abort(); await bg; await page.waitForTimeout(2500);
  // 3c. two chats typed into the app's own chat page
  await go('chat'); await page.waitForTimeout(600);
  let want = 0;
  for (const q of ['Reply with the single word: pong', 'Name one planet.']) {
    want += 2;
    await page.fill('#chat-in', q); await page.click('#chat-send');
    await page.waitForFunction((n) => !window.__plinth.S.chat.busy && window.__plinth.S.chat.messages.length >= n, want, { timeout: 90000 }).catch(() => {});
    await page.waitForTimeout(1500);
  }
  await shot('07-chat');

  // ===== 4. live numbers and history =====
  await go('monitor'); await page.waitForTimeout(2500);
  await shot('08-monitor-live-after');
  const snap = await inv('metrics_snapshot');
  check('speed numbers present after chats', snap.model.last_speed?.decode_tps != null && snap.model.avg_speed?.decode_tps != null, `last decode ${snap.model.last_speed?.decode_tps?.toFixed?.(1)} avg ${snap.model.avg_speed?.decode_tps?.toFixed?.(1)} tok/s`);
  check('context shown', snap.model.ctx_max != null, `ctx ${snap.model.ctx_used}/${snap.model.ctx_max} (${snap.model.ctx_source})`);
  await go('monitor/hist'); await page.waitForTimeout(1500);
  await shot('09-monitor-history');
  const hist = await inv('metrics_history', { req: { range: '1h', model: null } });
  check('history has the requests', hist.requests.length >= 5, `${hist.requests.length} rows, summary ${JSON.stringify(hist.summary)}`);
  check('the aborted request is recorded as a client abort', hist.requests.some((r) => r.client_aborted), `${hist.requests.filter((r) => r.client_aborted).length} aborted`);
  const rows = await page.evaluate(() => document.querySelectorAll('.tbl tbody tr').length);
  check('table rows match history', rows === hist.requests.length, `${rows} rows`);
  await page.click('input[name=mon_range][value="1h"]', { force: true }); await page.waitForTimeout(900);
  await shot('10-monitor-history-1h');
  check('1 h filter keeps the rows', (await page.evaluate(() => document.querySelectorAll('.tbl tbody tr').length)) === hist.requests.length);
  const h30 = await inv('metrics_history', { req: { range: '30d', model: 'no-such-model' } });
  check('model filter with no match returns no rows', h30.requests.length === 0);
  await page.selectOption('#m-model', hist.models[0]); await page.waitForTimeout(900);
  check('model filter shows only that model', (await page.evaluate(() => document.querySelectorAll('.tbl tbody tr').length)) === hist.requests.filter((r) => r.model === hist.models[0]).length, hist.models[0]);
  // CSV
  await page.click('[data-action="mon-export"]'); await page.waitForTimeout(1500);
  const csv = existsSync(csvPath) ? readFileSync(csvPath, 'utf8') : '';
  const lines = csv.replace(/^\uFEFF/, '').trim().split(/\r?\n/);
  check('CSV exported', lines.length - 1 >= 5, `${lines.length - 1} rows; header: ${lines[0]}`);
  writeFileSync(`${work}/export-head.txt`, lines.slice(0, 4).join('\n'));
  await shot('12-monitor-history-exported');

  // ===== 5. resource cost of the page =====
  await go('help'); await page.waitForTimeout(1500);
  const base0 = await cpuOver(10000);
  await go('monitor'); await go('monitor/live'); await page.waitForTimeout(1500);
  await page.evaluate(() => {
    window.__muts = 0; window.__batches = 0; window.__numBatches = 0;
    // A KPI number that moved is drawn frame by frame (js/motion.js tweenText, monotone, landing exact): those
    // characterData batches are the animation itself, not a rebuild, and are counted apart below.
    new MutationObserver((m) => {
      const anim = (r) => {
        const t = r.target;
        const el = t.nodeType === 3 ? t.parentElement : t;
        if (el?.closest?.('.mon-num')) return true; // a KPI number drawn frame by frame as it moves to its value
        return r.type === 'attributes' && r.attributeName === 'd' && !!el?.closest?.('.spark, .chart'); // a chart eased to its next frame
      };
      if (m.every(anim)) { window.__numBatches++; return; }
      window.__batches++; window.__muts += m.length;
    }).observe(document.querySelector('[data-view=monitor]'), { subtree: true, childList: true, attributes: true, characterData: true });
  });
  const mon = await cpuOver(20000);
  const muts = await page.evaluate(() => ({ batches: window.__batches, muts: window.__muts, numbers: window.__numBatches }));
  check('monitor page idle CPU (app + its webview processes, % of one core)', mon.pct < 6, `${mon.pct.toFixed(2)} % over ${mon.secs.toFixed(0)} s on the monitor page, ${base0.pct.toFixed(2)} % over ${base0.secs.toFixed(0)} s on the static help page (${mon.n} processes)`);
  check('DOM updates at most once per sample', muts.batches <= 26, `${muts.batches} mutation batches (${muts.muts} records) in ${mon.secs.toFixed(0)} s, one sample per second; ${muts.numbers} value-tween batches of the numbers and charts`);
  say('sampler status', JSON.stringify((await inv('metrics_snapshot')).status));
  // paused while minimised
  try {
    const ts0 = await page.evaluate(() => window.__plinth.S.mon.sample?.ts_ms);
    const iconic = winState('min'); await sleep(4500);
    const ts1 = await page.evaluate(() => window.__plinth.S.mon.sample?.ts_ms);
    winState('restore'); await sleep(2500);
    const ts2 = await page.evaluate(() => window.__plinth.S.mon.sample?.ts_ms);
    // one sample of slack: the one already in flight when the window was minimised may still arrive (samples are 1000 ms apart)
    check('at most one sample reaches the page while the window is minimised, and it resyncs on return', ts1 - ts0 <= 1000 && ts2 > ts1 + 1000, `minimised=${iconic}; sample ts before ${ts0}, while minimised ${ts1} (+${ts1 - ts0} ms), after restore ${ts2}`);
  } catch (e) { check('minimise test', false, e.message.slice(0, 160)); }

  // ===== 6. settings, network, remote access =====
  await go('settings'); await page.waitForTimeout(800);
  await page.evaluate(() => document.getElementById('h-net')?.scrollIntoView({ block: 'start' })); await page.waitForTimeout(400);
  await shot('13-settings-network-off');
  check('remote is off by default', (await inv('remote_status')).enabled === false);
  // turn on: confirm dialog first
  await page.click('input[data-r="remote"]'); await page.waitForSelector('#dlg-confirm[open]'); await page.waitForTimeout(500);
  await shot('14-confirm-enable-remote');
  check('confirm dialog explains the risk and says the running model is not stopped', await page.evaluate(() => { const t = document.getElementById('dc-body').innerText; return /不加密/.test(t) && /正在运行的模型不会被停止/.test(t) && !/(^|[^不])会被停止/.test(t) && /访问密钥/.test(t); }));
  check('remote still off while the dialog is open', (await inv('remote_status')).enabled === false);
  await page.click('#dc-cancel'); await page.waitForTimeout(500);
  check('cancel leaves remote off and the switch off', (await inv('remote_status')).enabled === false && !(await page.evaluate(() => document.querySelector('input[data-r="remote"]').checked)));
  const pid0 = await page.evaluate(() => window.__plinth.S.instance.pid);
  check('a model is running before remote is switched on', (await page.evaluate(() => window.__plinth.S.instance.state)) === 'running' && pid0 > 0, `pid ${pid0}`);
  await page.click('input[data-r="remote"]'); await page.waitForSelector('#dlg-confirm[open]');
  await page.click('#dc-ok');
  await page.waitForFunction(() => window.__plinth.S.remote?.enabled && !document.querySelector('#remote .loading-row'), null, { timeout: 60000 });
  await page.waitForTimeout(1500);
  const rs = await inv('remote_status');
  say('remote_status', JSON.stringify({ ...rs, addresses: rs.addresses.length }));
  check('remote on, gateway rebound to all adapters', rs.enabled && /^0\.0\.0\.0:/.test(rs.bound || ''), `bound ${rs.bound}`);
  check('status shows live_remote (listening, not refused) and not only enabled', rs.live_remote === true && rs.listening === true && rs.remote_refused === false, `live_remote ${rs.live_remote}, listening ${rs.listening}, remote_refused ${rs.remote_refused}`);
  const keys = await inv('remote_keys');
  check('an access key was generated', !!keys.access_key && keys.access_key.length >= 24, `${keys.access_key?.length} characters`);
  await page.evaluate(() => document.getElementById('h-net')?.scrollIntoView({ block: 'start' })); await page.waitForTimeout(500);
  await shot('15-settings-network-on');
  check('key is hidden by default', await page.evaluate((k) => !document.body.innerText.includes(k) && document.getElementById('rk-access').textContent.includes('•'), keys.access_key), 'not in the visible text of the page, the guides included');
  await page.click('[data-action="rk-toggle"][data-k="access"]'); await page.waitForTimeout(400);
  check('eye button reveals the key', await page.evaluate((k) => document.getElementById('rk-access').textContent === k, keys.access_key));
  check('revealing the key also shows it in the chat-app guides', await page.evaluate((k) => document.getElementById('sec-snippets').innerText.includes(k), keys.access_key));
  await shot('16-settings-network-key-shown');
  await page.click('[data-action="rk-toggle"][data-k="access"]');
  // the gateway moves in place: the loaded model keeps running, same process
  const stOn = await page.evaluate(() => ({ state: window.__plinth.S.instance.state, pid: window.__plinth.S.instance.pid }));
  check('the running model keeps running with the same process id after remote is switched on', stOn.state === 'running' && stOn.pid === pid0, `state ${stOn.state}, pid ${pid0} -> ${stOn.pid}`);
  await page.waitForTimeout(1500);
  const lan = rs.urls[0];
  say('LAN url', lan);
  const withKey = code(`${lan}/chat/completions`, [`Authorization: Bearer ${keys.access_key}`], 'POST', chatBody('Say OK.'));
  const noKey = code(`${lan}/chat/completions`, [], 'POST', chatBody('Say OK.'));
  const wrongKey = code(`${lan}/chat/completions`, ['Authorization: Bearer not-the-key'], 'POST', chatBody('Say OK.'));
  const modelsKey = code(`${lan}/models`, [`Authorization: Bearer ${keys.access_key}`]);
  check('LAN address with the key returns 200', withKey === '200', `HTTP ${withKey}`);
  check('LAN address without the key returns 401', noKey === '401', `HTTP ${noKey}`);
  check('LAN address with a wrong key returns 401', wrongKey === '401', `HTTP ${wrongKey}`);
  check('GET /models on the LAN address with the key returns 200', modelsKey === '200', `HTTP ${modelsKey}`);
  const root = lan.replace(/\/v1$/, '');
  const mgNoMg = code(`${root}/plinth/v1/models`, [`Authorization: Bearer ${keys.access_key}`]);
  check('management API from the LAN address is refused while remote management is off', ['401', '403'].includes(mgNoMg), `HTTP ${mgNoMg}`);
  // the app's own chat must keep working (it sends the key itself)
  await go('chat'); await page.waitForTimeout(500);
  await page.fill('#chat-in', 'Reply with the single word: ok'); await page.click('#chat-send');
  await page.waitForFunction((n) => !window.__plinth.S.chat.busy && window.__plinth.S.chat.messages.length >= n, want + 2, { timeout: 90000 }).catch(() => {});
  const lastMsg = await page.evaluate(() => [...document.querySelectorAll('#chat-list .msg')].pop()?.innerText || '');
  const chatErr = await page.evaluate(() => !!document.querySelector('#chat-list .err-block, .err-block'));
  check('in-app chat still works with remote on', !chatErr && lastMsg.length > 0, lastMsg.replace(/\s+/g, ' ').slice(0, 80));
  // the history now has a remote row
  const h2 = await inv('metrics_history', { req: { range: '1h', model: null } });
  check('requests from the LAN address are marked as other-device', h2.summary.remote >= 1, `remote=${h2.summary.remote} of ${h2.summary.requests}`);
  await go('monitor'); await go('monitor/hist'); await page.waitForTimeout(1500);
  await shot('17-monitor-history-remote-rows');

  // guides carry the LAN address and key
  await go('settings'); await page.waitForTimeout(600);
  const guide = await page.evaluate(() => document.getElementById('sec-snippets')?.innerText || '');
  const guideCopy = await page.evaluate(() => [...document.querySelectorAll('#sec-snippets [data-copy]')].map((b) => b.dataset.copy).join('\n'));
  check('chat-app guides show the LAN address; the key is masked on screen and the copy buttons carry the real one', guide.includes(lan) && !guide.includes(keys.access_key) && guideCopy.includes(keys.access_key) && guideCopy.includes(lan), 'LAN address shown, key masked, copy has both');

  // firewall: only up to the confirm dialog
  const fw = await inv('firewall_check');
  say('firewall_check', JSON.stringify({ checked: fw.checked, rule_exists: fw.rule_exists, port: fw.port, command: fw.command }));
  await page.evaluate(() => document.getElementById('rk-fw')?.scrollIntoView({ block: 'center' })); await page.waitForTimeout(500);
  await shot('18-settings-firewall');
  if (fw.checked && !fw.rule_exists) {
    await page.click('[data-action="fw-open"]'); await page.waitForSelector('#dlg-confirm[open]'); await page.waitForTimeout(500);
    await shot('19-confirm-firewall');
    check('firewall confirm shows the exact command and the UAC note', await page.evaluate(() => { const t = document.getElementById('dc-body').innerText; return /netsh/.test(t) && /管理员/.test(t); }));
    await page.click('#dc-cancel'); await page.waitForTimeout(500);
    const fw2 = await inv('firewall_check');
    check('cancelled: the firewall is unchanged', fw2.rule_exists === fw.rule_exists, `rule_exists ${fw.rule_exists} -> ${fw2.rule_exists}`);
  } else say('firewall rule already exists or not checkable; the button is not shown:', fw.rule_exists);

  // management: confirm with the stronger warning
  await page.evaluate(() => document.getElementById('h-mgmt')?.scrollIntoView({ block: 'center' })); await page.waitForTimeout(400);
  await page.click('input[data-r="management"]'); await page.waitForSelector('#dlg-confirm[open]'); await page.waitForTimeout(500);
  await shot('20-confirm-enable-management');
  await page.click('#dc-ok');
  await page.waitForFunction(() => window.__plinth.S.remote?.management_remote && window.__plinth.S.remoteKeys?.management_key, null, { timeout: 30000 });
  await page.waitForTimeout(800);
  await page.evaluate(() => document.getElementById('h-mgmt')?.scrollIntoView({ block: 'center' })); await page.waitForTimeout(500);
  await shot('21-settings-management-on');
  const keys2 = await inv('remote_keys');
  check('management key differs from the access key', keys2.management_key && keys2.management_key !== keys2.access_key);
  const mgA = code(`${root}/plinth/v1/models`, [`Authorization: Bearer ${keys2.access_key}`]);
  const mgM = code(`${root}/plinth/v1/models`, [`Authorization: Bearer ${keys2.management_key}`]);
  check('management API with the access key is refused', ['401', '403'].includes(mgA), `HTTP ${mgA}`);
  check('management API with the management key returns 200', mgM === '200', `HTTP ${mgM}`);
  // regenerate with confirm
  await page.click('[data-action="rk-regen"][data-k="access"]'); await page.waitForSelector('#dlg-confirm[open]'); await page.waitForTimeout(400);
  await shot('22-confirm-regenerate');
  await page.click('#dc-ok'); await page.waitForTimeout(1500);
  const keys3 = await inv('remote_keys');
  const oldCode = code(`${lan}/models`, [`Authorization: Bearer ${keys2.access_key}`]), newCode = code(`${lan}/models`, [`Authorization: Bearer ${keys3.access_key}`]);
  check('regenerate changes the access key and the old one stops working', keys3.access_key !== keys2.access_key && oldCode === '401' && newCode === '200', `old key HTTP ${oldCode}, new key HTTP ${newCode}`);
  // keys do not leak
  const sg = JSON.stringify(await inv('settings_get'));
  check('settings_get does not contain keys', !sg.includes(keys3.access_key) && !sg.includes(keys2.management_key));
  const diag = await inv('diagnostics_export');
  say('diagnostics', diag.path);
  const unz = `${work}/diag`; rmSync(unz, { recursive: true, force: true }); mkdirSync(unz, { recursive: true });
  execFileSync('tar.exe', ['-xf', diag.path, '-C', unz]);
  const leaked = []; const names = [];
  const walk = (d) => { for (const f of readdirSync(d, { withFileTypes: true })) { const p = `${d}/${f.name}`; if (f.isDirectory()) walk(p); else { names.push(f.name); const t = readFileSync(p, 'utf8'); for (const k of [keys3.access_key, keys2.access_key, keys2.management_key]) if (t.includes(k)) leaked.push(f.name); } } };
  walk(unz);
  check('diagnostics zip contains no keys', leaked.length === 0, leaked.length ? `leaked in ${leaked.join(', ')}` : `files: ${names.join(', ')}`);
  const uiJson = readFileSync(`${profile}/desktop-ui.json`, 'utf8');
  check('desktop-ui.json contains no keys', !uiJson.includes(keys3.access_key) && !uiJson.includes(keys2.management_key));

  // turn remote off again
  await go('settings'); await page.waitForTimeout(500);
  await page.evaluate(() => document.getElementById('h-net')?.scrollIntoView({ block: 'start' }));
  await page.click('input[data-r="remote"]'); await page.waitForSelector('#dlg-confirm[open]'); await page.click('#dc-ok');
  await page.waitForFunction(() => window.__plinth.S.remote && !window.__plinth.S.remote.enabled && !document.querySelector('#remote .loading-row'), null, { timeout: 60000 });
  await page.waitForTimeout(800);
  await shot('23-settings-network-off-again');
  const rs3 = await inv('remote_status');
  check('turning remote off rebinds to loopback and clears management', !rs3.enabled && !rs3.management_remote && /^127\.0\.0\.1:/.test(rs3.bound || ''), `bound ${rs3.bound}`);
  check('status after off: live_remote false, still listening on this PC', rs3.live_remote === false && rs3.listening === true, `live_remote ${rs3.live_remote}, listening ${rs3.listening}`);
  const stOff = await page.evaluate(() => ({ state: window.__plinth.S.instance.state, pid: window.__plinth.S.instance.pid }));
  check('the running model keeps running with the same process id after remote is switched off', stOff.state === 'running' && stOff.pid === pid0, `state ${stOff.state}, pid ${pid0} -> ${stOff.pid}`);
  const after = code(`${lan}/models`, [`Authorization: Bearer ${keys3.access_key}`]);
  check('LAN address refuses connections after turning off', /^(000|curl failed)/.test(after), `result: ${after.slice(0, 60)}`);
} catch (e) {
  say('FAILED', e.stack || e.message);
  await page.screenshot({ path: `${shots}/failed.png` }).catch(() => {});
  results.push({ name: 'script', ok: false, detail: e.message });
}
console.log('--- console errors ---\n' + (app.logs.filter((l) => /error|pageerror/i.test(l)).join('\n') || 'none'));
writeFileSync(`${work}/results.json`, JSON.stringify(results, null, 2));
const bad = results.filter((r) => !r.ok);
say(`${results.length - bad.length}/${results.length} checks passed${bad.length ? '; failed: ' + bad.map((b) => b.name).join(' | ') : ''}`);
try { await inv('instance_stop'); await sleep(3000); } catch { /* ignore */ }
await app.close(true);
