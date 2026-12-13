// Screen evidence for the explicit official-folder check of a Basalt release folder (issue #281 follow-up 2).
//
// The real UI modules (ui/js/official.js, ui/js/screens/engines.js) and the real stylesheets are served from this folder
// over 127.0.0.1 and driven by a stub bridge in a headless Edge window; the states are screens, not a live backend:
// the offer, a package already on disk (no traffic), no source (offline), a wrong package, a tampered folder, a run in
// flight, a cancel and a confirmed import. Nothing leaves this machine, no engine is started and no package is fetched.
//
//   node tools/proof-basalt-official.mjs [--out <folder>]
//
// Edge is found at its usual Windows path, or through PLINTH_EDGE.
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const outArg = process.argv.indexOf('--out');
const OUT = path.resolve(outArg > 0 ? process.argv[outArg + 1] : path.join(here, '..', 'screenshots', '281-official'));
const EDGE = process.env.PLINTH_EDGE || 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
if (!existsSync(EDGE)) { console.error(`Edge was not found at ${EDGE}; set PLINTH_EDGE.`); process.exit(2); }

const ROOT = 'D:\\Plinth\\basalt-v0.7.4-windows-x64';
const PKG = 'D:\\Plinth\\downloads\\basalt-v0.7.4-windows-x64.zip';
const SHA = '9f'.repeat(32);

/** Every path and sentence the page shows, injected as JSON so no backslash has to survive the template below. */
const FIXTURE = {
  root: ROOT,
  exe: `${ROOT}\\bin\\basalt.exe`,
  pkg: PKG,
  sha: SHA,
  readyPkg: 'D:\\Plinth\\basalt-v0.7.4-windows-x64.zip',
  scanFolder: 'D:\\Plinth',
  importedRoot: 'D:\\Plinth\\engines\\basalt\\v0.7.4-cuda13',
  reason: `Plinth cannot tell which official Basalt release ${ROOT} is: its executable matches no release Plinth has pinned and no build this library's own install records vouch for, so it is listed and nothing more.`,
};

