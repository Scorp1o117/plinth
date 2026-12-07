import { launch } from './drive.mjs';
const out = process.argv[2] || `${WORK}/tmp/s`;
import { mkdirSync } from 'node:fs';
import { WORK } from './workdir.mjs';
mkdirSync(out, { recursive: true });
const app = await launch();
const { page } = app;
await page.waitForTimeout(2000);
await page.click('#onb [data-action="onb-skip"], #onb button:has-text("稍后再说")');
await page.waitForTimeout(600);
for (const n of ['workspace', 'models', 'prepare', 'chat', 'tuning', 'assets', 'logs', 'help']) {
  await page.evaluate((n) => { location.hash = `#/${n}`; }, n);
  await page.waitForTimeout(900);
  await page.screenshot({ path: `${out}/${n.replace('/', '-')}.png` });
}
console.log(app.logs.join('\n'));
await app.close();
