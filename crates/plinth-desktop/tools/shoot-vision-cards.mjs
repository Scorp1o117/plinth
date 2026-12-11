// Screenshots of the three reported model cards, in Chinese and in the dark theme, from the real Hub:
// the cards that said 缺投影文件 although their repositories publish a projector.
//   node tools/shoot-vision-cards.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol"
//
// The card is screenshotted on its own (the real .mcard markup, CSS and fonts) and the models screen around one of
// them, so the PR can show both the detail and where it sits. The searches are real probes: this needs the network.
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/vision-cards`;
mkdirSync(out, { recursive: true });
const REPOS = ['unsloth/Qwen3.8-27B-GGUF', 'unsloth/gemma-4-26B-A4B-it-GGUF', 'davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF'];

const app = await launch({ port: 9298 });
const { page, logs } = app;
const shots = [];
const cards = [];
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2500);
  await page.evaluate(async () => { const m = await import('./js/main.js'); await m.changeLanguage('zh-CN'); m.setTheme('dark'); });
  await page.waitForTimeout(400);
  // the first start opens the onboarding screen; its skip entry leaves it
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(800);
  const skip = await page.$('[data-action="onb-skip"]');
  if (skip) { await skip.click(); await page.waitForTimeout(600); }
  for (const repo of REPOS) {
    await page.evaluate(() => { location.hash = '#/models/find'; });
    await page.waitForTimeout(500);
    await page.fill('#q', repo);
    await page.click('[data-action="models-search"]');
    const card = page.locator(`.mcard[data-repo="${repo}"]`);
    await card.waitFor({ timeout: 120000 });
    await page.waitForTimeout(600);
    const name = repo.replace(/[/.]/g, '-');
    // the app writes the theme from its settings on every refresh, so it is set again right before the shot
    await page.evaluate(async () => { const m = await import('./js/main.js'); m.setTheme('dark'); });
    await page.waitForTimeout(300);
    cards.push({ repo, html: await card.evaluate((el) => el.outerHTML) });
    await card.screenshot({ path: `${out}/card-${name}.png` });
    shots.push(`card-${name}`);
    // the screen around the card, once, so the report can show where the badge sits
    if (repo === REPOS[0]) {
      await page.screenshot({ path: `${out}/screen-models-zh-CN-dark.png` });
      shots.push('screen-models-zh-CN-dark');
    }
    const text = await card.innerText();
    console.log(`${repo}\n  ${text.split('\n').filter(Boolean).join(' | ')}`);
  }
  // all three cards in one picture, drawn from the real card markup the screen just built (no image stitching)
  await page.evaluate((cards) => {
    const bg = getComputedStyle(document.body).backgroundColor;
    document.body.innerHTML = `<div id="stack" style="padding:16px; display:flex; flex-direction:column; gap:12px; background:${bg}">${cards.map((c) => `<div>${c.html}</div>`).join('')}</div>`;
  }, cards);
  await page.waitForTimeout(500);
  await page.locator('#stack').screenshot({ path: `${out}/cards-zh-CN-dark.png` });
  shots.push('cards-zh-CN-dark');
} finally {
  if (logs.some((l) => l.includes('pageerror'))) console.log(logs.filter((l) => l.includes('pageerror')).join('\n'));
  await app.close();
}
console.log(shots.join('\n'));
