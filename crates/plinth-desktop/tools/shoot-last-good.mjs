// Full web UI, with an in-memory Tauri fixture. No app, library, network or engine required.
// PLINTH_PLAYWRIGHT_FROM points to a package.json with playwright-core available.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const ui = fileURLToPath(new URL('../ui/', import.meta.url));
const out = fileURLToPath(new URL('../../../docs/evidence/last-good-0110/', import.meta.url));
const require = createRequire(process.env.PLINTH_PLAYWRIGHT_FROM || path.resolve(ui, '../../../design/mockups/package.json'));
const { chromium } = require('playwright-core');
const browser = await chromium.launch({ channel: process.env.PLINTH_BROWSER || 'msedge', headless: true });
mkdirSync(out, { recursive: true });
try {
  for (const [width, lang] of [[1600, 'en'], [860, 'zh-CN']]) {
    const page = await browser.newPage({ viewport: { width, height: 900 }, reducedMotion: 'reduce' });
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    page.setDefaultTimeout(5000);
    await page.route('**/*', (r) => {
      const url = new URL(r.request().url());
      const file = path.resolve(ui, '.' + decodeURIComponent(url.pathname));
      if (url.hostname !== '127.0.0.1' || !file.startsWith(ui)) return r.abort();
      return r.fulfill({ path: file });
    });
    await page.addInitScript((lang) => {
      const repo = 'local/Qwen3-8B';
      const files = ['Qwen3-8B-Q4_K_M.gguf', 'Qwen3-8B-Q8_0.gguf'].map((name, i) => ({
        id: `${repo}/imported/${name}`, name, kind: 'model', hash_state: 'ok', size_gb: i ? 8.5 : 4.8,
      }));
      const settings = { ui_language: lang, onboarding: { done: true }, theme: 'light', library_root: 'D:/Plinth' };
      window.calls = [];
      let pending = null;
      window.__TAURI__ = { event: { listen: async () => () => {} }, core: { invoke: async (cmd, { req }) => {
        switch (cmd) {
          case 'settings_get': case 'settings_set': return settings;
          case 'hardware_profile': return { gpus: [], volumes: [] };
          case 'instance_status': return { instance: { state: 'stopped' } };
          case 'gateway_status': return { running: true, port: 8080 };
          case 'engine_list': case 'logs_tail': return [];
          case 'engine_scan_list': return { folders: [], env: [] };
          case 'library_list': return [{ repo, files, id: repo + '@imported', name: 'Qwen3-8B', source: 'import',
            path: 'D:/Plinth/models/' + repo + '/imported', size_gb: 13.3 }];
          case 'last_good_config':
            window.calls.push(req);
            if (req.model !== files[0].id) return { status: 'empty' };
            if (req.engine !== 'llama_cpp') return { status: 'damaged' };
            if (req.action === 'undo') { pending = null; return { status: 'undone' }; }
            if (req.action === 'apply') { pending = req.token; return { status: 'staged', pending }; }
            return { status: pending ? 'staged' : 'preview', ready_ms: new Date(2026, 11, 11, 18, 22).getTime(),
              token: 'fixture', pending, current: { context: 32768, gpu_layers: 32, batch: 1024, parallel: 1, flash_attn: false },
              saved: { context: 8192, gpu_layers: 24, batch: 512, parallel: 1, flash_attn: true, cache_type: 'q8_0' } };
          default: return null;
        }
      } } };
    }, lang);
    await page.goto('http://127.0.0.1/index.html?still&noonb#/models/downloaded');
    const open = page.locator('[data-action="asset-last-good"]');
    await open.scrollIntoViewIfNeeded();
    await page.evaluate(() => document.fonts.ready);
    const shot = (name) => page.screenshot({ path: path.join(out, `${name}-${width}x900-${lang}.png`), animations: 'disabled' });
    await shot('detail');
    const dialog = page.locator('#dlg-last-good');
    const confirm = dialog.locator('[data-confirm]');
    await open.click();
    await confirm.waitFor();
    assert.equal(await dialog.locator('tbody tr').count(), 5);
    assert.ok(await dialog.evaluate((d) => d.scrollWidth <= d.clientWidth && d.scrollHeight <= d.clientHeight));
    await shot('preview');
    await dialog.locator('[name=file]').selectOption('1');
    assert.ok(await confirm.isHidden());
    await dialog.locator('[name=file]').selectOption('0');
    await dialog.locator('[name=engine]').selectOption('strata');
    assert.ok(await confirm.isHidden());
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'detached' });
    assert.ok(await page.evaluate(() => window.calls.every((r) => r.action === 'preview')));
    await open.click();
    await confirm.click();
    await dialog.locator('[data-dismiss]').first().click();
    await dialog.waitFor({ state: 'detached' });
    await open.click();
    await confirm.click();
    const updates = await page.evaluate(() => window.calls.filter((r) => r.action !== 'preview'));
    assert.deepEqual(updates.map((r) => [r.action, r.token]), [['apply', 'fixture'], ['undo', 'fixture']]);
    assert.deepEqual(errors, []);
    console.log(width, lang, 'ok');
    await page.close();
  }
} finally { await browser.close(); }
