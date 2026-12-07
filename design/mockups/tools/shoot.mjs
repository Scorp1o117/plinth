// Renders every screen in a real Chromium-family browser (Edge by default) and writes screenshots.
// Needs playwright-core (resolved from ../node_modules, a git-ignored junction/install) and a local Edge/Chrome.
// Usage: node tools/shoot.mjs [--out dir] [--only studio] [--extra]
//   default: 5 screens x (1280x800, 1024x700), viewport shot + full-height shot
//   --extra: dark theme and state variants (stopped, stale cache, rebuilding, test result, dialog, reduced motion)
import { chromium } from 'playwright-core';
import { mkdirSync, existsSync, writeFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const arg = (n, d) => (args.includes(n) ? args[args.indexOf(n) + 1] : d);
const out = arg('--out', join(base, 'screenshots'));
const only = arg('--only', null);
mkdirSync(out, { recursive: true });
const screens = ['studio', 'prepare', 'tuning', 'assets', 'logs'].filter((s) => !only || s === only);
const sizes = [[1280, 800], [1024, 700]];
const exe = process.env.DD_BROWSER_PATH || ['C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Google/Chrome/Application/chrome.exe'].find(existsSync);
const browser = await chromium.launch({ executablePath: exe, headless: true });
const file = pathToFileURL(join(base, 'index.html')).href;
const report = [];

async function shot(page, name, full) {
  await page.waitForTimeout(450);
  await page.screenshot({ path: join(out, `${name}.png`) });
  if (full) await page.screenshot({ path: join(out, `${name}-full.png`), fullPage: false, clip: undefined }).catch(() => {});
}
async function fullShot(ctx, w, url, name) {
  const p = await ctx.newPage();
  await p.setViewportSize({ width: w, height: 800 });
  await p.goto(url); await p.waitForTimeout(300);
  const h = await p.evaluate(() => { const m = document.querySelector('[data-scroll]'); const top = innerHeight - m.clientHeight; return m.scrollHeight + top; });
  await p.setViewportSize({ width: w, height: h }); await p.waitForTimeout(400);
  await p.screenshot({ path: join(out, `${name}-full.png`) });
  await p.close();
}

for (const [w, h] of sizes) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 1, colorScheme: 'light', reducedMotion: 'no-preference' });
  const page = await ctx.newPage();
  const errors = [];
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('pageerror', (e) => errors.push(String(e)));
  for (const s of screens) {
    const url = `${file}?still${s === 'tuning' ? '&state=gguf' : ''}#/${s}`;
    await page.goto(url); await page.waitForTimeout(450);
    await page.screenshot({ path: join(out, `${s}-${w}x${h}.png`) });
    if (w === 1280) await fullShot(ctx, w, url, `${s}-${w}x${h}`);
    const r = await page.evaluate(() => {
      const sc = document.querySelector('[data-scroll]');
      const vis = [...document.querySelectorAll('[data-view]:not([hidden]) *')].filter((e) => { const b = e.getBoundingClientRect(); return b.width && b.height; });
      return { overflowX: document.documentElement.scrollWidth > innerWidth + 1 || sc.scrollWidth > sc.clientWidth + 1, clipped: vis.filter((e) => e.getBoundingClientRect().right > innerWidth + 1).length, scrollH: sc.scrollHeight, clientH: sc.clientHeight };
    });
    report.push({ screen: s, w, h, errors: [...errors], ...r });
  }
  await ctx.close();
}

if (args.includes('--extra')) {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
  const page = await ctx.newPage();
  const go = async (q, hash, name, fn) => { await page.keyboard.press('Escape'); await page.goto(`${file}?still${q}#/${hash}`); await page.waitForTimeout(400); if (fn) { try { await fn(); } catch (e) { console.log('step failed', name, String(e).split('\n')[0]); } } await page.waitForTimeout(500); await page.screenshot({ path: join(out, `${name}.png`) }); };
  await go('&theme=dark', 'studio', 'studio-1280x800-dark');
  await go('&theme=dark', 'tuning', 'tuning-1280x800-dark');
  await go('&state=stopped', 'studio', 'studio-stopped-1280x800');
  await go('', 'tuning', 'tuning-locked-running-1280x800');
  await go('&state=rebuilding', 'tuning', 'tuning-rebuilding-1280x800', async () => { await page.click('[data-action=tab][data-eng=strata-gguf]'); });
  await go('', 'studio', 'studio-test-api-1280x800', async () => { await page.click('#slab-test'); await page.waitForTimeout(1100); });
  await go('', 'assets', 'assets-dialog-1280x800', async () => { await page.click('button[data-action=missing]'); });
  await go('', 'prepare', 'prepare-running-1280x800', async () => { await page.selectOption('#route', 'llama'); await page.check('input[name=src][value=mirror]', { force: true }); await page.click('#btn-install'); await page.waitForTimeout(1300); });
  await go('', 'prepare', 'prepare-failed-1280x800', async () => { await page.selectOption('#route', 'llama'); await page.check('input[name=src][value=official]'); await page.click('#btn-install'); await page.waitForTimeout(2700); await page.evaluate(() => { document.querySelector('[data-scroll]').scrollTop = 0; }); });
  await go('&theme=dark', 'prepare', 'prepare-running-1280x800-dark', async () => { await page.selectOption('#route', 'llama'); await page.check('input[name=src][value=mirror]', { force: true }); await page.click('#btn-install'); await page.waitForTimeout(1300); });
  await go('', 'prepare', 'prepare-basalt-detect-1280x800', async () => { await page.click('#detect-btn'); await page.waitForTimeout(1100); });
  const rm = await browser.newContext({ viewport: { width: 1280, height: 800 }, reducedMotion: 'reduce' });
  const p2 = await rm.newPage();
  await p2.goto(`${file}?still#/studio`); await p2.waitForTimeout(400);
  await p2.screenshot({ path: join(out, 'studio-1280x800-reduced-motion.png') });
  await rm.close(); await ctx.close();
}
await browser.close();
writeFileSync(join(base, 'tools', 'last-shoot.json'), JSON.stringify(report, null, 1));
console.log(JSON.stringify(report.map(({ screen, w, overflowX, clipped, scrollH, clientH, errors }) => ({ screen, w, overflowX, clipped, scrollH, clientH, errors: errors.length ? errors : undefined }))));



