// npm install --no-save playwright-core pngjs
// node tools/check-panel-frames.mjs <output directory> [browser channel, default msedge]
// All resources come from this checkout. No app process, user profile or backend is involved.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
const require = createRequire(import.meta.url);
const { chromium } = require('playwright-core');
const { PNG } = require('pngjs');
const out = resolve(process.argv[2] || 'tmp/panel-frames');
mkdirSync(out, { recursive: true });
const ui = fileURLToPath(new URL('../ui/', import.meta.url));
const design = resolve(ui, '../../../design');
const vendor = {
  'vendor/mockup.css': 'mockups/app.css', 'vendor/tokens.css': 'tokens/tokens.css',
  'vendor/sprite.svg': 'icons/sprite.svg', 'vendor/brand/favicon.svg': 'brand/icons/favicon.svg',
};
const browser = await chromium.launch({ channel: process.argv[3] || 'msedge' });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.setDefaultTimeout(4000);
  const errors = [];
  page.on('pageerror', e => { console.error(e); errors.push(e.message); });
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    const path = url.pathname.slice(1) || 'index.html';
    const file = Object.hasOwn(vendor, path) ? resolve(design, vendor[path]) : resolve(ui, path);
    if (url.origin !== 'https://plinth.test' || !(file.startsWith(ui) || file.startsWith(design + sep))) return route.abort();
    return route.fulfill({ path: file });
  });
  await page.addInitScript(() => {
    const settings = { theme: 'light', ui_language: 'en', onboarding: { done: true }, presets: {} };
    const answers = {
      hardware_profile: { gpus: [] }, settings_get: settings, settings_set: settings,
      instance_status: { instance: { state: 'stopped' } }, gateway_status: { listening: false },
      engine_list: [{ id: 'llama_cpp', name: 'llama.cpp' }, { id: 'basalt', name: 'Basalt' }],
      engine_scan_list: { folders: [], env: [] }, library_list: [], logs_tail: [],
      metrics_snapshot: { available: false }, update_status: { state: 'idle' },
    };
    window.events = {};
    window.__TAURI__ = {
      core: { async invoke(cmd, args) {
        if (cmd === 'settings_get') await new Promise(r => { window.finishBoot = r; });
        if (cmd === 'settings_set') return Object.assign(settings, args.req.patch);
        if (cmd === 'feedback_info') return new Promise(resolve => { window.release = () => resolve({ links: {} }); });
        if (cmd in answers) return answers[cmd];
        throw Error('no fixture for ' + cmd);
      } },
      event: { async listen(name, cb) { window.events[name] = payload => cb({ payload }); } },
    };
  });
  await page.goto('https://plinth.test/?noonb#/help');
  await page.waitForSelector('#main[aria-busy=true]');
  assert.equal(await page.locator('#main').evaluate(el => getComputedStyle(el, '::before').content), '"Plinth"');
  await page.screenshot({ path: resolve(out, 'startup.png') });
  await page.waitForFunction(() => !!window.finishBoot);
  await page.evaluate(() => finishBoot());
  await page.waitForSelector('#help-q');
  await page.evaluate(async () => {
    await document.fonts.ready;
    window.framesSeen = [];
    window.shifts = [];
    new PerformanceObserver(list => {
      for (const e of list.getEntries()) shifts.push({ time: e.startTime, value: e.value, input: e.hadRecentInput });
    }).observe({ type: 'layout-shift' });
    function sample() {
      const panels = document.querySelectorAll('.view:not([hidden])');
      const el = panels[0];
      framesSeen.push({ t: performance.now(), panel: el?.dataset.view, count: panels.length,
        group: el?.querySelector('.preferences-group')?.offsetHeight, height: el?.offsetHeight, opacity: el && +getComputedStyle(el).opacity, text: el?.innerText.length });
      requestAnimationFrame(sample);
    }
    sample();
  });
  const cdp = await page.context().newCDPSession(page);
  const pixels = [], timestamps = [];
  cdp.on('Page.screencastFrame', ({ sessionId, data, metadata }) => {
    cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {});
    const buf = Buffer.from(data, 'base64');
    const { width, height, data: rgba } = PNG.sync.read(buf);
    let ink = 0;
    for (let y = Math.ceil(height * .1); y < height; y++) {
      for (let x = Math.ceil(width * .25); x < width; x++) {
        const i = (y * width + x) * 4;
        if (Math.abs(rgba[i] - rgba[rgba.length - 4]) > 50) ink++;
      }
    }
    pixels.push(ink);
    timestamps.push(metadata.timestamp);
    writeFileSync(resolve(out, String(pixels.length).padStart(4, '0') + '.png'), buf);
  });
  await cdp.send('Page.startScreencast', { format: 'png', maxWidth: 640, maxHeight: 400, everyNthFrame: 1 });
  const go = async (path, panel = path.split('/')[0]) => {
    await page.evaluate(path => { location.hash = '#/' + path; }, path);
    await page.waitForSelector('[data-view="' + panel + '"]:not([hidden]) h1');
  };
  const faq = page.locator('[aria-controls=fq-0]');
  await faq.focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('#fq-0').offsetHeight > 5);
  assert.equal(await faq.getAttribute('aria-expanded'), 'true');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(300);
  await page.waitForFunction(() => document.querySelector('#fq-0').offsetHeight === 0);
  await page.locator('#help-q').focus();
  assert(await page.evaluate(async () => {
    const input = document.activeElement;
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    input.value = 'zh';
    input.dispatchEvent(new InputEvent('input', { bubbles: true, isComposing: true }));
    (await import('/js/store.js')).notify('engine');
    const kept = document.activeElement === input && input.isConnected;
    input.value = '';
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    return kept;
  }));
  await page.click('#vt-help-feedback:visible');
  await page.waitForFunction(() => !!window.release);
  await page.waitForTimeout(300);
  assert(await page.isVisible('#help-q'));
  await go('settings');
  await page.evaluate(() => release());
  await page.waitForTimeout(350);
  assert(await page.isVisible('#h-settings'));
  const group = page.locator('.preferences-group').first();
  const full = await group.evaluate(el => el.offsetHeight);
  await group.locator(':scope > summary').click();
  await page.waitForTimeout(350);
  const folded = await group.evaluate(el => el.offsetHeight);
  assert(folded < full);
  const heights = await page.evaluate(() => framesSeen.filter(f => f.panel === 'settings').map(f => f.group));
  assert(heights.some(h => h > folded + 10 && h < full - 10), 'settings must have an intermediate height');
  await page.locator('input[name=theme][value=dark]').evaluate(el => el.click());
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
  await page.waitForTimeout(300);
  await page.locator('input[name=theme][value=light]').evaluate(el => el.click());
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  await page.waitForTimeout(300);
  await page.evaluate(() => {
    const theme = document.querySelector('#btn-theme');
    theme.click();
    theme.click();
    theme.click();
  });
  await page.waitForTimeout(350);
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light');
  const toggle = page.locator('input[data-s=notifications]');
  await toggle.focus();
  await page.keyboard.press('Space');
  await page.waitForFunction(() => document.activeElement.dataset.s === 'notifications' && !document.activeElement.checked);
  await page.waitForTimeout(300);
  await go('engines');
  await page.waitForTimeout(300);
  assert(await page.evaluate(async () => {
    const { S, notify } = await import('/js/store.js');
    S.engines.reverse();
    notify('engine');
    return [...document.querySelectorAll('.engine-list .row')].some(row => row.getAnimations().length);
  }));
  await page.waitForTimeout(300);
  await go('monitor/live');
  await page.waitForTimeout(350);
  assert(await page.evaluate(async () => {
    const live = document.querySelector('#m-live');
    for (let n = 0; n < 4; n++) {
      events['metrics://sample']({ ts_ms: Date.now(), gpus: [], ram: { used_bytes: n * 1048576, total_bytes: 8388608 } });
      await new Promise(r => setTimeout(r, 150));
    }
    return live.isConnected && !live.getAnimations().length;
  }));
  const hint = page.locator('#m-live button[data-action=term]').first();
  await hint.click();
  await page.waitForSelector('#dlg-term[open]');
  await page.keyboard.press('Escape');
  await page.waitForSelector('#dlg-term', { state: 'hidden' });
  assert(await hint.evaluate(el => document.activeElement === el));
  await page.click('#vt-monitor-api');
  await page.waitForSelector('#m-api:visible');
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => document.activeElement.id), 'vt-monitor-api');
  await page.evaluate(() => {
    const { S } = window.__plinth;
    S.instance = { state: 'running', name: 'Fixture', port: 1234 };
    Object.assign(S.chat, { busy: true, id: 'mock', messages: [{ role: 'assistant', content: '', done: false }] });
  });
  await go('chat');
  await page.waitForTimeout(300);
  assert(await page.evaluate(async () => {
    const input = document.querySelector('#chat-in');
    input.focus();
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    input.value = 'draft';
    (await import('/js/store.js')).notify('refresh');
    for (const delta of 'streaming') {
      events['chat://delta']({ id: 'mock', delta });
      events['update://progress']({ pct: .4 });
      await new Promise(requestAnimationFrame);
    }
    events['chat://delta']({ id: 'mock', done: true });
    const kept = input === document.activeElement && document.querySelector('#chat-list').innerText.includes('streaming');
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    await new Promise(requestAnimationFrame);
    return kept && document.activeElement.value === 'draft';
  }));
  await page.evaluate(async () => {
    for (const path of ['settings', 'help', 'engines', 'monitor', 'help']) {
      location.hash = '#/' + path;
      await new Promise(r => setTimeout(r, 55));
    }
  });
  await page.waitForSelector('#help-q:visible');
  await page.goBack();
  await page.waitForSelector('#m-live:visible');
  await page.waitForTimeout(400);
  await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: 'dark' });
  await go('engines');
  assert.equal(await page.locator('[data-view=engines]').evaluate(el => el.getAnimations().length), 0);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.evaluate(() => { document.startViewTransition = undefined; });
  await go('help');
  await page.waitForTimeout(300);
  await page.click('#vt-help-feedback:visible');
  await page.waitForSelector('#fb-what:visible');
  await page.waitForTimeout(300);
  // Send real input at the swap, without locator stability waits. A whole-window
  // snapshot used to swallow this click before the new panel's first paint.
  const point = await page.locator('#guide-open').boundingBox();
  await page.evaluate(() => new Promise(resolve => {
    const target = document.querySelector('[data-view=engines]');
    const observer = new MutationObserver(() => {
      if (target.hidden) return;
      observer.disconnect();
      resolve();
    });
    observer.observe(target, { attributes: true, attributeFilter: ['hidden'] });
    document.querySelector('#guide-open').addEventListener('click', e => { window.trustedGuide = e.isTrusted; }, { once: true });
    location.hash = '#/engines';
  }));
  await page.mouse.click(point.x + point.width / 2, point.y + point.height / 2);
  assert(await page.evaluate(() => window.trustedGuide && !document.querySelector('#guide').hidden));
  await page.keyboard.press('Escape');
  await page.waitForSelector('#guide', { state: 'hidden' });
  await cdp.send('Page.stopScreencast');
  const { samples, shifts } = await page.evaluate(() => ({ samples: framesSeen, shifts }));
  const blank = samples.filter(f => f.count !== 1 || !f.height || !f.text || f.opacity < .5);
  const report = { browser: browser.version(), frames: pixels.length, minInk: Math.min(...pixels),
    samples: samples.length, blank, shifts, errors };
  console.log(JSON.stringify({ ...report, shifts: shifts.filter(e => !e.input) }));
  writeFileSync(resolve(out, 'frames.json'), JSON.stringify({ report, pixels, timestamps, samples }, null, 2));
  assert.deepEqual(errors, []);
  assert.deepEqual(blank, []);
  assert(pixels.length > 30 && report.minInk > 100);
  assert(shifts.every(e => e.input || e.value < .01));
} finally { await browser.close(); }
