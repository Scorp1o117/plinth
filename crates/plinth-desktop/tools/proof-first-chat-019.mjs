// cargo build --locked -p plinth-desktop --features "custom-protocol mock-backend"
// PLINTH_WORK is the scratch directory. drive.mjs documents PLINTH_PLAYWRIGHT_FROM.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = join(WORK, 'tmp', 'first-chat-019');
mkdirSync(out, { recursive: true });

async function check(lang, width, scale) {
  const data = mkdtempSync(join(out, 'profile-'));
  const label = `${width}x900-${scale * 100}-${lang}`;
  writeFileSync(join(data, 'settings.json'), JSON.stringify({
    ui_language: lang, theme: lang === 'en' ? 'dark' : 'light', gateway_port: 19659,
    onboarding: { done: true, step: 0, choices: {} },
  }));
  const app = await launch({ port: 19658, data });
  const p = app.page;
  p.setDefaultTimeout(25000);
  const cdp = await p.context().newCDPSession(p);
  const cssWidth = Math.round(width / scale), cssHeight = 900 / scale;
  const size = async () => assert.deepEqual(await p.evaluate(() => [innerWidth, innerHeight, devicePixelRatio, window.__plinth.S.gateway.mock]),
    [cssWidth, cssHeight, scale, true], label);
  const shot = async name => {
    const png = await cdp.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(out, `${name}-${label}.png`), Buffer.from(png.data, 'base64'));
  };
  const visible = async selector => assert.equal(await p.locator(selector).evaluate(el => {
    const r = el.getBoundingClientRect(), main = document.querySelector('#main').getBoundingClientRect();
    return r.top >= main.top && r.bottom <= main.bottom && r.left >= main.left && r.right <= main.right
      && el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  }), true, label + ' ' + selector);
  try {
    await p.setViewportSize({ width: cssWidth, height: cssHeight });
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: cssWidth, height: cssHeight, deviceScaleFactor: scale, mobile: false,
    });
    await p.waitForSelector('#ws-import');
    await size();
    await p.evaluate(async () => {
      const { api } = await import('/js/api.js');
      const picks = await api.starters();
      api.starters = async () => picks;
    });
    await p.click('#ws-import');
    await p.waitForSelector('.mcard');
    await p.waitForTimeout(500);
    assert.equal(await p.evaluate(() => document.activeElement.id), 'imp-path');
    for (const selector of ['#imp-path', '#imp-pick', '#imp-scan']) await visible(selector);
    await p.click('[data-nav=workspace]');
    await p.waitForSelector('#ws-import');
    await p.reload();
    await p.waitForSelector('#ws-import');
    await size();
    await p.evaluate(async () => {
      const { api } = await import('/js/api.js');
      const picks = await api.starters();
      window.runs = 0;
      const run = api.run;
      api.run = (...args) => { window.runs++; return run(...args); };
      api.starters = () => new Promise(resolve => { window.releasePicks = () => resolve(picks); });
    });
    await p.click('#ws-import');
    await p.waitForFunction(() => document.activeElement.id === 'imp-path' && !!window.releasePicks);
    await p.waitForTimeout(400);
    await p.keyboard.type('models');
    await p.evaluate(() => window.releasePicks());
    await p.waitForSelector('.mcard');
    await p.waitForTimeout(500);
    await size();
    await shot('import');
    assert.deepEqual(await p.evaluate(() => [document.activeElement.id, document.activeElement.value, document.activeElement.selectionStart]),
      ['imp-path', 'models', 6]);
    for (const selector of ['#imp-path', '#imp-pick', '#imp-scan']) await visible(selector);
    await p.keyboard.press('Tab');
    assert.equal(await p.evaluate(() => document.activeElement.id), 'imp-pick');
    await p.locator('[data-action=model-use]').first().click();
    await p.waitForSelector('#btn-run:not([disabled]):not([aria-disabled=true])');
    await p.waitForTimeout(3200);
    const layout = async () => {
      await size();
      const result = await p.evaluate(() => {
        const box = el => el.getBoundingClientRect();
        const [plan, preview] = [...document.querySelectorAll('.prepare-grid > .card')].map(box);
        const btn = box(document.querySelector('#btn-run'));
        const rows = [...document.querySelectorAll('.prepare-grid .items > li:has(.badge)')];
        const clear = rows.every(li => {
          const badge = box(li.querySelector('.badge')), name = box(li.querySelector('.grow'));
          return badge.right <= preview.right && (badge.top >= name.bottom || (innerWidth > 860 && badge.left >= name.right));
        });
        const main = document.querySelector('#main');
        return [preview.top >= plan.bottom, btn.right <= plan.right, rows.length > 0 && clear, main.scrollWidth <= main.clientWidth + 1];
      });
      assert.deepEqual(result, [width === 860, true, true, true], label);
    };
    await layout();
    if (scale > 1) await p.locator('#btn-run').evaluate(el => el.scrollIntoView({ block: 'center' }));
    await visible('#btn-run');
    const initial = await p.locator('#btn-run').boundingBox();
    await shot('prepare');
    await p.mouse.click(initial.x + initial.width / 2, initial.y + initial.height / 2);
    await p.waitForFunction(() => window.__plinth.S.run?.finished && document.querySelector('#btn-run')?.dataset.to === 'chat');
    await p.waitForTimeout(3200);
    await shot('ready');
    await visible('#btn-run');
    const ready = await p.locator('#btn-run').boundingBox();
    assert.ok(Math.abs(initial.x - ready.x) <= 2 && Math.abs(initial.y - ready.y) <= 2, JSON.stringify({ initial, ready }));
    await layout();
    assert.equal(await p.locator('.prepare-grid .items .badge.sage').count() > 0, true);
    assert.equal(await p.locator('#btn-run').innerText(), lang === 'en' ? 'Start chatting' : '开始对话');
    await p.locator('.prepare-grid .items').first().evaluate(el => el.scrollIntoView({ block: 'center' }));
    await shot('reuse');
    await p.locator('#btn-run').evaluate(el => el.scrollIntoView({ block: 'center' }));
    await p.click('#btn-run');
    await p.waitForSelector('#chat-in:enabled');
    assert.equal(await p.evaluate(() => window.runs), 1);
    assert.deepEqual(app.logs.filter(x => x.startsWith('[pageerror]')), []);
    console.log('PASS', label);
  } catch (e) {
    await shot('failure');
    console.error(label, app.logs.slice(-4));
    throw e;
  } finally { await app.close(); }
}

for (const lang of ['en', 'zh-CN']) {
  for (const [width, scale] of [[860, 1.5], [860, 1], [1600, 1]]) {
    try { await check(lang, width, scale); }
    catch (error) { console.error(error); process.exitCode = 1; }
  }
}
