// Issue #219 evidence and the app-level checks a unit test cannot make: the first screen (presets and context length
// visible without expanding), Tab order through every action, the bottom bar not covering the last field, the running
// state (clean and dirty) and the conflict state — each shot in en and zh-CN at 1600x900 and 860x900.
//   node tools/shoot-params-019.mjs <out dir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/params-019`;
mkdirSync(out, { recursive: true });
const ID = 'Qwen/Qwen3-8B-GGUF/main/Qwen3-8B-Q4_K_M.gguf';
const FILE = 'Qwen3-8B-Q4_K_M.gguf';
const enc = encodeURIComponent(ID);
const fileJson = (extra = {}) => JSON.stringify({
  schemaVersion: 1, model: ID, engine: 'llama_cpp', preset: 'balanced', context: 8192, gpu_layers: 28,
  tuning: { cache_type: 'q8_0', flash_attn: true, batch: 256, threads: 8, devices: [0] }, extra_args: ['--temp', '0.7'],
  ...extra,
}, null, 2) + '\n';

let failures = 0;
const check = (name, ok, detail = '') => {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`);
  if (!ok) failures += 1;
};

/** A throw-away data folder holding the model, its launch file and optionally a running instance. */
function seed({ lang = 'en', running = false, file = null } = {}) {
  const dir = path.join(WORK, 'tmp', `params019-${lang}-${running ? 'run' : 'edit'}-${Date.now()}-${Math.random().toString(36).slice(2)}`);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({
    ui_language: lang,
    library_root: path.join(dir, 'library'),
    library_roots: [path.join(dir, 'library')],
    library_root_chosen: true,
    onboarding: { done: true, step: 3, choices: { model: { repo: 'Qwen/Qwen3-8B-GGUF', file: FILE } } },
    mock_fail: '',
  }, null, 2));
  mkdirSync(path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'library.json'), JSON.stringify([{
    id: ID, repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', source: 'download',
    path: path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'),
    files: [{ id: ID, name: FILE, size_gb: 4.92, hash_state: 'ok', kind: 'model' }],
    size_gb: 4.92, added_ms: 0,
  }], null, 2));
  const launchPath = path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main', `${FILE}.launch.json`);
  writeFileSync(launchPath, file || fileJson());
  if (running) {
    writeFileSync(path.join(dir, 'instance.json'), JSON.stringify({
      state: 'running', repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', file: FILE, engine: 'llama_cpp',
      port: 18081, pid: 4242, vram_mb: 8600, ram_mb: 900, ctx: 8192, started_ms: 0, tok_s_hint: 42.0, message: null,
    }));
  }
  return { dir, launchPath };
}

const shot = async (page, name) => { await page.screenshot({ path: path.join(out, `${name}.png`) }); console.log(`shot ${name}.png`); };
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
    gotoInstances: [...document.querySelectorAll('[data-to="instances"]')].length,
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

// ---- one launch per (state, language); each writes its 1600 and 860 shots ----
async function run({ state, lang, port }) {
  const map = {
    normal: () => seed({ lang }),
    advanced: () => seed({ lang }),
    'running-clean': () => seed({ lang, running: true }),
    'running-dirty': () => seed({ lang, running: true }),
    // seeded with the file as it was, then rewritten behind the page's back before the save
    conflict: () => seed({ lang }),
  };
  const { dir, launchPath } = map[state]();
  const app = await launch({ port, data: dir });
  const { page } = app;
  const tag = `${state}-${lang}`;
  try {
    await page.setViewportSize({ width: 1600, height: 900 });
    // the page can still be navigating when the debug port answers: wait for boot, then for the editor's own head
    await page.waitForFunction(() => !!window.__plinth, null, { timeout: 30000 });
    await page.waitForTimeout(400);
    await page.evaluate((h) => { location.hash = h; }, `#/models/params/${enc}`);
    await page.waitForFunction(() => !!document.querySelector('#h-params') && !!document.querySelector('#ctx-num'), null, { timeout: 30000 });
    await page.waitForTimeout(1200);
    await theme(page, 'light');
    await page.waitForTimeout(300);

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

    // ---- the shots: 1600x900 and 860x900 ----
    for (const [w, h] of [[1600, 900], [860, 900]]) {
      await page.setViewportSize({ width: w, height: h });
      await page.waitForTimeout(600);
      if (state === 'normal' || state === 'running-clean' || state === 'running-dirty' || state === 'conflict') {
        await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
        await page.waitForTimeout(300);
      }
      if (state === 'advanced') await page.evaluate(() => document.getElementById('params-file-summary')?.scrollIntoView({ block: 'start' }));
      if (state === 'conflict') await page.evaluate(() => document.getElementById('params-conflict')?.scrollIntoView({ block: 'center' }));
      await page.waitForTimeout(400);
      await shot(page, `params-${state}-${lang}-${w}x${h}`);
      await audit(page, `${state} ${lang} ${w}x${h}`);
    }
  } finally { await app.close?.(); }
}

const ports = { normal: 9296, advanced: 9297, 'running-clean': 9298, 'running-dirty': 9299, conflict: 9300 };
for (const lang of ['en', 'zh-CN']) {
  for (const state of ['normal', 'advanced', 'running-clean', 'running-dirty', 'conflict']) {
    await run({ state, lang, port: ports[state] });
  }
}
console.log(`evidence in ${out}`);
if (failures) { console.log(`${failures} check(s) failed`); process.exit(1); }
console.log('all checks passed');
