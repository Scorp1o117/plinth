// Renders the dialog harness in the Edge on this machine at the CSS viewport sizes the app's window gives at 100, 150 and
// 200% Windows display scaling, and checks that every dialog is inside the window and keeps its title and its footer
// buttons on screen (issue #23). Screenshots of every case land next to the page.
//   node tools/dialog-harness/measure.mjs                       all cases, exit 1 on a failure
//   PLINTH_EDGE=<msedge.exe> HARNESS_DIR=<dir> node tools/...   another Edge, another output folder
import { spawn } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const { HARNESS, OUT } = await import('./build.mjs');
const SHOTS = path.join(OUT, 'shots');
const EDGE = process.env.PLINTH_EDGE || 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe';
const PORT = Number(process.env.HARNESS_PORT || 9411);
mkdirSync(SHOTS, { recursive: true });

const DIALOGS = ['dlg-big', 'dlg-confirm', 'dlg-info', 'dlg-term', 'dlg-model'];
// The app's window is 1280x800 CSS pixels and its minimum is 1024x700 (tauri.conf.json, device-independent pixels, so
// no scaling factor changes them). What a scaling factor does change is how much desktop those pixels get: at 200% a
// 1920x1080 screen is a 960x540 desktop, so the window is bigger than the screen and a maximized (or fitted) window
// leaves 960x540 CSS pixels for a dialog. The cases below are the window at its default size, at its minimum, and
// maximized on the screens people actually run 150% and 200% on. The harness emulates the resulting CSS viewport and the
// same device pixel ratio; it does not move a real window off a real screen.
const VIEWPORTS = [
  { name: '100-normal', w: 1280, h: 800, dsf: 1 },    // 1280x800 at 100%
  { name: '100-min', w: 1024, h: 700, dsf: 1 },       // the window's minimum
  { name: '150-normal', w: 1280, h: 800, dsf: 1.5 },  // 1280x800 at 150%
  { name: '150-max-1080p', w: 1280, h: 720, dsf: 1.5 }, // maximized on 1920x1080 at 150%
  { name: '150-max-1366', w: 911, h: 512, dsf: 1.5 },   // maximized on 1366x768 at 150%
  { name: '200-normal', w: 1280, h: 800, dsf: 2 },    // 1280x800 at 200%
  { name: '200-max-1080p', w: 960, h: 540, dsf: 2 },  // maximized on 1920x1080 at 200%
  { name: '200-max-1440p', w: 1280, h: 720, dsf: 2 }, // maximized on 2560x1440 at 200%
];

