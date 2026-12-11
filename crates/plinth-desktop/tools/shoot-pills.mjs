// Screenshots of the screens that carry badges and text (onboarding, workspace, models, prepare, settings, tuning, assets,
// logs, help) in light and dark at 1280x800, on the mock backend.   node tools/shoot-pills.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/pills`;
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9281 });
const { page } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(600); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2000);
  for (const t of ['light', 'dark']) { await theme(t); await page.waitForTimeout(500); await page.screenshot({ path: `${out}/onboarding-welcome-${t}.png` }); }
  await click('#onb [data-action="onb-skip"]');
  await page.waitForTimeout(400);
  // Get a model prepared so the workspace, prepare and tuning screens have content.
  await go('models/find');
  await page.fill('#q', 'Qwen2.5-7B'); await click('[data-action="models-search"]');
  await click('[data-action="model-use"] >> nth=0'); await page.waitForTimeout(600);
  const shots = [];
  for (const t of ['light', 'dark']) {
    await theme(t);
    const shot = async (name, full = false) => { await page.waitForTimeout(500); await page.screenshot({ path: `${out}/${name}-${t}.png`, fullPage: full }); shots.push(`${name}-${t}`); };
    await go('prepare'); await shot('prepare-plan');
    await go('models/find'); await page.fill('#q', ''); await click('[data-action="models-search"]'); await shot('models');
    await click('[data-action="model-detail"] >> nth=0'); await shot('models-detail');
    await page.keyboard.press('Escape');
    await go('workspace'); await shot('workspace');
    await go('settings'); await shot('settings'); await shot('settings-full', true);
    await go('prepare/config'); await shot('tuning');
    await go('models/downloaded'); await shot('assets');
    await go('monitor/logs'); await shot('logs');
    await go('help'); await shot('help'); await click('[data-action="help-toggle"] >> nth=0'); await shot('help-term-open');
  }
  console.log(shots.join('\n'));
} finally {
  console.log(app.logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors');
  await app.close();
}
