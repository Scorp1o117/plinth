// Walks the onboarding on the mock backend end to end and screenshots every step.
// node tools/walk.mjs <outDir> [W H] [dark]
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/w`;
const W = +(process.argv[3] || 1280), H = +(process.argv[4] || 800), dark = process.argv[5] === 'dark';
mkdirSync(out, { recursive: true });
const tag = `${W}x${H}${dark ? '-dark' : ''}`;
const app = await launch();
const { page } = app;
const shot = async (name) => { await page.waitForTimeout(700); await page.screenshot({ path: `${out}/${name}-${tag}.png` }); };
await page.setViewportSize({ width: W, height: H });
await page.waitForTimeout(2000);
if (dark) await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
const next = () => page.click('#onb [data-action="onb-next"]');
const must = async (cond, msg) => { if (!(await page.evaluate(cond))) throw new Error(msg); };

await shot('onb-0-welcome');
await next(); await shot('onb-1-hardware');
await next(); await shot('onb-2-model');
await page.click('#onb [data-action="onb-pick"] >> nth=0');
await shot('onb-2-model-picked');
await next(); await shot('onb-3-location');
await next(); await shot('onb-4-prepare');
await page.click('#onb [data-action="onb-run"]');
await page.waitForTimeout(1800); await shot('onb-4-prepare-running');
await page.waitForFunction(() => window.__plinth.S.run?.finished, null, { timeout: 90000 });
await shot('onb-4-prepare-done');
await next(); await shot('onb-5-chat');
await page.click('#onb [data-action="onb-suggest"] >> nth=0');
await page.waitForTimeout(1500); await shot('onb-5-chat-streaming');
await page.waitForFunction(() => !window.__plinth.S.chat.busy, null, { timeout: 60000 });
await shot('onb-5-chat-done');
await next(); await shot('onb-6-connect');
await page.click('#onb [data-g] >> nth=2').catch(() => {});
await shot('onb-6-connect-guide');
await next(); await shot('onb-7-done');
await page.click('#onb [data-action="onb-finish"]');
await page.waitForTimeout(1200);
await shot('after-onboarding-workspace');
console.log(app.logs.join('\n') || 'no console output');
await app.close();
