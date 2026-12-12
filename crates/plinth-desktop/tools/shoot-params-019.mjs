// Issue #219 evidence and the app-level checks a unit test cannot make: the first screen (presets and context length
// visible without expanding), Tab order through every action, the bottom bar not covering the last field, the running
// state (clean and dirty) and the conflict state — each shot in en and zh-CN at 1600x900 and 860x900.
//   node tools/shoot-params-019.mjs <out dir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { existsSync, readFileSync, readdirSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/params-019`;
mkdirSync(out, { recursive: true });
let failures = 0;
const logLines = [];
const say = (line) => { logLines.push(line); console.log(line); };
const check = (name, ok, detail = '') => {
  say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`);
  if (!ok) failures += 1;
};

// The library rows the evidence uses. `main` holds the default model; the pinned row is the same repo at a fixed
// revision, which is the identity the review's B check is about.
const ID = 'Qwen/Qwen3-8B-GGUF/main/Qwen3-8B-Q4_K_M.gguf';
const FILE = 'Qwen3-8B-Q4_K_M.gguf';
const REPO = 'Qwen/Qwen3-8B-GGUF';
const B_REPO = 'Qwen/Qwen3-4B-GGUF';
const B_FILE = 'Qwen3-4B-Q4_K_M.gguf';
const B_ID = `${B_REPO}/main/${B_FILE}`;
const PIN = 'rev-9f3c8a1';
const Q8 = 'Qwen3-8B-Q8_0.gguf';
const Q4 = 'Qwen3-8B-Q4_K_M.gguf';
const Q8_ID = `${REPO}/${PIN}/${Q8}`;
const enc = encodeURIComponent(ID);
const row = (repo, revision, name, files) => ({ id: `${repo}@${revision}`, repo, name, revision, source: 'download', path: `${repo} ${revision}`, size_gb: 5, added_ms: 0, files: files.map(([f, gb]) => ({ id: `${repo}/${revision}/${f}`, name: f, size_gb: gb, hash_state: 'ok', kind: 'model' })) });
const MAIN_ROW = row(REPO, 'main', 'Qwen3 8B', [[FILE, 4.92]]);
const PIN_ROW = row(REPO, PIN, 'Qwen3 8B', [[Q8, 8.5]]);
const MAIN_Q4_ROW = row(REPO, 'main', 'Qwen3 8B', [[Q4, 5]]);
const B_ROW = row(B_REPO, 'main', 'Qwen3 4B', [[B_FILE, 2.5]]);

const fileJson = (extra = {}) => JSON.stringify({
  schemaVersion: 1, model: ID, engine: 'llama_cpp', preset: 'balanced', context: 8192, gpu_layers: 28,
  tuning: { cache_type: 'q8_0', flash_attn: true, batch: 256, threads: 8, devices: [0] }, extra_args: ['--temp', '0.7'],
  ...extra,
}, null, 2) + '\n';

/** A throw-away data folder: the library rows, the app's current selection, and optionally a running instance. */
function seed({ lang = 'en', running = false, rows = [MAIN_ROW], current = null, file = null } = {}) {
  const dir = path.join(WORK, 'tmp', `params019-${lang}-${Date.now()}-${Math.random().toString(36).slice(2)}`);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({
    ui_language: lang,
    library_root: path.join(dir, 'library'),
    library_roots: [path.join(dir, 'library')],
    library_root_chosen: true,
    current_model: current,
    onboarding: { done: true, step: 3, choices: { model: current || { repo: REPO, file: FILE } } },
    mock_fail: '',
  }, null, 2));
  mkdirSync(path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'library.json'), JSON.stringify(rows, null, 1));
  const launchPath = path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main', `${FILE}.launch.json`);
  writeFileSync(launchPath, file || fileJson());
  if (running) {
    writeFileSync(path.join(dir, 'instance.json'), JSON.stringify(running === true
      ? { state: 'running', repo: REPO, name: 'Qwen3 8B', file: FILE, engine: 'llama_cpp', port: 18081, pid: 4242, vram_mb: 8600, ram_mb: 900, ctx: 8192, started_ms: 0, tok_s_hint: 42.0, message: null }
      : running));
  }
  return { dir, launchPath };
}

const shot = async (page, name) => { await page.screenshot({ path: path.join(out, `${name}.png`) }); say(`shot ${name}.png`); };
const theme = (page, t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);

async function audit(page, label) {
  // Measure at the top of the page: the row audit compares viewport rectangles, and a page scrolled past a screen makes
  // Chromium round each column's boxes to the device pixel on its own, which reads as a 1-2px ragged bottom that is not
  // there (the same page at scrollTop 0 ends on one line).
  await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
  await page.waitForTimeout(300);
  const r = await page.evaluate(AUDIT), f = await page.evaluate(FIT);
  check(`row audit: ${label}`, !r.length, r.join(' | '));
  check(`one-line labels fit: ${label}`, !f.length, f.join(' | '));
}

/** The state the page is in, read from the page itself (not from the script's own idea of it). */
const readState = (page) => page.evaluate(() => {
  const q = (s) => document.querySelector(s);
  const rect = (s) => { const r = q(s)?.getBoundingClientRect(); return r && (r.width || r.height) ? { top: Math.round(r.top), bottom: Math.round(r.bottom) } : null; };
  const bar = rect('#params-save-bar');
  const badge = q('#params-dirty');
  const saver = q('#params-save');
  return {
    barTop: bar?.top ?? null,
    barText: q('#params-bar-state')?.textContent.trim() || '',
    badge: badge?.textContent.trim() || '',
    badgeClass: badge?.className || '',
    saveDisabled: saver?.getAttribute('aria-disabled') === 'true',
    hasStart: !!q('[data-action="params-save-start"]'),
    hasRunningNote: !!q('#params-running'),
    runningNote: q('#params-running')?.textContent.trim() || '',
    applyNote: q('#params-apply-note')?.textContent.trim() || '',
    applyBadge: q('#h-restart')?.parentElement?.querySelector('.badge')?.textContent.trim() || '',
    resolve: [...document.querySelectorAll('[data-action="params-jump-conflict"]')].length,
    foldOpen: !!q('#params-file-fold')?.open,
    foldLabel: q('#params-file-summary')?.textContent.replace(/\s+/g, ' ').trim() || '',
    foldSummary: rect('#params-file-summary'),
    ctx: rect('#ctx-num'),
    preset: rect('#p-preset'),
    path: rect('#params-path'),
    gotoInstances: [...document.querySelectorAll('#params-save-bar [data-to="instances"]')].length,
    advancedJump: !!q('#params-advanced-jump'),
  };
});

/** Tab from the top of the page through every stop, and what the order reaches. */
async function tabOrder(page) {
  await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
  await page.evaluate(() => { const h = document.querySelector('#h-params'); if (h) h.focus(); });
  const seen = [];
  for (let i = 0; i < 70; i++) {
    await page.keyboard.press('Tab');
    const stop = await page.evaluate(() => {
      const a = document.activeElement;
      if (!a || a === document.body) return null;
      return {
        id: a.id || '',
        action: a.dataset?.action || '',
        label: a.id ? `#${a.id}` : a.dataset?.action ? `action:${a.dataset.action}` : `${a.tagName.toLowerCase()}:${(a.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 18)}`,
      };
    });
    if (!stop) break;
    if (seen.length && seen[seen.length - 1].label === stop.label) break; // focus did not move: the ring is closed
    seen.push(stop);
  }
  return seen;
}