const userDir = path.join(OUT, 'edge-profile');
rmSync(userDir, { recursive: true, force: true });
const edge = spawn(EDGE, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${userDir}`,
  '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--window-size=1280,800', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let ws, nextId = 1;
const pending = new Map();
const listeners = new Map();

async function connect() {
  for (let i = 0; i < 60; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      const target = list.find((t) => t.type === 'page');
      if (target) {
        ws = new WebSocket(target.webSocketDebuggerUrl);
        await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
        ws.onmessage = (e) => {
          const m = JSON.parse(e.data);
          if (m.id && pending.has(m.id)) { const { res, rej } = pending.get(m.id); pending.delete(m.id); m.error ? rej(new Error(JSON.stringify(m.error))) : res(m.result); }
          else if (m.method) (listeners.get(m.method) || []).forEach((f) => f(m.params));
        };
        return;
      }
    } catch { /* not up yet */ }
    await sleep(250);
  }
  throw new Error(`no debug target on port ${PORT}: is Edge at ${EDGE}? (set PLINTH_EDGE)`);
}
const send = (method, params = {}) => new Promise((res, rej) => { const id = nextId++; pending.set(id, { res, rej }); ws.send(JSON.stringify({ id, method, params })); });
const on = (ev, f) => { if (!listeners.has(ev)) listeners.set(ev, []); listeners.get(ev).push(f); };
const waitLoad = () => new Promise((res) => { const f = () => { listeners.set('Page.loadEventFired', (listeners.get('Page.loadEventFired') || []).filter((x) => x !== f)); res(); }; on('Page.loadEventFired', f); });
const evaluate = async (expr) => {
  const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails));
  return r.result.value;
};

const results = [];
const records = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };

try {
  await connect();
  await send('Page.enable');
  await send('Runtime.enable');

  for (const vp of VIEWPORTS) {
    await send('Emulation.setDeviceMetricsOverride', { width: vp.w, height: vp.h, deviceScaleFactor: vp.dsf, mobile: false });
    for (const id of DIALOGS) {
      const loaded = waitLoad();
      await send('Page.navigate', { url: `file:///${HARNESS.replace(/\\/g, '/')}?d=${id}` });
      await loaded;
      await evaluate('window.__settle()');
      const m = await evaluate(`window.__measure(${JSON.stringify(id)})`);
      records.push({ id, vp: vp.name, m });

      const tag = `${id} @ ${vp.name} ${vp.w}x${vp.h} css (dsf ${vp.dsf})`;
      check(`${tag}: the dialog box is inside the window`, m.inViewport,
        m.inViewport ? '' : `rect top ${Math.round(m.dialog.top)} bottom ${Math.round(m.dialog.bottom)} left ${Math.round(m.dialog.left)} right ${Math.round(m.dialog.right)}`);
      check(`${tag}: the title is on screen when the dialog opens`, m.titleInView,
        m.title ? `h2 top ${Math.round(m.title.top)} bottom ${Math.round(m.title.bottom)}` : 'no h2');
      check(`${tag}: the footer buttons are on screen without scrolling`, m.buttons.length > 0 && m.buttons.every((b) => b.inViewport),
        m.buttons.map((b) => `"${b.text}" top ${Math.round(b.top)} bottom ${Math.round(b.bottom)} ${b.inViewport ? 'in' : 'OUT'}`).join(' | '));
      check(`${tag}: nothing makes the dialog scroll sideways`, m.scrollW <= m.clientW + 1,
        `scrollW ${m.scrollW} clientW ${m.clientW}${m.widest ? ` widest ${m.widest.sel} ${Math.round(m.widest.w)}px` : ''}`);

      writeFileSync(path.join(SHOTS, `${id}-${vp.name}.png`), Buffer.from((await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false })).data, 'base64'));

      if (m.canScroll) {
        // and with the body scrolled to its end: the window must still hold the box and the buttons
        await evaluate(`window.__scrollToBottom(${JSON.stringify(id)})`);
        await evaluate('window.__settle()');
        const m2 = await evaluate(`window.__measure(${JSON.stringify(id)})`);
        check(`${tag}: after scrolling to the end the dialog is still inside the window`, m2.inViewport,
          m2.inViewport ? '' : `rect top ${Math.round(m2.dialog.top)} bottom ${Math.round(m2.dialog.bottom)}`);
        check(`${tag}: after scrolling to the end the buttons are still on screen`, m2.buttons.every((b) => b.inViewport),
          m2.buttons.map((b) => `"${b.text}" ${b.inViewport ? 'in' : `OUT bottom ${Math.round(b.bottom)}`}`).join(' | '));
        writeFileSync(path.join(SHOTS, `${id}-${vp.name}-scrolled.png`), Buffer.from((await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false })).data, 'base64'));
      }
      console.log(`      dialog ${Math.round(m.dialog.w)}x${Math.round(m.dialog.h)} css px, content ${m.scrollH} css px, scrolls ${m.canScroll}`);
    }
  }
} finally {
  try { await send('Browser.close'); } catch { /* ignore */ }
  edge.kill();
}

writeFileSync(path.join(SHOTS, 'measure.json'), JSON.stringify(records, null, 1));
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed. Screenshots: ${SHOTS}`);
process.exit(failed ? 1 : 0);
