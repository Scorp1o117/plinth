// Reproducible screenshots of the gateway's `/admin` page, without a running model or gateway.
//
// Serves the real files from this folder plus three small JSON answers under `/plinth/v1/...`, then drives a headless
// Chromium (Playwright's download, Chrome, Chromium or Edge) over the DevTools protocol to take the screenshots:
//
//   node crates/plinth-engines/web/admin/shot.mjs [outDir]
//   CHROME=/path/to/chrome node ...        (auto-detected under %LOCALAPPDATA%\ms-playwright and the usual places)
//
// The colour scheme is emulated (`Emulation.setEmulatedMedia`), not read from the machine: a headless browser otherwise
// reports whatever the operating system says, which would make the same command produce a light or a dark file on a
// different PC. The two shots written are the dark theme at 1280px and at 390px, both in Chinese (the page's own
// default language). `SHOT_SCHEME=light node ...` writes the light ones instead, into the same directory.
//
// The fixture data is shaped exactly like `status_view` / `net_view` / `list_models` in the gateway; it is a screenshot
// fixture, not a second server. The real page is tested against the real gateway in tests/lan_admin.rs.
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { readFileSync, mkdirSync, existsSync, writeFileSync, readdirSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';

const here = dirname(fileURLToPath(import.meta.url));
// web/admin -> web -> plinth-engines -> crates -> the repository root, where docs/evidence lives.
const out = process.argv[2] || join(here, '..', '..', '..', '..', 'docs', 'evidence', 'lan-admin');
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
  { at: '2026-01-05T09:41:09Z', path: '/plinth/v1/models', status: 200, ms: 9, auth: 'lan_no_key', client: '192.168.1.31' },
  { at: '2026-01-05T09:41:02Z', path: '/v1/models', status: 200, ms: 6, auth: 'lan_no_key', client: '192.168.1.24' },
  { at: '2026-01-05T09:40:58Z', path: '/plinth/v1/status', status: 200, ms: 2, auth: 'not_required', client: '127.0.0.1' },
  { at: '2026-01-05T09:40:55Z', path: '/health', status: 200, ms: 1, auth: 'lan_no_key', client: '192.168.1.24' },
];
const program = {
  version: '0.1.7', library: 'D:\\Plinth\\library',
  engines: [{ id: 'llama_cpp', label: 'llama.cpp', installed: true }, { id: 'strata', label: 'Strata', installed: false }, { id: 'polystrata', label: 'PolyStrata', installed: false }, { id: 'basalt', label: 'Basalt', installed: false }],
  proxy: 'http://127.0.0.1:7890', update_check: 'in_app',
};
const apiFor = (port) => ({
  '/plinth/v1/status': {
    gateway: 'ok', pid: 2416, port, uptime_secs: 7384, listen: '0.0.0.0:17870',
    remote: { enabled: true, management_remote: false, loopback_exempt: false },
    lan: { enabled: true, require_key: false },
    backend: { port: 18080, alias: 'qwen3-8b-q4', native_messages: false },
    load: { state: 'ready', model: 'unsloth/Qwen3-8B-GGUF/main/qwen3-8b-Q4_K_M.gguf' },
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
      { id: 'unsloth/Qwen3-8B-GGUF/main/qwen3-8b-Q4_K_M.gguf', name: 'qwen3-8b-Q4_K_M', size_bytes: 5_027_000_000, shards: 1, loaded: true },
      { id: 'unsloth/Qwen3-14B-GGUF/main/qwen3-14b-Q4_K_M.gguf', name: 'qwen3-14b-Q4_K_M', size_bytes: 9_011_000_000, shards: 1, loaded: false },
      { id: 'big/split/main/big-00001-of-00002.gguf', name: 'big', size_bytes: 22_400_000_000, shards: 2, loaded: false },
    ],
  },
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
    res.writeHead(200, { 'content-type': 'application/json' });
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
  // [file, width]: the dark theme in both widths the page is laid out for; the height is the page's own.
  const scheme = process.env.SHOT_SCHEME === 'light' ? 'light' : 'dark';
  for (const [name, w] of [[`admin-desktop-zh-${scheme}.png`, 1280], [`admin-narrow-zh-${scheme}.png`, 390]]) {
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: 900, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: scheme }] });
    await cdp.send('Page.navigate', { url: `http://127.0.0.1:${port}/admin` });
    // The page fills in from three fetches after load: wait until the model row is there, not just for loadEventFired.
    let drawn = false;
    for (let i = 0; i < 60 && !drawn; i++) {
      await sleep(100);
      drawn = (await cdp.evaluate("document.getElementById('f-model')?.textContent") || '—') !== '—';
    }
    if (!drawn) throw new Error('the page did not fill in its status');
    await sleep(150);
    // The viewport grows to the page, so the whole page is in the file and nothing is cut off (capped: a runaway page
    // must not ask for a 30000px tall screenshot).
    const pageHeight = Math.min(4000, Math.max(600, Number(await cdp.evaluate('document.documentElement.scrollHeight')) || 600));
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: pageHeight, deviceScaleFactor: 1, mobile: false });
    await sleep(120);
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