/** Scroll to the end and report whether the bar covers the last control in view (fold closed and open). */
async function coverage(page) {
  const res = {};
  for (const open of [false, true]) {
    await page.evaluate((open) => { const f = document.getElementById('params-file-fold'); if (f) f.open = open; }, open);
    await page.waitForTimeout(400);
    await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = m.scrollHeight; });
    await page.waitForTimeout(400);
    res[open ? 'open' : 'closed'] = await page.evaluate(() => {
      const bar = document.querySelector('#params-save-bar').getBoundingClientRect();
      const last = [...document.querySelectorAll('[data-view=params] button, [data-view=params] input, [data-view=params] select, [data-view=params] summary, [data-view=params] [tabindex]')]
        .filter((e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && !e.closest('#params-save-bar') && !e.closest('details:not([open])'); })
        .pop();
      const r = last?.getBoundingClientRect();
      return { barTop: Math.round(bar.top), last: last?.id || last?.tagName.toLowerCase() || '', lastBottom: r ? Math.round(r.bottom) : null, covered: !!(r && r.bottom > bar.top + 1) };
    });
  }
  return res;
}

/** The first-screen and Tab-order requirements, at both widths, on a clean, stopped page. */
async function firstScreenChecks(page, lang) {
  for (const [w, h] of [[1600, 900], [860, 900]]) {
    await page.setViewportSize({ width: w, height: h });
    await page.evaluate(() => { const f = document.getElementById('params-file-fold'); if (f) f.open = false; const m = document.getElementById('main'); m.scrollTop = 0; });
    await page.waitForTimeout(500);
    const s = await readState(page);
    const label = `${lang} ${w}x${h}`;
    // 1. the two choices a person comes for are on the first screen, not behind a fold
    check(`presets and context length are visible without expanding: ${label}`, !!s.ctx && !!s.preset && s.ctx.bottom <= s.barTop && s.preset.bottom <= s.barTop, `ctx=${JSON.stringify(s.ctx)} preset=${JSON.stringify(s.preset)} bar=${s.barTop}`);
    check(`the file/command fold names itself: ${label}`, !!s.foldLabel && s.foldLabel.includes(lang === 'en' ? 'Advanced' : '高级') && !s.foldOpen, s.foldLabel);
    check(`the JSON path is not drawn on the first screen: ${label}`, !s.path, JSON.stringify(s.path));
    check(`the first screen offers a way to the file and command: ${label}`, s.advancedJump, 'a head shortcut while the fold is collapsed');
    // 4. the bar is reachable by Tab, and nothing focusable comes after its last action
    const order = await tabOrder(page);
    const barActs = await page.evaluate(() => [...document.querySelectorAll('#params-save-bar [data-action]')].map((e) => e.dataset.action));
    const reached = (a) => order.some((o) => o.action === a);
    check(`Tab reaches every action in the bar: ${label}`, barActs.every(reached), `${barActs.filter((a) => !reached(a)).join(',')} missing from ${order.length} stops: ${order.map((o) => o.label).join(' | ')}`);
    check(`the save-bar's last action is the last tab stop: ${label}`, order[order.length - 1]?.action === barActs[barActs.length - 1], order[order.length - 1]?.label || 'none');
    check(`Tab reaches the file/command fold: ${label}`, order.some((o) => o.id === 'params-file-summary'), '');
    if (lang === 'en') {
      // 4. the bar never sits on the last field, with the fold closed and open
      const cov = await coverage(page);
      check(`the save bar does not cover the last field, fold closed: ${label}`, !cov.closed.covered, JSON.stringify(cov.closed));
      check(`the save bar does not cover the last field, fold open: ${label}`, !cov.open.covered, JSON.stringify(cov.open));
    }
  }
}

