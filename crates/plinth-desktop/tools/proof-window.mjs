// The window against the monitor it really starts on (issue #27): the first size is a share of the work area, a remembered
// size comes back but never larger than the work area in front of it, and a size left on a bigger screen is shrunk. Every
// part of the rule is unit-tested in `src/window_fit.rs`; this proof runs the real app, at whatever display scaling the PC
// has, so it is also the check to run on a 150% or 200% screen: the same assertions hold there.
//
// Nothing of the owner's profile is touched: the app starts with PLINTH_DATA_DIR in a throw-away folder.
// Needs a debug build with the UI embedded: cargo build -p plinth-desktop --features custom-protocol
// Usage: node tools/proof-window.mjs
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const data = `${base}/proof-window-profile`;
const state = `${data}/desktop-window.json`;
mkdirSync(base, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`);
};
const near = (a, b, tol = 1.5) => Math.abs(a - b) <= tol;

// The same rule as src/window_fit.rs (MIN, MAX, FIRST_SHARE, CHROME), deliberately repeated here: a proof that quietly
// followed a changed rule would prove nothing. Sizes are logical/CSS pixels, which is what the window and screen report.
const MIN = { w: 720, h: 400 };
const MAX = { w: 1600, h: 1000 };
const SHARE = 0.9;
const CHROME = { w: 16, h: 40 };
const clamp = (v, lo, hi) => Math.min(Math.max(v, lo), hi);
const fitOf = (avail) => ({ w: Math.max(1, avail.w - CHROME.w), h: Math.max(1, avail.h - CHROME.h) });
const minOf = (avail) => {
  const fit = fitOf(avail);
  return { w: Math.min(MIN.w, fit.w), h: Math.min(MIN.h, fit.h) };
};
const firstOf = (avail) => {
  const fit = fitOf(avail);
  const min = minOf(avail);
  return { w: clamp(fit.w * SHARE, min.w, Math.min(MAX.w, fit.w)), h: clamp(fit.h * SHARE, min.h, Math.min(MAX.h, fit.h)) };
};

const measure = (page) =>
  page.evaluate(() => ({
    inner: { w: window.innerWidth, h: window.innerHeight },
    outer: { w: window.outerWidth, h: window.outerHeight },
    at: { x: window.screenX, y: window.screenY },
    avail: { w: window.screen.availWidth, h: window.screen.availHeight },
    scale: window.devicePixelRatio,
  }));

const show = (m) =>
  `screen ${m.avail.w}x${m.avail.h} avail at ${m.scale * 100}%, window ${m.inner.w}x${m.inner.h} inner, ${m.outer.w}x${m.outer.h} outer at ${m.at.x},${m.at.y}`;

/** Starts the app, waits for the first paint (the size is set in setup, before the window is shown), and measures it. */
async function start() {
  const app = await launch({ data });
  const exited = new Promise((r) => app.proc.once('exit', r));
  await app.page.waitForTimeout(1500);
  return { ...app, exited, size: await measure(app.page) };
}

/** Quits the way the tray does, so the size is remembered on the way out. */
async function quit(app) {
  await app.page.evaluate(() => window.__TAURI__.core.invoke('quit_app')).catch(() => {});
  const done = await Promise.race([app.exited.then(() => true), sleep(10000).then(() => false)]);
  await app.close(true);
  return done;
}

const saved = () => JSON.parse(readFileSync(state, 'utf8'));

/**
 * Resizes the real window through Win32, the way a person drags its corner, to an *inner* (client) size in CSS pixels.
 *
 * The PowerShell has to declare itself per-monitor DPI aware first (`SetThreadDpiAwarenessContext`, -4): a DPI-unaware
 * caller's MoveWindow coordinates are virtual pixels, which Windows scales a second time at 150% and 200%, so the window
 * lands a scaling factor away from the size asked for. The title bar and frame are measured on the real window rather than
 * taken from `CHROME`, because a frame does not grow exactly with the display factor either: at 150% the estimate
 * overshoots the minimum by a few pixels, which fails a check that expects the minimum size itself.
 */
function resize(innerCssWidth, innerCssHeight, scale) {
  const width = Math.round(innerCssWidth * scale);
  const height = Math.round(innerCssHeight * scale);
  execFileSync('powershell', ['-NoProfile', '-Command', `
Add-Type -TypeDefinition @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class PWResize {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
  [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
  public static IntPtr Find(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid) return true;
      var sb = new StringBuilder(256); GetWindowText(h, sb, 256);
      if (sb.ToString().EndsWith("Plinth")) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@
[void][PWResize]::SetThreadDpiAwarenessContext([IntPtr](-4))
$p = Get-Process plinth-desktop -ErrorAction Stop | Select-Object -First 1
$h = [PWResize]::Find([uint32]$p.Id)
if ($h -eq [IntPtr]::Zero) { throw 'main window not found' }
$outer = New-Object PWResize+RECT
$client = New-Object PWResize+RECT
if (-not [PWResize]::GetWindowRect($h, [ref]$outer)) { throw 'GetWindowRect failed' }
if (-not [PWResize]::GetClientRect($h, [ref]$client)) { throw 'GetClientRect failed' }
$frameW = ($outer.Right - $outer.Left) - ($client.Right - $client.Left)
$frameH = ($outer.Bottom - $outer.Top) - ($client.Bottom - $client.Top)
[void][PWResize]::MoveWindow($h, 120, 120, ${width} + $frameW, ${height} + $frameH, $true)
`]);
}

rmSync(data, { recursive: true, force: true });
mkdirSync(data, { recursive: true });

// ---- a first start sizes itself from the work area
let app = await start();
const a = app.size;
console.log(show(a));
const first = firstOf(a.avail);
check('the first window is the 90% share of the work area, inside the minimum and the maximum', near(a.inner.w, first.w, 2) && near(a.inner.h, first.h, 2), `${first.w}x${first.h} expected`);
check('the whole first window, title bar included, fits the work area', a.outer.w <= a.avail.w + 0.5 && a.outer.h <= a.avail.h + 0.5, show(a));
check('the title bar is on the screen, not under the taskbar', a.at.y >= 0 && a.at.x >= 0, `at ${a.at.x},${a.at.y}`);
const left = a.inner;
check('quitting exits the app', await quit(app));
const s1 = saved();
check('the size the person left is written next to the settings', near(s1.width, left.w, 2) && near(s1.height, left.h, 2) && s1.maximized === false, `${s1.width}x${s1.height}, maximized ${s1.maximized}`);

// ---- a restart comes back at the remembered size
app = await start();
const b = app.size;
check('a restart comes back at the remembered size', near(b.inner.w, s1.width, 2) && near(b.inner.h, s1.height, 2), show(b));
await quit(app);

// ---- a remembered size from a bigger screen is shrunk to this one
writeFileSync(state, JSON.stringify({ width: 4000, height: 3000, maximized: false }));
app = await start();
const c = app.size;
const fit = fitOf(c.avail);
check('a remembered size larger than the work area comes back as the largest that fits', near(c.inner.w, fit.w, 2) && near(c.inner.h, fit.h, 2), `${fit.w}x${fit.h} expected, ${show(c)}`);
check('and the whole window is still on the screen', c.outer.w <= c.avail.w + 0.5 && c.outer.h <= c.avail.h + 0.5, show(c));
await quit(app);

// ---- a remembered size under the minimum is raised to it
writeFileSync(state, JSON.stringify({ width: 320, height: 240, maximized: false }));
app = await start();
const d = app.size;
const min = minOf(d.avail);
check('a remembered size under the minimum comes back at the minimum', near(d.inner.w, min.w, 2) && near(d.inner.h, min.h, 2), `${min.w}x${min.h} expected, ${show(d)}`);
check('and the minimum still fits the work area', d.outer.w <= d.avail.w + 0.5 && d.outer.h <= d.avail.h + 0.5, show(d));
await quit(app);

// ---- maximized is remembered as a flag, not as the size a maximized window reports
writeFileSync(state, JSON.stringify({ width: 1000, height: 620, maximized: true }));
app = await start();
const e = app.size;
check('a window left maximized comes back maximized', e.outer.w >= e.avail.w - 20 || e.outer.h >= e.avail.h - 20, show(e));
await quit(app);
const s5 = saved();
check('and maximizing does not overwrite the size to come back at', near(s5.width, 1000, 2) && near(s5.height, 620, 2) && s5.maximized === true, `${s5.width}x${s5.height}, maximized ${s5.maximized}`);

// ---- the shell is still usable at the minimum (the side rail and the content, issue #27 requirement 2)
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'light', ui_language: 'en', onboarding: { done: true, step: 8, choices: {} } }));
writeFileSync(state, JSON.stringify({ width: 720, height: 400, maximized: false }));
app = await start();
const f0 = app.size;
// the minimum as a target *inner* size, which is what the app sets; resize() adds this window's own title bar and frame
resize(minOf(f0.avail).w, minOf(f0.avail).h, f0.scale);
await app.page.waitForTimeout(700);
const f = await measure(app.page);
const shell = await app.page.evaluate(() => {
  const rail = document.querySelector('.rail').getBoundingClientRect();
  const main = document.querySelector('#main').getBoundingClientRect();
  const top = document.querySelector('.topbar').getBoundingClientRect();
  return {
    railW: rail.width, railH: rail.height, mainW: main.width, mainH: main.height, topBottom: top.bottom,
    scrollW: document.documentElement.scrollWidth, clientW: document.documentElement.clientWidth,
    page: document.body.innerText.trim().length,
  };
});
await app.page.screenshot({ path: `${base}/window-min.png` });
check('at the minimum the window is the minimum', near(f.inner.w, minOf(f.avail).w, 2) && near(f.inner.h, minOf(f.avail).h, 2), show(f));
check('at the minimum the rail keeps its width and the content keeps room', near(shell.railW, 96, 1) && shell.mainW >= 480 && shell.mainH >= 200, `rail ${shell.railW}, content ${shell.mainW}x${shell.mainH}`);
check('at the minimum nothing overflows sideways', shell.scrollW <= shell.clientW + 1, `scroll ${shell.scrollW} of ${shell.clientW}`);
check('at the minimum the top bar is on screen and the page has text', shell.topBottom > 0 && shell.topBottom < f.inner.h && shell.page > 100, `top bar ends at ${shell.topBottom}, ${shell.page} characters on the page`);
check('and the shell screenshot is saved for the report', true, `${base}/window-min.png`);
await quit(app);

rmSync(data, { recursive: true, force: true });
writeFileSync(`${base}/proof-window.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + '\n');
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);
