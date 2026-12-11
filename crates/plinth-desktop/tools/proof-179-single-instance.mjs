// Issue #179, point 3: with "close to tray" on (the default), the X button only hides the window, and a second double-click on
// the shortcut used to start a second plinth-desktop.exe that found port 17870 taken by the first one (the one in the tray) and
// showed "another program holds port 17870" instead of coming back.
//
// This drives the real app, twice, on one throw-away profile and checks what the OS sees: the second process exits 0 by itself,
// the first one's own window comes back from the tray and is the foreground window, and nothing of the person's own profile is
// touched (PLINTH_DATA_DIR points at a scratch folder, PLINTH_LOCK_DIR keeps the model lock files there too).
//
// The rules that can be unit-tested are in `src/single_instance.rs` (`cargo test -p plinth-desktop --lib single_instance`); what
// is here is what needs two processes and a desktop.
//
// Needs a debug build with the UI embedded: cargo build -p plinth-desktop --features custom-protocol
// Usage: node tools/proof-179-single-instance.mjs
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, rmSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const exe = process.env.PLINTH_EXE || path.join(here, '../../../target/debug/plinth-desktop.exe');
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const profile = `${base}/proof-179-profile`;
const other = `${base}/proof-179-profile-b`;
const script = path.join(here, 'win-instance.ps1');
mkdirSync(base, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`);
};

const powershell = (args) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script, ...args], { encoding: 'utf8' }).trim();
/** What Windows says about a process's window: `{ hwnd, visible, iconic, foreground }`, `hwnd` 0 when it has none. */
const probe = (pid) => {
  const out = powershell(['-Action', 'probe', '-ProcessId', String(pid)]);
  const value = out ? JSON.parse(out) : null;
  const one = Array.isArray(value) ? value[0] : value;
  return one ?? { hwnd: 0, visible: false, iconic: false, foreground: false };
};
/** The same WM_CLOSE the window's own X button sends, i.e. the way to the tray. */
const closeWindow = (pid) => powershell(['-Action', 'close', '-ProcessId', String(pid)]);

/** Starts the app on a profile, with the throw-away folders the rest of `tools/` uses. */
function launch(data) {
  const proc = spawn(exe, [], {
    env: { ...process.env, PLINTH_DATA_DIR: data, PLINTH_LOCK_DIR: path.join(data, 'locks'), WEBVIEW2_USER_DATA_FOLDER: path.join(data, 'wv') },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let stderr = '';
  proc.stderr.on('data', (d) => (stderr += d));
  const exited = new Promise((r) => proc.once('exit', (code) => r(code)));
  /** The exit code, or 'still running' after `ms`. */
  const ended = (ms) => Promise.race([exited, sleep(ms).then(() => 'still running')]);
  return { proc, pid: proc.pid, exited, ended, stderr: () => stderr };
}

/** Waits for the app's window to show up, which is the end of its start-up. */
async function shown(pid, ms = 30000) {
  for (let waited = 0; waited < ms; waited += 250) {
    const p = probe(pid);
    if (p.visible) return p;
    await sleep(250);
  }
  return probe(pid);
}

// Best effort: the WebView2 children of a killed app can keep a file open for a while, and a scratch folder left in
// `<WORK>/tmp` is not a failed check (the other proofs clean up because they quit the app through its own interface).
const clean = (d) => {
  try {
    rmSync(d, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
  } catch {
    console.log(`note  the scratch folder stays (a WebView2 child still holds it): ${d}`);
  }
};
for (const d of [profile, other]) clean(d);

// 1. The first start: one Plinth, its window up.
const first = launch(profile);
const start = await shown(first.pid);
check('the first start shows its window', start.visible, `pid ${first.pid}, hwnd ${start.hwnd}`);

// 2. The X button, which with close_to_tray on hides the window and keeps the process (the state #179 starts from).
closeWindow(first.pid);
let hidden = null;
for (let waited = 0; waited < 15000; waited += 250) {
  hidden = probe(first.pid);
  if (!hidden.visible) break;
  await sleep(250);
}
check('the X button hides the window to the tray', !hidden.visible && hidden.hwnd === start.hwnd, `hwnd ${hidden.hwnd}`);
check('and the process is still running, with the gateway', first.proc.exitCode === null, `exit code ${first.proc.exitCode}`);

// 3. The second start, from the tray: it leaves, and the first window comes back in front.
const second = launch(profile);
const secondCode = await second.ended(30000);
check('a second start on the same profile exits by itself', secondCode === 0, `exit code ${JSON.stringify(secondCode)}`);
check('it did not leave a second process behind', second.proc.exitCode !== null, `pid ${second.pid}`);
const back = probe(first.pid);
check('the first window is out of the tray again', back.visible && back.hwnd === start.hwnd, `hwnd ${back.hwnd}, visible ${back.visible}`);
check('and it is the foreground window', back.foreground, `foreground ${back.foreground}, iconic ${back.iconic}`);
check('the second start found the first one (no "did not answer")', !/did not answer/.test(second.stderr()), second.stderr().trim().split('\n')[0] ?? 'no output');

// 4. The same, with the window already visible: still one Plinth, still the same window.
const third = launch(profile);
const thirdCode = await third.ended(30000);
check('a second start while the window is up exits too', thirdCode === 0, `exit code ${JSON.stringify(thirdCode)}`);
const again = probe(first.pid);
check('and the window is the same one, in front', again.visible && again.hwnd === start.hwnd && again.foreground, `hwnd ${again.hwnd}, foreground ${again.foreground}`);

// 5. A different data folder is a different Plinth: the lock is per profile, which is what keeps the throw-away profiles of
//    the other proofs (and a second installation) working while the owner's own Plinth runs.
const side = launch(other);
const sideShown = await shown(side.pid);
check('another data folder starts its own instance', sideShown.visible && side.proc.exitCode === null, `pid ${side.pid}, hwnd ${sideShown.hwnd}`);
check('the first profile is still its own single instance', (await third.ended(0)) === 0 && probe(first.pid).hwnd === start.hwnd);

// 6. Nothing stale after a hard end: the lock goes away with the process, so the next start is a first one again.
first.proc.kill();
await first.exited;
const after = launch(profile);
const afterShown = await shown(after.pid);
check('after the first Plinth is gone, a start is the first one again (no stale lock)', afterShown.visible && after.proc.exitCode === null, `pid ${after.pid}, hwnd ${afterShown.hwnd}`);

for (const app of [after, side]) {
  app.proc.kill();
  await app.exited;
}
// The WebView2 children of a killed app need a moment to let go of the profile folder.
await sleep(2000);
for (const d of [profile, other]) clean(d);

const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);