// ---- the states the review asked for, and the four shapes of page the editor has to survive ----
const SELECTION = { repo: REPO, file: FILE, engine: 'llama_cpp', revision: 'main' };
const SELECTION_Q8 = { repo: REPO, file: Q8, engine: 'llama_cpp', revision: PIN };
const SELECTION_Q4 = { repo: REPO, file: Q4, engine: 'llama_cpp', revision: 'main' };
const STATES = {
  predownload: { seed: (lang) => seed({ lang, current: { repo: 'Qwen/Qwen2.5-0.5B-Instruct-GGUF', file: 'Qwen2.5-0.5B-Instruct-Q4_K_M.gguf', engine: 'llama_cpp' }, rows: [] }), sizes: [[980, 900]], hash: '#/prepare/config' },
  recovery: { seed: (lang) => seed({ lang, current: SELECTION, file: '{"schemaVersion":' }), sizes: [[980, 900]] },
  normal: { seed: (lang) => seed({ lang, current: SELECTION }), sizes: [[1600, 900], [860, 900]] },
  advanced: { seed: (lang) => seed({ lang, current: SELECTION }), sizes: [[1600, 900], [860, 900]] },
  'running-clean': { seed: (lang) => seed({ lang, current: SELECTION, running: true }), sizes: [[1600, 900], [860, 900]] },
  'running-dirty': { seed: (lang) => seed({ lang, current: SELECTION, running: true }), sizes: [[1600, 900], [860, 900]] },
  // seeded with the file as it was, then rewritten behind the page's back before the save
  conflict: { seed: (lang) => seed({ lang, current: SELECTION }), sizes: [[1600, 900], [860, 900]] },
  // A: the engine holds Qwen3 8B and the page is opened for another model. Shot at 860x900 with a 150% device scale.
  'other-running': {
    seed: (lang) => seed({ lang, rows: [MAIN_ROW, B_ROW], current: SELECTION, running: true }),
    sizes: [[860, 900]], scale: 1.5, hash: `#/models/params/${encodeURIComponent(B_ID)}`, suffix: '-150pct',
  },
  // B: a fixed revision's Q8, on a cold start (the selection is the pinned Q8) and after a Q4 row landed in front of it.
  'pinned-q8': {
    seed: (lang) => seed({
      lang,
      rows: [MAIN_Q4_ROW, PIN_ROW],
      current: SELECTION_Q8,
      // the pinned model has its own launch file, so the page has a file to read (and names the pinned stream in it)
      file: JSON.stringify({ schemaVersion: 1, model: Q8_ID, engine: 'llama_cpp', context: 16384 }, null, 2) + '\n',
    }),
    sizes: [[1600, 900]], hash: '#/prepare/config',
  },
  'pinned-q8-after-q4': {
    seed: (lang) => seed({ lang, rows: [MAIN_Q4_ROW, PIN_ROW], current: SELECTION_Q4 }),
    sizes: [[1600, 900]], hash: `#/models/params/${encodeURIComponent(Q8_ID)}`,
  },
};

