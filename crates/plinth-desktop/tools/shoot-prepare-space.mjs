// WebView2 proof. Build with --features "custom-protocol mock-backend" first.
// Only the plan is seeded. The page, recheck action and confirmation are the shipping UI.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const out = fileURLToPath(new URL('../../../docs/evidence/prepare-space-0110/', import.meta.url));
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9486 });
const { page } = app;
page.setDefaultTimeout(8000);
try {
  await page.click('#onb [data-action="onb-skip"]');
  await page.waitForSelector('#toasts .toast', { state: 'detached' });
  await page.evaluate(async () => {
    const { S, api } = window.__plinth;
    const repo = 'Example/Atlas-12B-GGUF';
    const file = 'Atlas-Q4_K_M-00001-of-00003.gguf';
    S.settings.library_root = 'D:\\Plinth';
    S.settings.theme = 'light';
    // #289: the location list reads the folder a volume proposes (`library`) and that folder's own free space.
    S.hw.volumes = [{ mount: 'D:\\', free_gb: 32, media: 'ssd', library: 'D:\\Plinth', library_free_gb: 32 }];
    S.current = { repo, file, engine: 'llama_cpp' };
    S.cards.set(repo, { repo, name: 'Atlas 12B', engines: ['llama_cpp'], files: [{ name: file, quant: 'Q4_K_M', size_gb: 9, verdict: { level: 'smooth', engine: 'llama_cpp' } }] });
    api.plan = async () => {
      const free = window.low ? 1e9 : 32e9;
      const reserve = 512 * 1024 * 1024;
      const peak = 3e9 + reserve;
      return {
        id: 'space-fixture', repo, file, name: 'Atlas 12B', engine: 'llama_cpp', revision: 'main', library_root: 'D:\\Plinth',
        ok: free >= peak, problems: free >= peak ? [] : [{ code: 'plan_disk_low', params: { drive: 'D:', free, needed: peak } }],
        engine_install: { needed: false }, source_order: 'huggingface_only', source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }],
        downloads: [1, 2, 3].map(i => ({ name: file.replace('00001', '0000' + i), size_gb: 3, reuse: i === 1 })),
        space: { reuse: 3e9, resumed: 1e9, remaining: 5e9, volumes: [{ label: 'D:', free, temp: 3e9, cache_copy: 0, model_copy: 0, reserve, peak, minimum: peak }] },
        confirm: { required: true, target_disk: 'D:', target_path: 'D:\\Plinth', download_bytes: 6e9, free_bytes: free },
      };
    };
    api.run = () => { throw new Error('Unexpected run'); };
    location.hash = '#/prepare';
  });
  await page.waitForSelector('.prep-space');
  for (const [width, lang, low] of [[1600, 'zh-CN', false], [860, 'en', true]]) {
    await page.setViewportSize({ width, height: 900 });
    await page.evaluate(async ([lang, low]) => {
      window.low = low;
      window.__plinth.S.hw.volumes[0].free_gb = low ? 1 : 32;
      window.__plinth.S.hw.volumes[0].library_free_gb = low ? 1 : 32;
      const { setLanguage } = await import('./js/i18n.js');
      setLanguage(lang);
      await (await import('./js/main.js')).repaintLanguage();
    }, [lang, low]);
    await page.click('[data-action="prep-space-recheck"]');
    await page.waitForSelector('.prep-space');
    assert.equal(await page.locator('[data-action="prep-run"][aria-disabled="true"]').count(), low ? 2 : 0);
    assert.equal(await page.locator('.prep-space details[open]').count(), 0);
    await page.evaluate(() => { document.querySelector('#main').scrollTop = 0; });
    await page.waitForSelector('#toasts .toast', { state: 'detached' });
    await page.waitForTimeout(450);
    assert.equal(await page.locator('[data-view=prepare] .hl-row').first().evaluate(el => el.scrollWidth > el.clientWidth + 1), false);
    assert.equal(await page.locator('.prep-space').evaluate(el => el.scrollWidth > el.clientWidth + 1), false);
    assert.ok(await page.locator('[data-mode="download_only"]').evaluate(el => el.getBoundingClientRect().bottom <= innerHeight));
    await page.screenshot({ path: out + lang + '-' + width + '.png' });
    await page.click('.prep-space summary');
    assert.equal(await page.locator('.prep-space details[open]').count(), 1);
    if (!low) {
      await page.click('[data-mode="download_only"]');
      await page.waitForSelector('#dlg-big[open]');
      assert.match(await page.innerText('#db-kv'), /3\.54 GB/);
      await page.click('#db-cancel');
    }
  }
  assert.deepEqual(app.logs.filter(line => line.startsWith('[pageerror]')), []);
  console.log('PASS wide, narrow, details, recheck, shortage and confirmation');
} catch (e) {
  console.log(app.logs.slice(-8), await page.locator('[data-view="prepare"]').innerText());
  throw e;
} finally {
  await app.close();
}
