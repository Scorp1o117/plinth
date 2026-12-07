// Real-backend screenshot of the settings page (update card with version and default endpoint), light and dark.
//   node tools/shoot-real-settings.mjs <outDir>      needs the plain debug build (cargo build -p plinth-desktop --features custom-protocol)
import { mkdirSync, writeFileSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/real-settings`;
mkdirSync(out, { recursive: true });
const dir = `${WORK}/tmp/pd-settings`;
mkdirSync(dir, { recursive: true });
writeFileSync(`${dir}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 8, choices: {} } }));
const app = await launch({ data: dir, port: 9301, env: { PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(3500);
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForSelector('#sec-update', { timeout: 30000 });
  await page.waitForTimeout(1500);
  const info = await page.evaluate(() => ({ badge: document.querySelector('#h-upd + .badge')?.textContent, endpoint: document.querySelector('#s-upd-ep')?.value }));
  console.log(JSON.stringify(info));
  for (const t of ['light', 'dark']) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
    await page.waitForTimeout(500);
    await page.screenshot({ path: `${out}/settings-${t}.png` });
  }
} finally {
  await app.close();
}