const MODULE = `<script type="module">
const q = new URLSearchParams(location.search);
const state = q.get('state') || 'entry';
window.addEventListener('error', (e) => { document.documentElement.dataset.error = String(e.message || e.error || e); });
window.addEventListener('unhandledrejection', (e) => { document.documentElement.dataset.error = String(e.reason?.stack || e.reason || e); });
const F = ${JSON.stringify(FIXTURE)};
const ROOT = F.root, PKG = F.pkg, SHA = F.sha;
const offer = (over = {}) => ({
  engine: 'basalt', folder: ROOT, exe: F.exe, release: 'v0.7.4', source: 'github_official',
  metadata_via: 'https://api.github.com',
  package: { name: 'basalt-v0.7.4-windows-x64.zip', size: 987654321, sha256: SHA, path: PKG, given: false, ready: false },
  download_bytes: 987654321,
  sentence: { code: 'basalt_official_offer', params: { release: 'v0.7.4', source: 'the checksum api.github.com publishes', size: 987654321 } },
  confirm: { folder: ROOT, release: 'v0.7.4', package: PKG, sha256: SHA, download_bytes: 987654321 },
  ...over,
});
const fails = (code, params) => { throw new Error(JSON.stringify({ code, params })); };
const answers = {
  engine_official_offer: () => {
    if (state === 'offline') fails('basalt_official_no_source', { release: 'v0.7.4', sources: 'api.github.com, the signed engine list' });
    if (state === 'wrong') fails('basalt_official_package_mismatch', { name: 'basalt-v0.7.4-windows-x64.zip', expected: SHA, actual: 'c1'.repeat(32) });
    if (state === 'ready') return offer({ download_bytes: 0, package: { ...offer().package, ready: true, given: true, path: F.readyPkg } });
    return offer();
  },
  engine_official_verify: () => ({ task_id: 'official-1' }),
  engine_official_cancel: () => ({ cancelled: true }),
  pick_official_package: () => F.readyPkg,
};
const events = {};
const asked = [];
window.__TAURI__ = {
  core: { invoke: async (cmd, arg) => { asked.push(cmd); const a = answers[cmd]; if (!a) throw new Error('no answer for ' + cmd); return a(arg?.req); } },
  event: { listen: async (ev, fn) => { events[ev] = (payload) => fn({ payload }); } },
};
const i18n = await import('/js/i18n.js');
await i18n.loadCatalogs('');
i18n.setLanguage(q.get('lang') || 'en');
const store = await import('/js/store.js');
const official = await import('/js/official.js');
const engines = await import('/js/screens/engines.js');
const { S } = store;
S.instance = { state: 'stopped' };
S.current = null;
S.settings = { app_control: {} };
S.engineScan = { folders: [F.scanFolder], env: [] };
S.engines = [{
  id: 'basalt', name: 'Basalt', note: { code: 'engine_note_basalt' }, installed: false, size_mb: 0,
  support: { level: 'works', reasons: [] }, install_parts: [],
  found: [{ engine: 'basalt', name: 'Basalt', version: '', backend: '', root: ROOT, exe: F.exe, origin: 'a folder you added', size_bytes: 0, linked: false, recognition: null, missing: [], usable: false, reason: F.reason }],
}];
const view = document.querySelector('[data-view=engines]');
view.hidden = false;
engines.render();
document.querySelector('[data-action="official-open"]')?.scrollIntoView({ block: 'center' });
if (state !== 'entry') {
  official.openOfficial(ROOT);
  if (state !== 'form') {
    S.official.release = 'v0.7.4';
    await official.actions['official-preview']();
    if (['running', 'done', 'cancelled', 'tampered', 'reconfirm'].includes(state)) {
      await official.actions['official-verify']();
      if (state === 'running') { events['official://state']?.({ task_id: 'official-1', state: 'running', stage: 'fetch', pct: 0.42 }); official.draw(); }
      if (state === 'done') { events['official://state']?.({ task_id: 'official-1', state: 'done', result: { verified: { code: 'basalt_official_verified', params: { release: 'v0.7.4', folder: ROOT, files: 6 } }, release: 'v0.7.4', folder: ROOT, files: 6, imported: { engine: 'basalt', version: 'v0.7.4', backend: 'cuda13', root: F.importedRoot, mode: 'Hardlinked' }, missing: [], notes: [] } }); official.draw(); }
      if (state === 'tampered') { events['official://state']?.({ task_id: 'official-1', state: 'failed', error: { code: 'basalt_official_folder_differs', params: { path: ROOT, detail: 'bin/cudart64_13.dll is in the folder but not in the official package, so the folder is not the package.' }, next: [] } }); official.draw(); }
      if (state === 'reconfirm') { events['official://state']?.({ task_id: 'official-1', state: 'failed', error: { code: 'basalt_official_confirm_changed', params: { detail: 'what was confirmed is no longer what this check would do: the checksum.' }, next: [] } }); official.draw(); }
      if (state === 'cancelled') { await official.actions['official-stop'](); events['official://state']?.({ task_id: 'official-1', state: 'cancelled', error: { code: 'step_cancelled', params: {} } }); official.draw(); }
    }
  }
}
document.documentElement.dataset.ready = '1';
document.documentElement.dataset.asked = asked.join(',');
</script>`;

/** The real page shell (rail, top bar, views, dialogs), with the app's own module replaced by the stub-driven one. */
const HARNESS = readFileSync(path.join(ui, 'index.html'), 'utf8')
  .replace('<script type="module" src="js/main.js"></script>', () => MODULE)
  .replace('</body>', () => `<dialog id="dlg-official" class="wide" aria-labelledby="do-t"></dialog>${'\n'}</body>`);

