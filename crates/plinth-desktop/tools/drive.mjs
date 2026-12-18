// Launches the built app with a throwaway data dir and attaches over the WebView2 debug port.
// Used for smoke runs and screenshots: `node tools/drive.mjs <script.mjs>` imports { launch } from here.
import './clean-logs.mjs'; // everything a proof prints or writes as .txt/.md/.log is scrubbed of LAN addresses, user names and workspace paths
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync, mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
// playwright-core lives in design/mockups (npm i there) or wherever PLINTH_PLAYWRIGHT_FROM points (any file next to its node_modules).
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.join(here, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');
// PLINTH_EXE points the proofs at another build (the installed release exe in proof-install.mjs).
export const exe = process.env.PLINTH_EXE || path.join(here, '../../../target/debug/plinth-desktop.exe');

// Keep the app's own top-level window off-screen without activating it, so a proof does not take over the person's
// screen or focus. Only the window belonging to this spawned process is moved; nothing else is touched.
function keepOffscreen(pid) {
  const ps = `Add-Type @"
using System; using System.Runtime.InteropServices;
public class PlinthProofWindow { [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags); }
"@
for ($i = 0; $i -lt 120; $i++) {
  $p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue
  if (-not $p) { break }
  if ($p.MainWindowHandle -ne 0) { [PlinthProofWindow]::SetWindowPos($p.MainWindowHandle, [IntPtr]::Zero, -30000, -30000, 1000, 620, 0x14) | Out-Null }
  Start-Sleep -Milliseconds 50
}`;
  spawn('powershell', ['-NoProfile', '-NonInteractive', '-Command', ps], { stdio: 'ignore', windowsHide: true });
}

export async function launch({ port = 9222, data, env = {}, offscreen = false } = {}) {
  const base = process.env.PLINTH_TMP || `${WORK}/tmp`;
  mkdirSync(base, { recursive: true });
  const dir = data || mkdtempSync(path.join(base, 'pd-'));
  const proc = spawn(exe, [], {
    // PLINTH_LOCK_DIR: the app's lock files stay in this throw-away folder too, so a proof never adds one to the owner's own
    // %LOCALAPPDATA%\Plinth\locks (every file of a temp library is a new identity, and the folder is otherwise never cleaned)
    env: { ...process.env, PLINTH_DATA_DIR: dir, PLINTH_LOCK_DIR: path.join(dir, 'locks'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`, WEBVIEW2_USER_DATA_FOLDER: path.join(dir, 'wv'), ...env },
    stdio: 'ignore',
  });
  if (offscreen) keepOffscreen(proc.pid);
  let browser;
  for (let i = 0; i < 60; i++) {
    try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`); break; } catch { await new Promise((r) => setTimeout(r, 500)); }
  }
  if (!browser) { proc.kill(); throw new Error('could not attach to the webview'); }
  const ctx = browser.contexts()[0];
  let page = ctx.pages()[0];
  for (let i = 0; i < 20 && !page; i++) { await new Promise((r) => setTimeout(r, 300)); page = ctx.pages()[0]; }
  const logs = [];
  page.on('console', (m) => logs.push(`[${m.type()}] ${m.text()}`));
  page.on('pageerror', (e) => logs.push(`[pageerror] ${e.message}`));
  const close = async (keep = false) => { try { await browser.close(); } catch { /* ignore */ } proc.kill(); await new Promise((r) => setTimeout(r, 400)); if (!keep) try { rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ } };
  return { page, logs, proc, dir, close };
}
