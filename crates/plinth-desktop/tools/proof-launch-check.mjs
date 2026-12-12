// Run after cargo build -p plinth-desktop --features "custom-protocol mock-backend".
// The only backend used here is the demo backend. All data is in drive.mjs's temporary profile.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const out = process.env.PLINTH_PROOF_OUT || fileURLToPath(new URL('../../../docs/evidence/launch-check-0110/', import.meta.url));
mkdirSync(out, { recursive: true });
async function loopbackPort() {
  const server = createServer();
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}
const data = mkdtempSync(join(process.env.PLINTH_TMP || tmpdir(), 'launch-proof-'));
const gateway_port = await loopbackPort();
writeFileSync(join(data, 'settings.json'), JSON.stringify({ gateway_port }));
const app = await launch({ data, port: await loopbackPort() });
const { page } = app;
page.setDefaultTimeout(12000);
const go = async (view) => {
  await page.evaluate((view) => { location.hash = '#/' + view; }, view);
  await page.waitForTimeout(550);
};
async function shot(name, selector, width, lang) {
  await page.setViewportSize({ width, height: 900 });
  await page.evaluate(async (lang) => {
    await (await import('/js/main.js')).changeLanguage(lang);
    document.documentElement.dataset.theme = 'light';
  }, lang);
  await page.waitForTimeout(550);
  const notice = page.locator(selector).first();
  await notice.locator('summary').click();
  await notice.evaluate((n) => {
    if (n.closest('#slab')) document.getElementById('main').scrollTop = 0;
    else n.scrollIntoView({ block: 'center' });
  });
  await page.waitForTimeout(450);
  const result = await notice.evaluate((n) => ({
    open: n.querySelector('details').open,
    overflow: [document.documentElement, document.getElementById('main'), n, ...n.querySelectorAll('*')].some((el) => el.clientWidth && el.scrollWidth > el.clientWidth + 2),
    details: n.querySelector('pre').textContent,
  }));
  console.log(name, width, result);
  assert.ok(result.open && !result.overflow);
  await page.screenshot({ path: out + name + '-' + width + '-' + lang + '.png' });
}
try {
  await page.waitForTimeout(2000);
  await page.click('#onb [data-action="onb-skip"]');
  const gateway = await page.evaluate(async () => (await import('/js/api.js')).api.gateway());
  assert.ok(gateway.mock && gateway.listening && gateway.address === '127.0.0.1:' + gateway_port);
  await page.evaluate(async () => (await import('/js/api.js')).api.setSettings({ mock_fail: 'start' }));
  await go('models/find');
  await page.fill('#q', 'Qwen2.5-0.5B');
  await page.click('[data-action="models-search"]');
  await page.click('[data-action="model-use"] >> nth=0');
  await go('prepare');
  await page.click('#guide-open');
  await page.waitForSelector('#btn-run.guide-target');
  await page.click('[data-action="prep-run"][data-mode="prepare_and_start"]');
  await page.waitForSelector('[data-view=prepare] .launch-check', { timeout: 30000 });
  const recovery = page.locator('[data-view=prepare] .launch-check button.guide-target');
  await recovery.waitFor();
  await recovery.click({ trial: true });
  await page.click('#guide [data-action="onb-skip"]');
  await shot('prepare', '[data-view=prepare] .launch-check', 860, 'zh-CN');
  assert.equal(await page.locator('#prep-dl-phase').getAttribute('data-phase'), 'done');
  await go('downloads');
  await shot('downloads', '[data-view=downloads] .launch-check', 1600, 'en');
  await go('workspace');
  await shot('studio', '#slab .launch-check', 1600, 'zh-CN');
  await shot('studio', '#slab .launch-check', 860, 'en');
  await page.click('#slab .launch-check [data-action=open-logs]');
  await page.waitForURL('**/#/monitor/logs');
  await go('workspace');
  await page.click('#slab-main');
  await page.waitForSelector('#slab[data-state=running]');
  assert.equal(await page.locator('#slab .launch-check').count(), 0);
  // Stop this mock run, seed only the advisory, then prove Start is still reachable.
  await page.click('#ws-stop');
  await page.click('#dlg-confirm #dc-ok');
  await page.waitForSelector('#slab[data-state=stopped]');
  await page.evaluate(async () => {
    const { S, notify, fileOf } = await import('/js/store.js');
    const file = fileOf(S.cards.get(S.current.repo), S.current.file);
    file.verdict = { ...file.verdict, level: 'insufficient', vram_gb: 4, reason: { code: 'not_enough_vram', params: { needed: 4 * 2 ** 30, available: 2 * 2 ** 30 } } };
    notify('refresh');
  });
  await shot('preflight', '#slab .launch-check', 860, 'zh-CN');
  assert.match(await page.locator('#slab .launch-check pre').innerText(), /launch_memory/);
  await page.click('#slab-main');
  await page.waitForSelector('#slab[data-state=running]');
  assert.deepEqual(app.logs.filter((v) => v.startsWith('[pageerror]')), []);
  console.log('PASS: mock prepare, failure, history, diagnostics, logs, retry, running');
} finally {
  await app.close();
}
