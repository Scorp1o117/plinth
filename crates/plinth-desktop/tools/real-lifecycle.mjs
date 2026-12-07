// Lifecycle and error checks on the real backend, using the profile and library that real-proof-a.mjs left behind:
// close button keeps the app (window hidden, model still served), a killed engine pushes the error state, a restart
// recovers, Quit stops the engine and frees the port; then a busy gateway port and a dead proxy give plain errors.
// Usage: node tools/real-lifecycle.mjs
import { execFileSync } from 'node:child_process';
import { createServer } from 'node:net';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/real');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const profile = `${base}/desk-profile-a`;
const scan = process.env.PLINTH_ENGINE_SCAN || `${WORK_WIN}\\local-inference-manager\\data\\engines`;
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const REPO = 'Qwen/Qwen2.5-0.5B-Instruct-GGUF', FILE = 'qwen2.5-0.5b-instruct-q6_k.gguf';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const alive = (pid) => ps(`if (Get-Process -Id ${pid} -ErrorAction SilentlyContinue) {'yes'} else {'no'}`) === 'yes';
const portOpen = () => ps("if (Get-NetTCPConnection -LocalPort 17870 -State Listen -ErrorAction SilentlyContinue) {'listening'} else {'free'}");
const curlOk = () => { try { return execFileSync('curl.exe', ['-s', '-m', '5', 'http://127.0.0.1:17870/v1/models'], { encoding: 'utf8' }).includes('"object":"list"'); } catch { return false; } };

// ---- phase 1: close, crash, recover, quit
let app = await launch({ data: profile, env: { PLINTH_ENGINE_SCAN: scan } });
let page = app.page;
let inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const waitState = async (want, ms = 90000) => { const end = Date.now() + ms; for (;;) { const s = (await inv('instance_status')).instance; if (s.state === want || Date.now() > end) return s; await sleep(500); } };
await page.waitForTimeout(3000);
await inv('instance_start', { req: { repo: REPO, file: FILE, engine: 'llama_cpp', preset: null } });
let s = await waitState('running');
say('started:', s.state, 'pid', s.pid);
const appPid = app.proc.pid;

// window close button
// the window's close button = WM_CLOSE to the main window
const vis = ps(`Add-Type -Name V -Namespace N -MemberDefinition '[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);[DllImport("user32.dll")] public static extern bool PostMessage(System.IntPtr h, uint m, System.IntPtr w, System.IntPtr l);'; $h=(Get-Process -Id ${appPid}).MainWindowHandle; [N.V]::PostMessage($h,0x10,[IntPtr]::Zero,[IntPtr]::Zero) | Out-Null; Start-Sleep 2; 'window visible after close = ' + [N.V]::IsWindowVisible($h)`);
await sleep(300);
say('after WM_CLOSE: app alive =', alive(appPid), '| win32 visible =', vis, '| page visibility =', await page.evaluate(() => document.visibilityState), '| model state =', (await inv('instance_status')).instance.state, '| gateway answers =', curlOk());

// engine killed from outside
const t1 = Date.now();
ps(`Stop-Process -Id ${s.pid} -Force`);
s = await waitState('error', 30000);
say(`engine killed -> state "${s.state}" after ${((Date.now() - t1) / 1000).toFixed(1)} s | message: ${s.message}`);
say('gateway while crashed answers /v1/models =', curlOk(), '| status:', JSON.stringify(await inv('gateway_status')).slice(0, 200));
// recover
await inv('instance_start', { req: { repo: REPO, file: FILE, engine: 'llama_cpp', preset: null } });
s = await waitState('running');
say('restart after crash:', s.state, 'pid', s.pid, '| gateway answers =', curlOk());
// quit
const t2 = Date.now();
await inv('quit_app');
for (let i = 0; i < 40 && alive(appPid); i++) await sleep(500);
say(`quit_app -> app alive = ${alive(appPid)} after ${((Date.now() - t2) / 1000).toFixed(1)} s | engine alive = ${alive(s.pid)} | port 17870 = ${portOpen()}`);
await app.close(true);

// ---- phase 2: error states
// 2a: gateway port taken by someone else
const blocker = createServer().listen(17870, '127.0.0.1');
await sleep(500);
app = await launch({ data: profile, port: 9223, env: { PLINTH_ENGINE_SCAN: scan } });
page = app.page;
inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
await page.waitForTimeout(3500);
say('port busy -> gateway_status:', JSON.stringify(await inv('gateway_status')));
await inv('instance_start', { req: { repo: REPO, file: FILE, engine: 'llama_cpp', preset: null } });
s = await waitState('error', 30000);
say('port busy -> start gives state', s.state, '| message:', s.message);
await page.evaluate(() => { location.hash = '#/workspace'; });
await page.waitForTimeout(800);
await page.screenshot({ path: `${shots}/err-gateway-port-busy.png` });
blocker.close();
// 2b: dead proxy
await inv('settings_set', { req: { patch: { proxy: 'http://127.0.0.1:9' } } });
const r = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('hub_search', { req: { query: 'Qwen/Qwen2.5-1.5B-Instruct-GGUF', sort: '' } }).then((v) => ({ ok: v.length }), (e) => ({ err: String(e) })));
say('dead proxy -> hub_search:', JSON.stringify(r));
const plan = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('prepare_plan', { req: { repo: 'Qwen/Qwen2.5-1.5B-Instruct-GGUF', file: null, engine: 'llama_cpp', library_root: null } }).then((v) => ({ ok: !!v.id }), (e) => ({ err: String(e) })));
say('dead proxy -> prepare_plan:', JSON.stringify(plan));
await inv('settings_set', { req: { patch: { proxy: '' } } });
await app.close(true);
say('left over: llama-server =', ps("(Get-Process llama-server -ErrorAction SilentlyContinue | Measure-Object).Count"), '| port =', portOpen());
process.exit(0);
