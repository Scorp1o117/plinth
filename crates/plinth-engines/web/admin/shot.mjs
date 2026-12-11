// Reproducible screenshots of the gateway's `/admin` page, without a running model or gateway.
//
// Serves the real files from this folder plus the JSON answers the page reads from `/plinth/v1/...`, then drives a
// headless Chromium (Playwright's download, Chrome, Chromium or Edge) over the DevTools protocol to take the screenshots:
//
//   node crates/plinth-engines/web/admin/shot.mjs [outDir]
//   CHROME=/path/to/chrome node ...        (auto-detected under %LOCALAPPDATA%\ms-playwright and the usual places)
//
// The colour scheme is emulated (`Emulation.setEmulatedMedia`), not read from the machine: a headless browser otherwise
// reports whatever the operating system says, which would make the same command produce a light or a dark file on a
// different PC. Three shots are written: the dark theme at 1600 px and at 390 px in Chinese (the page's own default), and
// the light theme at 1600 px in English (the language switch proves both catalogs render).
//
// The fixture data is shaped exactly like `status_view` / `net_view` / `list_models` / `settings_view` /
// `Audit::recent` / `mapSession` in the gateway; it is a screenshot fixture, not a second server. The real page is tested
// against the real gateway in tests/admin_web.rs, and its mapping in tests/admin_state.mjs.
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { readFileSync, mkdirSync, existsSync, writeFileSync, readdirSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';

const here = dirname(fileURLToPath(import.meta.url));
// web/admin -> web -> plinth-engines -> crates -> the repository root, where docs/evidence lives.
const out = process.argv[2] || join(here, '..', '..', '..', '..', 'docs', 'evidence', 'admin-web');
mkdirSync(out, { recursive: true });

const files = {
  '/admin': 'index.html',
  '/admin/': 'index.html',
  '/admin/index.html': 'index.html',
  '/admin/style.css': 'style.css',
  '/admin/app.js': 'app.js',
  '/admin/state.mjs': 'state.mjs',
};

const clients = [
  { ip: '192.168.1.24', remote: true, requests: 37, last_seen_secs: 4, last_path: '/v1/chat/completions' },
  { ip: '192.168.1.31', remote: true, requests: 6, last_seen_secs: 95, last_path: '/v1/models' },
  { ip: '127.0.0.1', remote: false, requests: 12, last_seen_secs: 12, last_path: '/plinth/v1/status' },
];
// Fixed times: the fixture is committed beside the screenshots, so it must not change from run to run.
const rawLog = [
  { at: '2026-01-05T09:41:12Z', path: '/v1/chat/completions', status: 200, ms: 2410, auth: 'lan_no_key', client: '192.168.1.24' },
  { at: '2026-01-05T09:41:09Z', path: '/plinth/v1/models', status: 200, ms: 9, auth: 'admin_session', client: '192.168.1.31' },
  { at: '2026-01-05T09:41:02Z', path: '/v1/models', status: 200, ms: 6, auth: 'lan_no_key', client: '192.168.1.24' },
  { at: '2026-01-05T09:40:58Z', path: '/plinth/v1/status', status: 200, ms: 2, auth: 'not_required', client: '127.0.0.1' },
  { at: '2026-01-05T09:40:55Z', path: '/health', status: 200, ms: 1, auth: 'lan_no_key', client: '192.168.1.24' },
];
const program = {
  version: '0.1.8',
  library: { active: 'D:\\Plinth\\library', known: ['D:\\Plinth\\library', 'E:\\models'] },
  engines: [
    { id: 'llama_cpp', label: 'llama.cpp', installed: true, builds: [{ version: 'b12971', current: true }, { version: 'b12789', current: false }], latest: 'b12971', update_available: false, can_update: true },
    { id: 'strata', label: 'Strata', installed: true, builds: [{ version: '0.1.3', current: true }], latest: '0.1.4', update_available: true, can_update: true },
    { id: 'polystrata', label: 'PolyStrata', installed: false, builds: [], latest: '0.1.1', update_available: true, can_update: false, why: 'no checksum published' },
    { id: 'basalt', label: 'Basalt', installed: false, builds: [], latest: 'v0.7.1', update_available: true, can_update: false, why: 'no checksum published' },
  ],
  load_default: 'llama_cpp',
  proxy: 'http://127.0.0.1:7890',
  sources: { order: 'hf_first', hf_endpoints: ['https://huggingface.co'], modelscope_endpoints: [], github_mirrors: ['https://ghproxy.example'] },
  updates: { mode: 'auto', endpoint: '' },
  secrets: { hf_token: { set: true }, modelscope_token: { set: false }, management_key: { set: true } },
  language: 'zh-CN',
};
const audit = [
  { id: 7, ts: '2026-01-05T09:41:12Z', ts_ms: 1767606072000, action: 'model_load', model: 'unsloth/Qwen3-8B-GGUF/main/qwen3-8b-Q4_K_M.gguf', remote: '192.168.1.24', actor: 'admin_session', ok: true, detail: 'llama_cpp' },
  { id: 6, ts: '2026-01-05T09:41:09Z', ts_ms: 1767606069000, action: 'settings', model: null, remote: '192.168.1.24', actor: 'admin_session', ok: false, detail: 'lan.port' },
  { id: 5, ts: '2026-01-05T09:40:58Z', ts_ms: 1767606058000, action: 'lan', model: null, remote: '127.0.0.1', actor: 'local_proof', ok: true, detail: 'on' },
  { id: 4, ts: '2026-01-05T09:40:55Z', ts_ms: 1767606055000, action: 'model_stop', model: 'qwen3-14b-Q4_K_M', remote: '192.168.1.24', actor: 'admin_session', ok: true, detail: null },
  { id: 3, ts: '2026-01-05T09:40:51Z', ts_ms: 1767606051000, action: 'login', model: null, remote: '192.168.1.24', actor: 'session', ok: true, detail: null },
  { id: 2, ts: '2026-01-05T09:40:44Z', ts_ms: 1767606044000, action: 'login', model: null, remote: '192.168.1.31', actor: 'none', ok: false, detail: 'wrong_key' },
  { id: 1, ts: '2026-01-05T09:40:31Z', ts_ms: 1767606031000, action: 'engine', model: null, remote: '127.0.0.1', actor: 'local_proof', ok: true, detail: 'engine_check' },
];
const apiFor = (port) => ({
  '/plinth/v1/admin/session': {
    authenticated: true, method: 'session', csrf_token: 'c'.repeat(43), expires_in: 6820, idle_timeout_secs: 7200,
    max_lifetime_secs: 43200, login_available: true, key_required: false, no_key_lan: true, management_key_set: true,
    management_from_here: false, management_remote: true, sessions: 2,
  },
  '/plinth/v1/status': {
    gateway: 'ok', version: '0.1.8', pid: 2416, port, uptime_secs: 7384, listen: '0.0.0.0:17870', sessions: 2, audit_entries: 7,
    remote: { enabled: true, management_remote: true, loopback_exempt: false },
    lan: { enabled: true, require_key: false },
    backend: { port: 18080, alias: 'qwen3-8b-q4', native_messages: false, engine: 'llama_cpp' },
    load: { state: 'ready', model: 'unsloth/Qwen3-8B-GGUF/main/qwen3-8b-Q4_K_M.gguf' },
    model: {
      state: 'ready', engine: 'llama_cpp', alias: 'qwen3-8b-q4', requests_in_flight: 1, requests_total: 143,
      ctx_used: 5120, ctx_max: 32768, live_decode_tps: 46.8,
      last_speed: { prefill_tps: 812.4, decode_tps: 45.1 },
    },
    gpu: {
      source: 'monitor',
      gpus: [{ index: 0, name: 'NVIDIA GeForce RTX 4090', vram_used_mib: 19456, vram_total_mib: 24576, util_percent: 63, temperature_c: 61, source: 'nvml' }],
      ram: { used_bytes: 22 * 1024 ** 3, total_bytes: 64 * 1024 ** 3 },
    },
    clients,
    recent_log: rawLog.map((l) => `${l.at} ${l.client} ${l.status} ${l.ms}ms ${l.path} ${l.auth}`),
    program,
  },
  '/plinth/v1/net': {
    bind: '0.0.0.0:17870', port, lan: { enabled: true, require_key: false }, can_switch: true,
    urls: [`http://192.168.1.5:${port}/v1`, `http://127.0.0.1:${port}/v1`],
    admin_urls: [`http://192.168.1.5:${port}/admin`, `http://127.0.0.1:${port}/admin`],
    clients,
    program,
  },
  '/plinth/v1/models': {
    object: 'list',
    data: [
      { id: 'unsloth/Qwen3-8B-GGUF/main/qwen3-8b-Q4_K_M.gguf', name: 'qwen3-8b-Q4_K_M', api_name: 'qwen3-8b-q4', size_bytes: 5_027_000_000, shards: 1, loaded: true },
      { id: 'unsloth/Qwen3-14B-GGUF/main/qwen3-14b-Q4_K_M.gguf', name: 'qwen3-14b-Q4_K_M', size_bytes: 9_011_000_000, shards: 1, loaded: false },
      { id: 'big/split/main/big-00001-of-00002.gguf', name: 'big', size_bytes: 22_400_000_000, shards: 2, loaded: false },
    ],
  },
  '/plinth/v1/admin/settings': {
    editable: true,
    program,
    gateway: { version: '0.1.8', port, listen: `127.0.0.1:${port}` },
    lan: { enabled: true, require_key: false, management_remote: true, port, management_key_set: true, access_key_set: true },
    addresses: { lan: ['192.168.1.5'], admin_urls: [`http://192.168.1.5:${port}/admin`] },
    session: { idle_timeout_secs: 7200, sessions: 2 },
  },
  '/plinth/v1/admin/audit': { entries: audit, count: audit.length },
  '/plinth/v1/admin/engines': { editable: true, engines: program.engines },
});

// The fixture as served, for whoever reads the screenshots (written after the port is known).
let fixture = null;
const server = createServer((req, res) => {
  const path = req.url.split('?')[0];
  if (files[path]) {
    const type = path.endsWith('.css') ? 'text/css' : path.endsWith('.mjs') || path.endsWith('.js') ? 'text/javascript' : 'text/html';
    res.writeHead(200, { 'content-type': `${type}; charset=utf-8` });
    res.end(readFileSync(join(here, files[path])));
    return;
  }
  if (fixture[path]) {
    res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' });
    res.end(JSON.stringify(fixture[path]));
    return;
  }
  res.writeHead(404, { 'content-type': 'application/json' });
  res.end('{"error":{"message":"not found"}}');
});

function chrome() {
  if (process.env.CHROME) return process.env.CHROME;
  const roots = [process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, 'ms-playwright'), '/usr/bin', '/opt/google/chrome', '/Applications/Google Chrome.app/Contents/MacOS'];
  const names = ['chrome-win64/chrome.exe', 'chrome-linux/chrome', 'chrome', 'google-chrome', 'Google Chrome'];
  const found = [];
  for (const r of roots.filter(Boolean)) {
    for (const n of names) {
      const p = join(r, n);
      if (existsSync(p)) found.push(p);
    }
  }
  // ms-playwright keeps versions in folders: chromium-1200/chrome-win64/chrome.exe
  if (process.env.LOCALAPPDATA) {
    const pw = join(process.env.LOCALAPPDATA, 'ms-playwright');
    if (existsSync(pw)) {
      for (const d of readdirSync(pw)) {
        if (!d.startsWith('chromium-')) continue;
        const p = join(pw, d, 'chrome-win64', 'chrome.exe');
        if (existsSync(p)) found.push(p);
      }
    }
  }
  if (!found.length) throw new Error('no Chrome/Chromium found; set CHROME=/path/to/chrome');
  return found[found.length - 1];
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// The DevTools scaffolding: one page target, a request/response map and the events the script waits for.
async function devtools(port) {
  let ws = null;
  for (let i = 0; i < 80 && !ws; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const target = list.find((t) => t.type === 'page');
      if (target) {
        ws = new WebSocket(target.webSocketDebuggerUrl);
        await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
      }
    } catch {
      // the browser is not listening yet
    }
    if (!ws) await sleep(250);
  }
  if (!ws) throw new Error('the browser did not open a debug target');
  let nextId = 1;
  const pending = new Map();
  const listeners = new Map();
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.id && pending.has(m.id)) {
      const { res, rej } = pending.get(m.id);
      pending.delete(m.id);
      m.error ? rej(new Error(JSON.stringify(m.error))) : res(m.result);
    } else if (m.method) {
      for (const f of listeners.get(m.method) || []) f(m.params);
    }
  };
  const send = (method, params = {}) => new Promise((res, rej) => { const id = nextId++; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
  const evaluate = async (expression) => (await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })).result.value;
  return { send, evaluate, close: () => ws.close() };
}

