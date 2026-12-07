// Keyboard-only walk through the tutorial, plus skip / resume across an app restart.
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';
const base = `${WORK}/tmp/kbd`;
mkdirSync(base, { recursive: true });
const data = `${base}/data-${Date.now()}`;
const step = (page) => page.evaluate(() => document.querySelector('#onb .onb-brand .t-meta')?.textContent.trim());
const focus = (page) => page.evaluate(() => { const a = document.activeElement; return `${a.tagName}.${a.className.split(' ')[0]}#${a.id} ${a.textContent.trim().slice(0, 12)}`; });

let app = await launch({ data });
let { page } = app;
await page.waitForTimeout(2000);
console.log('start:', await step(page), '| focus:', await focus(page));
// Tab to the primary button and press Enter, three times
for (let n = 0; n < 2; n++) {
  await page.focus('#onb-next');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(500);
  console.log('after Enter:', await step(page), '| focus:', await focus(page));
}
// Tab cycle stays inside the dialog
const seen = new Set();
for (let i = 0; i < 14; i++) { await page.keyboard.press('Tab'); seen.add(await page.evaluate(() => !!document.activeElement.closest('#onb'))); }
console.log('tab stays inside tutorial:', [...seen].join(','));
// pick a model with Space on a radio row, then Escape to pause
await page.focus('#onb-next'); await page.keyboard.press('Enter'); await page.waitForTimeout(400);
console.log('step now:', await step(page));
await page.focus('#onb [data-action="onb-pick"]'); await page.keyboard.press('Space'); await page.waitForTimeout(500);
console.log('picked via keyboard, next enabled:', await page.evaluate(() => document.getElementById('onb-next').getAttribute('aria-disabled')));
await page.keyboard.press('Escape'); await page.waitForTimeout(600);
console.log('Escape closes tutorial:', await page.evaluate(() => !document.getElementById('onb').open));
console.log('focus returned to:', await focus(page));
await app.close(true);
// restart on the same data dir: the tutorial resumes where it stopped
app = await launch({ data }); page = app.page;
await page.waitForTimeout(2200);
console.log('after restart, tutorial open:', await page.evaluate(() => document.getElementById('onb').open), '|', await step(page));
await page.keyboard.press('Escape'); await page.waitForTimeout(500);
await page.evaluate(() => { location.hash = '#/help'; }); await page.waitForTimeout(400);
console.log('help buttons:', await page.evaluate(() => [...document.querySelectorAll('#h-tour ~ *, [data-action=open-onboarding], [data-action=resume-onboarding]')].filter((e) => e.matches('button')).map((b) => b.textContent.trim()).join(' / ')));
await page.click('[data-action="resume-onboarding"]'); await page.waitForTimeout(500);
console.log('resume from help opens at:', await step(page));
await page.keyboard.press('Escape'); await page.waitForTimeout(300);
await page.click('[data-action="open-onboarding"]'); await page.waitForTimeout(500);
console.log('from start opens at:', await step(page));
console.log(app.logs.join('\n') || 'no console output');
await app.close();