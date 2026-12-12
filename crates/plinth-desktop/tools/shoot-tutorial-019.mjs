// Run against a custom-protocol mock-backend build. Each window gets its own disposable profile.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = resolve(process.argv[2] || join(WORK, 'tmp', 'tutorial-019'));
mkdirSync(out, { recursive: true });
mkdirSync(join(WORK, 'tmp'), { recursive: true });
const repo = 'Qwen/Qwen3-8B-GGUF', file = 'Qwen3-8B-Q4_K_M.gguf';
const model = { repo, file, name: 'Qwen3 8B', engine: 'llama_cpp', revision: 'main' };
const id = repo + '/main/' + file;
const library = [{ ...model, source: 'download', path: 'library', size_gb: 5, id: repo + '@main',
  files: [{ name: file, id, size_gb: 5, kind: 'model', hash_state: 'ok' }] }];
const old = { done: true, step: 5, choices: { model } };
let port = 9460;
for (const scale of process.argv.includes('--chat-only') ? [] : [1.5, 1]) {
  for (const state of ['fresh', 'existing']) {
    const data = mkdtempSync(join(WORK, 'tmp', 'profile-'));
    if (state === 'existing') {
      writeFileSync(join(data, 'settings.json'), JSON.stringify({ onboarding: old, current_model: model }));
      writeFileSync(join(data, 'library.json'), JSON.stringify(library));
    }
    port++;
    const app = await launch({ data, port });
    const { page } = app;
    const cdp = await page.context().newCDPSession(page);
    page.setDefaultTimeout(20000);
    const click = (s) => page.click(s);
    const pause = () => page.waitForTimeout(420);
    const go = async (path) => { await page.evaluate((p) => window.__plinth.go(p), path); await pause(); };
    try {
      await page.waitForFunction(() => window.__plinth?.S.settings && !window.__plinth.S.libraryIndexing);
      await pause();
      assert.equal(await page.isVisible('#onb'), state === 'fresh');
      await page.evaluate(() => {
        const { api } = window.__plinth;
        window.effects = [];
        const hub = api.hub;
        api.hub = (method, path, ...args) => {
          if (method !== 'GET' && path.startsWith('/models/params')) window.effects.push(path);
          return hub(method, path, ...args);
        };
        for (const name of ['downloadStart', 'run', 'start', 'stop', 'switchTo', 'instancesStart', 'instancesStop', 'instancesRestart', 'chat']) {
          const original = api[name];
          api[name] = (...args) => { window.effects.push(name); return original(...args); };
        }
      });
      for (const lang of ['zh-CN', 'en']) {
        await page.evaluate(async (l) => (await import('./js/main.js')).changeLanguage(l), lang);
        const shot = async (name) => {
          for (const width of scale === 1 ? [1600, 860] : [860]) {
            await cdp.send('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: scale, mobile: false });
            await pause();
            const metrics = await page.evaluate(() => ({
              ratio: devicePixelRatio, overflow: document.documentElement.scrollWidth - innerWidth,
              clipped: [...document.querySelectorAll('#guide-open, #guide button, #onb button, .guide-topics button')]
                .filter((b) => b.getClientRects().length && (b.getBoundingClientRect().right > innerWidth + 1 || b.scrollWidth > b.clientWidth + 2))
                .map((b) => b.textContent),
            }));
            assert.equal(metrics.ratio, scale);
            assert.equal(metrics.overflow, 0);
            assert.deepEqual(metrics.clipped, []);
            console.log(name, lang, width, metrics.ratio);
            const image = await cdp.send('Page.captureScreenshot', { format: 'png', fromSurface: true });
            const png = Buffer.from(image.data, 'base64');
            writeFileSync(join(out, `${name}-${lang}-${width}-${scale * 100}.png`), png);
            assert.equal(png.readUInt32BE(16), width * scale);
          }
        };
        if (state === 'fresh') {
          if (!await page.isVisible('#onb')) await page.evaluate(() => window.__plinth.onboarding.open(0, true));
          await shot('welcome');
          await click('#onb [data-step="find"]');
          await page.waitForSelector('#q.guide-target');
          await shot('find');
          await click('#guide [data-action="guide-focus"]');
          assert.equal(await page.evaluate(() => document.activeElement.id), 'q');
          await click('#guide [data-action="guide-back"]');
          await click('#onb [data-step="import"]');
          await page.waitForSelector('#imp-path.guide-target');
          await page.keyboard.press('Escape');
          await page.waitForSelector('#guide', { state: 'hidden' });
          assert.equal(await page.evaluate(() => document.activeElement.id), 'guide-open');
          await page.evaluate(() => window.__plinth.onboarding.open(0, true));
          await click('#onb [data-step="find"]');
          await page.waitForSelector('#q.guide-target');
          await go('chat');
          assert.equal(await page.evaluate(() => location.hash), '#/chat');
          await page.waitForSelector('#guide', { state: 'hidden' });
          await go('workspace');
          continue;
        }
        await page.evaluate(() => window.__plinth.onboarding.open(0, true));
        await page.waitForSelector('#onb [data-step="library"]');
        await page.keyboard.press('Escape');
        await page.waitForSelector('#onb', { state: 'hidden' });
        await go('help/help');
        assert.equal(await page.locator('.guide-topics button').count(), 7);
        await shot('topics');
        await click('[data-topic="params"]');
        await page.waitForSelector('[data-lib-id] [data-action="asset-params"].guide-target');
        await shot('library');
        await click('.guide-target');
        await page.waitForSelector('#p-preset.guide-target');
        await shot('preset');
        for (const step of ['context', 'file', 'backup']) {
          await click(`#guide [data-step="${step}"]`);
          await page.waitForSelector('.guide-target');
        }
        await page.keyboard.press('Escape');
        await go('help/help');
        await click('[data-topic="connect"]');
        await page.waitForSelector('#h-insapi.guide-target');
        await shot('connect');
        await page.keyboard.press('Escape');
        assert.deepEqual(await page.evaluate(() => window.__plinth.S.settings.onboarding), old);
      }
      assert.deepEqual(await page.evaluate(() => window.effects), []);
      if (state === 'existing' && scale === 1) {
        for (const path of ['workspace', 'instances', 'models/downloaded', 'models/find', 'engines', 'prepare', 'downloads',
          'models/params/' + encodeURIComponent(id), 'chat', 'monitor/live', 'monitor/api', 'monitor/bench', 'monitor/logs', 'settings', 'help/help', 'help/feedback']) {
          await go(path);
          await click('#guide-open');
          await page.waitForSelector('#guide-title');
          await pause();
          assert.equal(await page.locator('.guide-target').count(), 1, path);
          console.log(path, await page.innerText('#guide-title'));
          await page.keyboard.press('Escape');
          await page.waitForSelector('#guide', { state: 'hidden' });
        }
        assert.deepEqual(await page.evaluate(() => window.effects), []);
      }
      assert.deepEqual(app.logs.filter((x) => x.startsWith('[pageerror]')), []);
    } catch (error) {
      console.error(app.logs.slice(-8), await page.evaluate(() => [location.hash, document.body.innerText.slice(0, 450)]));
      throw error;
    } finally { await app.close(); }
  }
}

// A user click in the real composer exercises the mock's asynchronous chat://delta stream.
const data = mkdtempSync(join(WORK, 'tmp', 'chat-'));
writeFileSync(join(data, 'library.json'), JSON.stringify(library));
writeFileSync(join(data, 'instance.json'), JSON.stringify({
  ...model, state: 'running', port: 18081, pid: 4242, vram_mb: 8600, ram_mb: 900,
  ctx: 8192, started_ms: 0, tok_s_hint: 42, message: null,
}));
const app = await launch({ data, port: ++port });
try {
  const { page } = app;
  page.setDefaultTimeout(20000);
  await page.setViewportSize({ width: 860, height: 900 });
  await page.click('#onb [data-step="chat"]');
  await page.waitForSelector('#chat-in.guide-target');
  assert.equal(await page.evaluate(() => window.__plinth.S.chat.messages.length), 0);
  await page.fill('#chat-in', 'Hello');
  await page.click('#chat-send');
  await page.waitForFunction(() => window.__plinth.S.settings.onboarding.done);
  assert.ok(await page.isVisible('#guide [data-step="help"]'));
  await page.waitForFunction(() => {
    const answer = document.querySelector('#chat-list .msg.assistant');
    const bounds = answer?.getBoundingClientRect();
    return answer?.textContent.trim() && bounds.bottom > document.querySelector('#guide').getBoundingClientRect().bottom && bounds.top < innerHeight;
  });
  await page.screenshot({ path: join(out, 'first-reply.png') });
  console.log('PASS first reply', await page.innerText('#guide-title'));
} finally { await app.close(); }
