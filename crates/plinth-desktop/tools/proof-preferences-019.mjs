// Run only with the mock-backend build. The demo has no license or GitHub commands.
import assert from 'node:assert/strict';
import { FIT } from './layout-audit.mjs';
import { launch } from './drive.mjs';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
const data = mkdtempSync(join(process.env.PLINTH_WORK,'preferences-'));
writeFileSync(join(data, 'settings.json'), JSON.stringify({gateway_port: 19317, library_root: data, library_roots:[data]}));
const app = await launch({port:19316,data});
const { page:p } = app;
p.setDefaultTimeout(10000);
try {
  await p.setViewportSize({width:860,height:900});
  await p.click('#onb [data-action="onb-skip"]');
  await p.waitForFunction(()=>window.__plinth.S.gateway.mock && window.__plinth.S.gateway.listening);
  await p.emulateMedia({ reducedMotion: 'reduce' });
  await p.evaluate(async () => {
    const { api } = await import('/js/api.js');
    api.aboutInfo = async () => ({ version: '0.1.9', publisher: 'SC117', license: 'Apache-2.0', notices: 'Example notices' });
    api.feedbackInfo = async () => ({ repo_published: true, links: { website: 'https://plinth.sc117.org/', repo: 'https://github.com/Scorp1o117/plinth' } });
    api.star = api.openUrl = () => { throw new Error('No external actions allowed in this proof'); };
  });
  await p.waitForTimeout(3000);
  for (const lang of ['zh-CN', 'en']) {
    await p.evaluate(async lang => {
      await (await import('/js/main.js')).changeLanguage(lang);
      document.documentElement.dataset.theme = lang === 'en' ? 'dark' : 'light';
    }, lang);
    for (const width of [1600, 860]) {
      await p.setViewportSize({ width, height: 900 });
      const capture = async name => {
        await p.waitForTimeout(250);
        const failures = await p.evaluate(FIT);
        assert.deepEqual(failures, [], name + ' control fit');
        assert.equal(await p.evaluate(() => {
          const main = document.querySelector('#main');
          return main.scrollWidth > main.clientWidth + 1;
        }), false, name);
        const target = name === 'project' ? p.locator('#settings-project') : p;
        await target.screenshot({ path: join(process.env.PLINTH_WORK, `${name}-${width}x900-${lang}.png`) });
      };
      for (const view of ['settings', 'monitor', 'engines', 'help']) {
        await p.evaluate(view => { location.hash = '#/' + view; }, view);
        await p.waitForSelector('[data-view=' + view + ']:not([hidden]) h1');
        await p.waitForTimeout(550);
        if (view === 'monitor') {
          await p.evaluate(async () => {
            const { S, notify } = await import('/js/store.js');
            S.mon.recent = [32, 35, 33, 39, 38, 40, 42, 41].map((decode_tps, i) => ({
              decode_tps, ttft_ms: 440 + (i % 3) * 48, prompt_tokens: 120 + i * 23, completion_tokens: 100 + i * 4,
            }));
            S.mon.model = { ...S.mon.model, last_speed: { decode_tps: 41, prefill_tps: 129 }, ctx_used: 409, ctx_max: 4096 };
            notify('refresh');
          });
          await p.waitForSelector('#ms-chart .lines');
        }
        await capture(view);
        if (view !== 'settings') continue;
        assert.equal(await p.locator('.preferences-nav button').count(), 6);
        for (const id of ['network', 'remote', 'storage', 'general', 'updates', 'project']) {
          await p.press('.preferences-nav [data-group=' + id + ']', 'Enter');
          assert.equal(await p.evaluate(() => document.activeElement.parentElement.id), 'settings-' + id);
        }
        await p.waitForSelector('#h-star');
        assert.equal(await p.locator('#about-card [data-action=fb-open]').count(), 3);
        assert.equal(await p.locator('[data-action=fb-star]').count(), 1);
        await capture('project');
        await p.press('#project-notices summary', 'Enter');
        assert.match(await p.innerText('#notices-text'), /Example notices/);
        await p.press('#project-notices summary', 'Enter');
        await p.press('#settings-project summary', 'Enter');
        await p.waitForSelector('#h-star', { state: 'hidden' });
        await p.press('.preferences-nav [data-group=updates]', 'Enter');
        await p.press('#settings-sources summary', 'Enter');
        await p.waitForSelector('#s-upd-ep');
        await p.press('#settings-sources summary', 'Enter');
      }
      console.log('PASS', lang, width);
    }
  }
  assert.deepEqual(app.logs.filter(l => l.includes('pageerror')), []);
} finally {
  await app.close();
}