const TYPES = { '.css': 'text/css', '.js': 'text/javascript', '.json': 'application/json', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.ttf': 'font/ttf' };
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  if (url.pathname === '/harness.html') { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(HARNESS); return; }
  const file = path.join(ui, decodeURIComponent(url.pathname.replace(/^\//, '')));
  if (!file.startsWith(ui) || !existsSync(file)) { res.writeHead(404); res.end('not found'); return; }
  res.writeHead(200, { 'content-type': TYPES[path.extname(file)] || 'application/octet-stream' });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

const profile = mkdtempSync(path.join(os.tmpdir(), 'plinth-edge-'));
const debugPort = 9300 + Math.floor(Math.random() * 500);
const edge = spawn(EDGE, ['--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', '--hide-scrollbars', `--user-data-dir=${profile}`, `--remote-debugging-port=${debugPort}`, 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function pageTarget() {
  for (let i = 0; i < 80; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
      const page = list.find((t) => t.type === 'page');
      if (page) return page;
    } catch { /* not up yet */ }
    await sleep(250);
  }
  throw new Error('the headless window did not come up');
}

class Cdp {
  constructor(ws) {
    this.ws = ws; this.id = 0; this.waiting = new Map();
    ws.addEventListener('message', (m) => {
      const d = JSON.parse(m.data);
      if (d.id && this.waiting.has(d.id)) { this.waiting.get(d.id)(d); this.waiting.delete(d.id); return; }
      // a page that fails to load or to run says why here
      if (d.method === 'Runtime.exceptionThrown') console.error('page exception:', d.params?.exceptionDetails?.exception?.description || d.params?.exceptionDetails?.text);
      if (d.method === 'Log.entryAdded' && d.params?.entry?.level === 'error') console.error('page log:', d.params.entry.text, d.params.entry.url || '');
    });
  }
  send(method, params = {}) { const id = ++this.id; this.ws.send(JSON.stringify({ id, method, params })); return new Promise((r) => this.waiting.set(id, r)); }
}

mkdirSync(OUT, { recursive: true });
const STATES = [
  ['entry', 'the Engines page: the folder nothing vouches for, with the entry'],
  ['form', 'the dialog: the release to name and the optional package'],
  ['offer', 'the offer: source, checksum, traffic, what is compared, next step'],
  ['ready', 'a package already on disk: no traffic'],
  ['offline', 'no source could vouch for the package (offline)'],
  ['wrong', 'a package that is not the official one'],
  ['running', 'the run in flight'],
  ['tampered', 'the folder differs from the package'],
  ['reconfirm', 'what was confirmed is no longer what the check would do'],
  ['cancelled', 'stopped: nothing imported'],
  ['done', 'confirmed: the folder is the official release and is imported'],
];
const SIZES = [[1280, 800], [1024, 700]];

try {
  const target = await pageTarget();
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.addEventListener('open', r); ws.addEventListener('error', j); });
  const cdp = new Cdp(ws);
  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  const shot = async (state, lang, [w, h]) => {
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Page.navigate', { url: `http://127.0.0.1:${port}/harness.html?state=${state}&lang=${lang}` });
    let ready = '';
    for (let i = 0; i < 120 && !ready.startsWith('1|'); i++) {
      await sleep(150);
      const r = await cdp.send('Runtime.evaluate', { expression: 'document.documentElement.dataset.ready + "|" + (document.documentElement.dataset.asked || "") + "|" + (document.documentElement.dataset.error || "")', returnByValue: true });
      ready = r.result?.result?.value || '';
      if (ready.split('|')[2]) throw new Error(`${state}/${lang}: the page failed: ${ready.split('|')[2]}`);
    }
    if (!ready.startsWith('1|')) throw new Error(`${state}/${lang}: the page did not finish (${ready})`);
    const asked = ready.split('|')[1] || '';
    const name = `${state}-${lang}-${w}x${h}.png`;
    const png = await cdp.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(path.join(OUT, name), Buffer.from(png.result.data, 'base64'));
    return { name, asked };
  };
  const rows = [];
  for (const [state, what] of STATES) {
    for (const lang of ['en', 'zh-CN']) {
      const r = await shot(state, lang, SIZES[0]);
      rows.push({ state, lang, size: '1280x800', what, file: r.name, asked: r.asked });
    }
  }
  // the narrow window: the dialog states that carry the most words
  for (const state of ['form', 'offer', 'tampered', 'done']) {
    for (const lang of ['en', 'zh-CN']) {
      const r = await shot(state, lang, SIZES[1]);
      rows.push({ state, lang, size: '1024x700', what: 'narrow window', file: r.name, asked: r.asked });
    }
  }
  const log = [
    '# Screen evidence: the official-folder check of a Basalt release folder (issue #281 follow-up 2)',
    '',
    'Made by `node tools/proof-basalt-official.mjs`: the real UI modules and stylesheets, served from this folder over',
    '127.0.0.1, driven by a stub bridge in a headless Edge window. Fixture data only: no backend, no engine, no download,',
    'no network beyond the loopback address, and no user data.',
    '',
    '| state | language | window | what it shows | commands the page asked for | file |',
    '|---|---|---|---|---|---|',
    ...rows.map((r) => `| ${r.state} | ${r.lang} | ${r.size} | ${r.what} | ${r.asked || '(none)'} | ${r.file} |`),
    '',
  ].join('\n');
  writeFileSync(path.join(OUT, 'README.md'), log);
  console.log(`${rows.length} screenshots in ${OUT}`);
  ws.close();
} finally {
  edge.kill();
  server.close();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* the browser may still be closing */ }
}
