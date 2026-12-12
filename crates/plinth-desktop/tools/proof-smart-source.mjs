// Build with custom-protocol,mock-backend. Uses a throwaway profile and a simulated task event.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/smart-source`;
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9467 });
const { page } = app;
page.setDefaultTimeout(7000);
const go = async (view) => {
  await page.evaluate(v => { location.hash = '#/' + v; }, view);
  await page.waitForTimeout(450);
};
const shot = async (name, selector) => {
  const area = page.locator(selector).first();
  await area.evaluate(el => el.scrollIntoView({ block: 'center', behavior: 'instant' }));
  await page.waitForTimeout(350);
  await page.waitForFunction(() => !document.querySelector('#toasts .toast'));
  assert.ok(await area.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  await page.screenshot({ path: `${out}/${name}.png` });
};
try {
  await page.click('#onb [data-action="onb-skip"]');
  await go('settings');
  const toggle = page.locator('#s-smart-source');
  assert.equal(await toggle.isChecked(), false);
  await toggle.click();
  await page.waitForFunction(() => window.__plinth.S.settings.smart_source === true);
  await page.locator('label:has(input[name="source_order"][value="huggingface_first"])').click();
  await page.waitForFunction(() => window.__plinth.S.settings.smart_source === false);
  await toggle.click();
  await page.waitForFunction(() => window.__plinth.S.settings.smart_source === true);
  for (const [width, lang] of [[1440, 'zh-CN'], [860, 'en']]) {
    await page.setViewportSize({ width, height: 900 });
    await page.evaluate(async l => (await import('./js/main.js')).changeLanguage(l), lang);
    await go('settings');
    assert.ok(await toggle.isChecked());
    // Keep the throwaway profile path out of the published screenshots.
    await page.evaluate(() => {
      const dir = window.__plinth.S.settings.data_dir;
      if (dir) for (const p of document.querySelectorAll('[data-view="settings"] .t-meta')) {
        if (p.textContent.includes(dir)) p.textContent = p.textContent.replace(dir, 'D:\\Demo\\Plinth');
      }
    });
    await shot(`settings-${width}-${lang}`, '#smart-source-hint');
    await go('downloads');
    const note = await page.evaluate(async () => {
      const { S, foldProgress } = await import('./js/store.js');
      const dl = foldProgress({}, {
        step: 'download', state: 'running', phase: 'downloading', bytes_done: 1500000000, bytes_total: 4000000000,
        rate_bps: 25000000, eta_s: 100, file: 'demo/model-Q4_K_M.gguf', endpoint: 'https://modelscope.cn',
        source: 'modelscope', smart_cross: true, smart_source: { code: 'smart_source_faster', params: {} },
      });
      S.run = { task_id: 'demo', plan: { name: 'Demo 7B' }, mode: 'download_only', steps: { download: dl } };
      (await import('./js/screens/downloads.js')).render();
      const block = (await import('./js/screens/prepare.js')).downloadBlock(S.run);
      const text = document.querySelector('.download-note-line span').textContent;
      return { text, alsoInProgress: block.includes(text) };
    });
    assert.match(note.text, lang === 'en' ? /finished the sample faster/ : /完成试读更快/);
    assert.ok(note.alsoInProgress);
    await shot(`download-${width}-${lang}`, '.download-note-line');
    await page.evaluate(() => { window.__plinth.S.run = null; });
  }
  assert.deepEqual(app.logs.filter(l => l.startsWith('[pageerror]')), []);
  console.log('Passed opt-in, manual override and bilingual download views');
} finally { await app.close(); }