// ---- one launch per (state, language); each writes its shots ----
/** The app, booted. A launch that never reaches the interface is retried once: on Windows a second instance can take
 *  the WebView2 folder of a just-closed one, and an evidence run must not stop on that. */
async function openApp(port, dir, extra) {
  let lastError = null;
  for (let attempt = 1; attempt <= 2; attempt++) {
    const app = await launch({ port, data: dir, env: extra });
    try {
      await app.page.waitForFunction(() => !!window.__plinth, null, { timeout: 20000 });
      return app;
    } catch (e) {
      lastError = e;
      await app.close?.();
    }
  }
  throw lastError;
}

async function run({ state, lang, port }) {
  const meta = STATES[state];
  const { dir, launchPath } = meta.seed(lang);
  const scale = meta.scale || 1;
  const extra = scale === 1 ? {} : { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --force-device-scale-factor=${scale}` };
  const app = await openApp(port, dir, extra);
  const { page } = app;
  const tag = `${state}-${lang}`;
  try {
    await page.setViewportSize({ width: meta.sizes[0][0], height: meta.sizes[0][1] });
    await page.waitForTimeout(400);
    await page.evaluate((h) => { location.hash = h; }, meta.hash || `#/models/params/${enc}`);
    if (state === 'predownload') {
      await page.waitForSelector('[data-view=tuning]:visible #ctx-num', { timeout: 10000 });
      await page.fill('[data-view=tuning] #ctx-num', '4096');
      await page.press('[data-view=tuning] #ctx-num', 'Tab');
      await page.click('[data-view=tuning] [data-action="tune-save"]');
      await page.waitForFunction(() => {
        const s = window.__plinth.S;
        return s.settings.presets?.[s.current.repo]?.[s.current.file]?.ctx === 4096;
      });
      check(`${tag}: the pre-download preset editor is reachable`, await page.isVisible('[data-view=tuning] [data-action="tune-save"]'));
      return;
    }
    try {
      await page.waitForFunction(() => !!document.querySelector('#h-params') && !!document.querySelector('#ctx-num'), null, { timeout: 15000 });
    } catch (e) {
      const dbg = await page.evaluate(() => ({ hash: location.hash, cur: window.__plinth?.S.current, lib: (window.__plinth?.S.library || []).map((r) => [r.repo, r.revision, (r.files || []).map((f) => f.name)]), page: document.querySelector('[data-view=params]')?.innerHTML.slice(0, 300) }));
      console.log('DEBUG', tag, JSON.stringify(dbg, null, 1));
      throw e;
    }
    await page.waitForTimeout(1200);
    await theme(page, 'light');
    await page.waitForTimeout(300);

    if (state === 'recovery') {
      // Redact only the temporary data root in evidence. Assertions below use the actual on-disk paths.
      const recoveryShot = async (name) => {
        const target = page.locator('#params-problem .mono, #params-backup .mono').first();
        const text = await target.textContent();
        await target.evaluate((el, root) => { el.textContent = el.textContent.replace(root, '<temp>'); }, path.normalize(app.dir));
        try { await shot(page, name); }
        finally { await target.evaluate((el, original) => { el.textContent = original; }, text); }
      };
      const reset = '#params-problem [data-action="params-backup-reset"]';
      const dir = path.dirname(launchPath);
      const backups = () => readdirSync(dir).filter((f) => f.endsWith('.json.bak'));
      const original = readFileSync(launchPath);
      await page.waitForSelector(reset);
      await recoveryShot(tag + '-unreadable');
      await page.focus('#params-problem [data-action="params-reveal"]');
      for (const action of ['params-reload', 'params-backup-reset']) {
        await page.keyboard.press('Tab');
        check(`${tag}: Tab reaches ${action}`, await page.evaluate((a) => document.activeElement.dataset.action === a, action));
      }
      await page.keyboard.press('Enter');
      await page.waitForSelector('#dlg-confirm[open]');
      await page.keyboard.press('Escape');
      await page.waitForSelector('#dlg-confirm[open]', { state: 'hidden' });
      check(`${tag}: cancel leaves the bytes intact`, readFileSync(launchPath).equals(original) && !backups().length);
      await page.click(reset);
      await page.waitForSelector('#dlg-confirm[open]');
      const changed = Buffer.from(fileJson({ context: 1 }));
      writeFileSync(launchPath, changed);
      await page.click('#dc-ok');
      await page.waitForSelector(reset, { state: 'detached' });
      check(`${tag}: a later edit stops recovery`, readFileSync(launchPath).equals(changed) && !backups().length);
      await page.click('#params-problem [data-action="params-reload"]');
      await page.click(reset);
      await page.click('#dc-ok');
      await page.waitForSelector('#params-backup');
      const backup = backups()[0];
      check(`${tag}: reset backs up the exact bytes and names the backup`, !existsSync(launchPath) && backups().length === 1 &&
        readFileSync(path.join(dir, backup)).equals(changed) && (await page.textContent('#params-backup')).includes(backup));
      await recoveryShot(tag + '-restored');
      await page.selectOption('#p-preset', 'long_context');
      writeFileSync(launchPath, original);
      await page.click('#params-save');
      await page.click('[data-action="params-backup-replace"]');
      await page.click('#dc-ok');
      await page.waitForSelector('#params-backup');
      check(`${tag}: replace keeps both backups and saves the draft`, backups().length === 2 &&
        backups().some((f) => readFileSync(path.join(dir, f)).equals(original)) &&
        JSON.parse(readFileSync(launchPath, 'utf8')).preset === 'long_context');
      return;
    }

    if (state === 'advanced') {
      // the way in is the head's own shortcut, from the top of the page
      await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
      await page.waitForTimeout(300);
      const jump = await readState(page);
      check(`${tag}: the head carries a shortcut to the file and the command`, jump.advancedJump, '');
      await page.click('#params-advanced-jump');
      await page.waitForTimeout(800);
      const shown = await page.evaluate(() => {
        const r = document.querySelector('#params-file-summary')?.getBoundingClientRect();
        return { open: !!document.querySelector('#params-file-fold')?.open, top: r ? Math.round(r.top) : null, visible: !!r && r.width > 0 && r.top >= 0 && r.top < window.innerHeight };
      });
      check(`${tag}: one click opens the fold and puts it on screen`, shown.open && shown.visible, JSON.stringify(shown));
    }
    if (state === 'running-dirty') {
      // a real change through the preset picker: the bar has to leave "clean" and offer saving for the next start
      await page.selectOption('#p-preset', 'long_context');
      await page.waitForTimeout(500);
    }
    if (state === 'conflict') {
      // someone edits the file outside Plinth, then the page saves: the fingerprint no longer matches
      writeFileSync(launchPath, fileJson({ context: 4096, extra_args: ['--temp', '0.9'] }));
      await page.evaluate(() => {
        const n = document.getElementById('ctx-num');
        n.value = '16384';
        n.dispatchEvent(new Event('input', { bubbles: true }));
        n.dispatchEvent(new Event('change', { bubbles: true }));
      });
      await page.waitForTimeout(500);
      await page.click('#params-save').catch(() => {});
      await page.waitForTimeout(3600);
      await page.evaluate(() => document.getElementById('params-conflict')?.scrollIntoView({ block: 'center' }));
      await page.waitForTimeout(400);
    }

    // ---- the state's own requirements, read from the page ----
    const s = await readState(page);
    const en = lang === 'en';
    if (state === 'normal') {
      check(`${tag}: a stopped model keeps the black Save and start`, s.hasStart, s.barText);
      check(`${tag}: no running note while nothing runs`, !s.hasRunningNote, '');
      check(`${tag}: no conflict action on a clean page`, s.resolve === 0, '');
      await firstScreenChecks(page, lang);
    }
    if (state === 'advanced') {
      const inside = await page.evaluate(() => ({
        path: !!document.querySelector('#params-file-fold #params-path'),
        reset: !!document.querySelector('#params-file-fold [data-action="params-reset"]'),
        cmd: !!document.querySelector('#params-file-fold #h-cmd'),
        copy: !!document.querySelector('#params-file-fold [data-action="params-copy"]'),
      }));
      check(`${tag}: the path, the reset and the command all sit inside the one fold`, inside.path && inside.reset && inside.cmd && inside.copy, JSON.stringify(inside));
      const marks = await page.evaluate(() => ({
        pathInFold: !!document.querySelector('#params-file-fold #params-path'),
        cmdInFold: !!document.querySelector('#params-file-fold #h-cmd'),
        resetInFold: !!document.querySelector('#params-file-fold [data-action="params-reset"]'),
      }));
      check(`${tag}: the fold holds the path, the reset and the command`, marks.pathInFold && marks.cmdInFold && marks.resetInFold, JSON.stringify(marks));
    }
    if (state === 'running-clean') {
      check(`${tag}: no Save and start while the model is running`, !s.hasStart, '');
      check(`${tag}: the bar never offers a black primary action`, await page.evaluate(() => !document.querySelector('#params-save-bar .btn-primary, .save-bar .btn-primary')), '');
      check(`${tag}: the save is named for the next start`, (await page.evaluate(() => document.querySelector('#params-save')?.textContent.trim())) === (en ? 'Save for the next start' : '保存到下次启动'), '');
      check(`${tag}: the bar names the port the model serves on`, s.barText.includes('18081'), s.barText);
      check(`${tag}: the running note is on the page and names the port`, s.hasRunningNote && s.runningNote.includes('18081'), s.runningNote);
      check(`${tag}: the apply card says a restart is what applies it`, s.applyBadge === (en ? 'Restart needed' : '需要重启'), s.applyBadge);
      check(`${tag}: a pointer to the restart on Instances`, s.gotoInstances === 1, String(s.gotoInstances));
      check(`${tag}: saving while clean is nothing to press, not a start`, s.saveDisabled, '');
    }
    if (state === 'running-dirty') {
      check(`${tag}: the change is unsaved`, !s.saveDisabled, s.barText);
      check(`${tag}: the bar says where the change goes`, s.barText.includes(en ? 'next start' : '下次启动'), s.barText);
      check(`${tag}: still no Save and start`, !s.hasStart, '');
      check(`${tag}: the save on the bar is not the black action`, await page.evaluate(() => {
        const b = document.querySelector('#params-save');
        return !!b && !b.classList.contains('btn-primary');
      }), '');
      check(`${tag}: nothing started the engine while the preset changed`, !s.hasStart && (await page.evaluate(() => location.hash)).includes('models/params'), 'no start action, the page stayed where it was');
    }
    if (state === 'conflict') {
      check(`${tag}: the conflict is shown`, s.badge === (en ? 'Conflict' : '冲突'), s.badge);
      check(`${tag}: the state badge is not the green Saved`, !/sage/.test(s.badgeClass) && !/Saved|已保存/.test(s.badge), `${s.badgeClass} / ${s.badge}`);
      check(`${tag}: saving is blocked`, s.saveDisabled, '');
      check(`${tag}: the bar states the reason`, s.barText === (en ? 'The launch file changed outside Plinth. Saving is blocked until you choose a version.' : '启动文件在 Plinth 之外被修改，选好版本之前不能保存。'), s.barText);
      check(`${tag}: the resolution action is in the head and in the bar`, s.resolve === 2, String(s.resolve));
      // the jump is persistent: from the bottom of the page one click puts the notice back in view
      const jump = await page.evaluate(async () => {
        const m = document.getElementById('main');
        m.scrollTop = m.scrollHeight;
        const btn = document.querySelector('#params-resolve');
        if (!btn) return null;
        btn.click();
        await new Promise((r) => setTimeout(r, 500));
        const n = document.querySelector('#params-conflict')?.getBoundingClientRect();
        return n ? { top: Math.round(n.top), visible: n.top >= 0 && n.bottom <= window.innerHeight } : null;
      });
      check(`${tag}: the jump action brings the conflict back into view`, !!jump && jump.visible, JSON.stringify(jump));
    }

    if (state === 'other-running') {
      // A: what the app itself says about the model that is running, before anything else on this page is touched.
      const quiet = async (label) => {
        const st = await page.evaluate(() => {
          const i = window.__plinth?.S.instance || {};
          const c = window.__plinth?.S.current || {};
          return { state: i.state, port: i.port, repo: i.repo, file: i.file, curRepo: c.repo, curFile: c.file };
        });
        check(`${label}: the running model is untouched`, st.state === 'running' && st.port === 18081 && st.repo === REPO, JSON.stringify(st));
        check(`${label}: the app's current model was not rewritten`, st.curRepo === REPO && st.curFile === FILE, `${st.curRepo} / ${st.curFile}`);
      };
      await quiet(`${tag}: after opening another model's page`);
      const page1 = await page.evaluate(() => ({
        name: document.querySelector('#h-params')?.closest('.page-head')?.querySelector('.t-eyebrow')?.textContent.trim() || '',
        other: document.querySelector('#params-other-running')?.textContent.replace(/\s+/g, ' ').trim() || '',
        bar: document.querySelector('#params-bar-state')?.textContent.trim() || '',
        starts: document.querySelectorAll('[data-action="params-save-start"], [data-action="ins-start"], [data-action="ins-stop"]').length,
        primaries: document.querySelectorAll('#params-save-bar .btn-primary, [data-view=params] .btn-primary').length,
        instancesLink: document.querySelectorAll('#params-save-bar [data-to="instances"]').length,
      }));
      check(`${tag}: the page is the other model's own`, page1.name.includes(B_FILE), page1.name);
      check(`${tag}: the page says the engine is holding another model`, !!page1.other && page1.other.includes('Qwen3 8B') && page1.other.includes('18081'), page1.other);
      check(`${tag}: the bar names the running model and its port`, page1.bar.includes('Qwen3 8B') && page1.bar.includes('18081'), page1.bar);
      check(`${tag}: no start or stop is reachable from this page`, page1.starts === 0, String(page1.starts));
      check(`${tag}: and no black primary action either`, page1.primaries === 0, String(page1.primaries));
      check(`${tag}: the way to the running model's controls is named`, page1.instancesLink === 1, String(page1.instancesLink));
      // Tab order: every action in the bar is reachable, and nothing that would move the engine is among them.
      const order = await tabOrder(page);
      const barActs = await page.evaluate(() => [...document.querySelectorAll('#params-save-bar [data-action]')].map((e) => e.dataset.action));
      check(`${tag}: Tab reaches every action in the bar`, barActs.every((a) => order.some((o) => o.action === a)), `${barActs.join(',')} in ${order.length} stops`);
      check(`${tag}: Enter on a focused, disabled control moves nothing`, await (async () => {
        await page.evaluate(() => document.querySelector('#params-save')?.focus());
        const hash = await page.evaluate(() => location.hash);
        await page.keyboard.press('Enter');
        await page.waitForTimeout(900);
        const st = await page.evaluate(() => ({ h: location.hash, inst: window.__plinth.S.instance.state, port: window.__plinth.S.instance.port }));
        return st.h === hash && st.inst === 'running' && st.port === 18081;
      })(), 'the save is aria-disabled and asking it for nothing starts or stops no engine');
      await quiet(`${tag}: after Tab and Enter`);
    }
    if (state === 'pinned-q8' || state === 'pinned-q8-after-q4') {
      // B: the identity the page draws must be the id in its address, all the way down to the launch request.
      const b = await page.evaluate(() => {
        // The panel must be read as the panel: the hidden views of the shell are in the same document.
        const v = document.querySelector('[data-view="params"]');
        return {
          title: v?.querySelector('.t-eyebrow')?.textContent.trim() || '',
          path: v?.querySelector('#params-path')?.textContent.trim() || '',
          cmd: v?.querySelector('pre.code')?.textContent || '',
          entry: v?.querySelector('#h-params')?.closest('.page-head')?.querySelector('.t-eyebrow')?.textContent.trim() || '',
        };
      });
      check(`${tag}: the title names the pinned Q8 file`, b.title.includes(Q8), b.title);
      check(`${tag}: never the Q4 sibling`, !/Q4_K_M/.test(b.title + b.cmd), 'no Q4 in the title or the command');
      check(`${tag}: the command launches the Q8 file`, b.cmd.includes(`"${Q8}"`), b.cmd.slice(0, 120));
      check(`${tag}: the file it reads is the pinned id's own`, b.path.endsWith(`${Q8}.launch.json`), b.path.split(/[\/]/).slice(-2).join('/'));
    }

    // ---- the shots: the sizes this state asks for ----
    for (const [w, h] of meta.sizes) {
      await page.setViewportSize({ width: w, height: h });
      await page.waitForTimeout(600);
      if (state !== 'advanced') {
        await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
        await page.waitForTimeout(300);
      }
      if (state === 'advanced') await page.evaluate(() => document.getElementById('params-file-summary')?.scrollIntoView({ block: 'start' }));
      if (state === 'conflict') await page.evaluate(() => document.getElementById('params-conflict')?.scrollIntoView({ block: 'center' }));
      await page.waitForTimeout(400);
      await shot(page, `params-${state}-${lang}-${w}x${h}${meta.suffix || ''}`);
      await audit(page, `${state} ${lang} ${w}x${h}`);
    }
  } finally { await app.close?.(); }
}

// An optional third argument runs a subset while a review is being worked on: `--states other-running,pinned-q8`.
const only = (() => { const i = process.argv.indexOf('--states'); return i >= 0 ? new Set(String(process.argv[i + 1] || '').split(',')) : null; })();
const ALL = ['normal', 'advanced', 'running-clean', 'running-dirty', 'conflict', 'other-running', 'pinned-q8', 'pinned-q8-after-q4', 'recovery', 'predownload'];
// One debug port per (state, language): a reused port can still be bound by WebView2 of the app that just closed,
// and a run that attaches to that stale browser would drive the previous window (its own data folder and language).
const LANGS = ['en', 'zh-CN'];
for (let si = 0; si < ALL.length; si++) {
  const state = ALL[si];
  if (only && !only.has(state)) continue;
  for (let li = 0; li < LANGS.length; li++) {
    await run({ state, lang: LANGS[li], port: 9296 + si * 2 + li });
  }
}
say(`evidence in ${out}`);
if (failures) say(`${failures} check(s) failed`);
else say('all checks passed');
writeFileSync(path.join(out, 'checks.txt'), logLines.join(String.fromCharCode(10)) + String.fromCharCode(10));

if (failures) process.exitCode = 1;
