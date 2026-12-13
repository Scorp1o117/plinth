// Run with playwright-core and Edge. No app process or persistent user profile.
// node crates/plinth-desktop/tools/check-studio-anchor.mjs > studio.json
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const { chromium } = createRequire(import.meta.url)('playwright-core');
const ui = fileURLToPath(new URL('../ui/', import.meta.url));
const design = resolve(ui, '../../../design');
const vendor = {
  'vendor/mockup.css': 'mockups/app.css', 'vendor/tokens.css': 'tokens/tokens.css',
  'vendor/sprite.svg': 'icons/sprite.svg', 'vendor/brand/favicon.svg': 'brand/icons/favicon.svg',
};
const origin = 'http://127.0.0.1:3650';
const widths = [760, 899, 900, 901, 1039, 1040, 1041, 1180, 1181, 1280, 1600];
const browser = await chromium.launch({ channel: process.argv[2] || 'msedge' });

async function check(lang, width, reduced) {
  const touch = width === 760;
  const page = await browser.newPage({
    viewport: { width, height: 760 }, hasTouch: touch, reducedMotion: reduced ? 'reduce' : 'no-preference',
  });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(6000);
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    const path = url.pathname.slice(1) || 'index.html';
    const file = Object.hasOwn(vendor, path) ? resolve(design, vendor[path]) : resolve(ui, path);
    if (url.origin !== origin || !(file.startsWith(ui) || file.startsWith(design + sep))) return route.abort();
    return route.fulfill({ path: file });
  });
  await page.addInitScript(language => {
    const settings = { ui_language: language, theme: language === 'en' ? 'dark' : 'light',
      onboarding: { done: true }, presets: {}, network_first_run: { checked_at: 1 }, library_root: 'D:/Demo' };
    const answers = {
      hardware_profile: { gpus: [] }, settings_get: settings, settings_set: settings,
      instance_status: { instance: { state: 'stopped' } },
      gateway_status: { listening: true, base_url: 'http://127.0.0.1:8080/v1' },
      engine_list: [{ id: 'llama_cpp', name: 'llama.cpp' }],
      engine_scan_list: { folders: [], env: [] }, library_list: [], logs_tail: [],
      metrics_snapshot: { available: false }, update_status: { state: 'idle' },
    };
    window.__TAURI__ = {
      core: { async invoke(cmd) { return answers[cmd] ?? []; } },
      event: { async listen() {} },
    };
  }, lang);
  await page.goto(origin + '/?dev#/workspace');
  await page.waitForFunction(() => window.__plinth?.S.settings && !__plinth.S.libraryIndexing);
  const results = await page.evaluate(async () => {
    const { S } = window.__plinth;
    const { notify } = await import('/js/store.js');
    const repo = 'Qwen/Qwen3-8B-GGUF', file = 'Qwen3-8B-Q4_K_M.gguf', engine = 'llama_cpp';
    S.current = { repo, file, engine };
    S.library = [{ id: 'demo', repo, name: 'Qwen3-8B', files: [{ name: file, size_gb: 5.2 }], engine }];
    const main = () => document.getElementById('slab-main');
    const set = state => {
      S.instance = { state, repo, file, engine, name: 'Qwen3-8B', port: 8081, message: 'Demo error' };
      notify('instance');
    };
    const rect = el => el.getBoundingClientRect();
    const issues = new Set();
    let frames = 0, active = 0;
    function sample() {
      frames++;
      const slab = document.getElementById('slab');
      const box = rect(slab), r = rect(main());
      const buttons = [...slab.querySelectorAll('.acts button')];
      for (const button of buttons) {
        const b = rect(button);
        if (b.left < box.left || b.right > box.right || b.bottom > box.bottom ||
            button.scrollWidth > button.clientWidth + 1 || +getComputedStyle(button).opacity === 0 ||
            document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)?.closest('button') !== button) {
          issues.add('hit or overflow ' + button.id);
        }
      }
      const rows = [...slab.children].map(rect).filter(b => b.height);
      if (rows.some((b, i) => i && b.top < rows[i - 1].bottom - 0.5)) issues.add('overlap');
      if (document.activeElement !== main()) issues.add('lost focus');
      active = Math.max(active, slab.getAnimations({ subtree: true }).filter(a => a.id.startsWith('studio:')).length);
      return [(r.left + r.right) / 2, (r.top + r.bottom) / 2, r.left, r.right, r.top, r.bottom, box.height];
    }
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
    set('stopped');
    await document.fonts.ready;
    await new Promise(resolve => setTimeout(resolve, 480));
    main().focus({ preventScroll: true });
    const transitions = [];
    const delta = (a, b) => b.map((v, i) => Math.abs(v - a[i]));
    for (const [state, delay] of [
      ['starting', 440], ['running', 440], ['stopping', 440], ['stopped', 440],
      ['starting', 95], ['running', 105], ['starting', 85], ['running', 95],
      ['stopped', 95], ['starting', 85], ['error', 100], ['stopped', 480],
    ]) {
      const start = await frame(), before = sample();
      set(state);
      const now = sample(), change = delta(before, now);
      let last = now, maximum = change, first;
      do {
        await frame();
        const current = sample(), step = delta(last, current);
        first ??= delta(before, current);
        maximum = maximum.map((v, i) => Math.max(v, step[i]));
        last = current;
      } while (performance.now() < start + delay);
      transitions.push({ state, delay, before, now, change, first, maximum });
    }
    if (document.querySelector('#slab').getAnimations({ subtree: true }).some(a => a.id.startsWith('studio:'))) {
      issues.add('residual animation');
    }
    window.testState = set;
    return { transitions, frames, active, issues: [...issues] };
  });
  await page.evaluate(() => window.testState('running'));
  const order = [];
  for (let i = 0; i < 2; i++) {
    await page.keyboard.press('Tab');
    order.push(await page.evaluate(() => document.activeElement.id));
  }
  // Dispatch against the synchronous box, without Playwright's stability wait.
  async function clickNow(state) {
    const point = await page.evaluate(state => {
      window.testClick = null;
      const t = performance.now();
      window.testState(state);
      const b = document.querySelector('#slab-main').getBoundingClientRect();
      addEventListener('click', e => {
        window.testClick = { id: e.target.closest('button')?.id, trusted: e.isTrusted, elapsed: performance.now() - t };
      }, { once: true, capture: true });
      return [b.x + b.width / 2, b.y + b.height / 2];
    }, state);
    if (touch) await page.touchscreen.tap(...point);
    else await page.mouse.click(...point);
    await page.waitForFunction(() => location.hash !== '#/workspace');
    return page.evaluate(() => ({ ...window.testClick, route: location.hash }));
  }
  const click = await clickNow('starting');
  await page.evaluate(() => window.__plinth.go('workspace'));
  await page.waitForSelector('[data-view=workspace]:not([hidden]) #slab-main');
  await page.waitForTimeout(440);
  const chat = await clickNow('running');
  await page.close();
  return { lang, width, reduced, ...results, order, click, chat, errors };
}

try {
  const runs = [];
  for (const lang of ['en', 'zh-CN']) {
    for (let i = 0; i < widths.length; i += 3) {
      runs.push(...await Promise.all(widths.slice(i, i + 3).map(width => check(lang, width, false))));
    }
    runs.push(await check(lang, 760, true));
  }
  console.log(JSON.stringify(runs, null, 2));
  for (const r of runs) {
    const context = r.lang + ' at ' + r.width;
    assert.deepEqual([...r.errors, ...r.issues], [], context);
    assert.deepEqual(r.order, ['ws-params', 'ws-stop'], context);
    assert.ok(r.click.trusted && r.click.id === 'slab-main' && r.click.route === '#/downloads', context);
    assert.ok(r.chat.trusted && r.chat.id === 'slab-main' && r.chat.route === '#/chat', context);
    if (r.reduced) assert.equal(r.active, 0);
    for (const t of r.transitions) {
      for (const d of [t.change, t.first, t.maximum]) {
        assert.ok(Math.max(...d) <= 1, context + ' ' + t.state + ' ' + d.join(','));
      }
    }
  }
} finally { await browser.close(); }