const exe = chrome();
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
// The port the page shows is the shipped default (17870), not this fixture server's random one: the screenshot is of
// what a user sees, and the addresses it lists are text, not links the page follows.
fixture = apiFor(17870);
// A free port for the browser's own debug socket, so a run never collides with another one.
const probe = createServer();
await new Promise((r) => probe.listen(0, '127.0.0.1', r));
const debugPort = probe.address().port;
await new Promise((r) => probe.close(r));

const profile = join(tmpdir(), `plinth-admin-shot-${process.pid}`);
const browser = spawn(exe, [
  '--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run', '--no-default-browser-check',
  `--remote-debugging-port=${debugPort}`, `--user-data-dir=${profile}`, '--lang=zh-CN', 'about:blank',
], { stdio: 'ignore' });

try {
  const cdp = await devtools(debugPort);
  await cdp.send('Page.enable');
  // [file, width, scheme, english]: the two widths the page is laid out for, and the language switch.
  const shots = [
    ['admin-desktop-zh-dark.png', 1600, 'dark', false],
    ['admin-narrow-zh-dark.png', 390, 'dark', false],
    ['admin-desktop-en-light.png', 1600, 'light', true],
  ];
  for (const [name, w, scheme, english] of shots) {
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: 900, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: scheme }] });
    await cdp.send('Page.navigate', { url: `http://127.0.0.1:${port}/admin` });
    if (english) {
      // The page follows the browser's language; the switch is what an English reader uses.
      await sleep(600);
      await cdp.evaluate("document.getElementById('lang').click()");
      await sleep(200);
    }
    // The page fills in from several fetches after load: wait until the model, the settings form and the audit are
    // drawn, not just for loadEventFired.
    let drawn = false;
    for (let i = 0; i < 80 && !drawn; i++) {
      await sleep(100);
      drawn = await cdp.evaluate(
        "(() => { const m = document.getElementById('f-model')?.textContent || ''; const lib = document.getElementById('s-library')?.value || ''; const rows = document.querySelectorAll('#auditlist tr').length; return m !== '—' && m !== '' && lib !== '' && rows > 0; })()",
      );
    }
    if (!drawn) throw new Error('the page did not fill in its status, settings and audit');
    if (process.env.SHOT_DEBUG) {
      console.log(await cdp.evaluate("JSON.stringify({lanNote: document.getElementById('lan-note').textContent, lan: document.getElementById('lan-pill').textContent, engineOptions: [...document.getElementById('engine-select').options].map(o=>o.textContent), errors: window.__errors})"));
    }
    await sleep(200);
    // The viewport grows to the page, so the whole page is in the file and nothing is cut off (capped: a runaway page
    // must not ask for a 30000px tall screenshot).
    const pageHeight = Math.min(6000, Math.max(600, Number(await cdp.evaluate('document.documentElement.scrollHeight')) || 600));
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: pageHeight, deviceScaleFactor: 1, mobile: false });
    await sleep(150);
    const shot = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    writeFileSync(join(out, name), Buffer.from(shot.data, 'base64'));
    console.log(`${name}: ${join(out, name)}`);
  }
  cdp.close();
} catch (e) {
  console.error(`screenshots failed: ${e.message}`);
  process.exitCode = 1;
} finally {
  browser.kill();
  server.close();
  // Windows keeps browser files open for a moment after the kill; a leftover temp profile is not an error.
  try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch { /* the temp folder */ }
}
// the source of the fixture, for whoever reads the screenshots
writeFileSync(join(out, 'fixture.json'), JSON.stringify(fixture, null, 2) + '\n');
