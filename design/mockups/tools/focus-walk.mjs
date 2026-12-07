// Tabs through every focusable control and reports the ones that end up outside the viewport or covered.
// Usage: node tools/focus-walk.mjs studio 1280 800   (screen name, width, height)
import { chromium } from 'playwright-core';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const [dir, w, h] = [process.argv[2] || 'studio', +process.argv[3] || 1280, +process.argv[4] || 800];
const b = await chromium.launch({ executablePath: 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe' });
const p = await b.newPage({ viewport: { width: w, height: h } });
await p.goto(pathToFileURL(join(base, 'index.html')).href + '?still#/' + dir);
const bad = [];
for (let i = 0; i < 140; i++) {
  await p.keyboard.press('Tab'); await p.waitForTimeout(40);
  const r = await p.evaluate(() => {
    const e = document.activeElement; if (!e || e === document.body) return null;
    const r = e.getBoundingClientRect();
    const cx = Math.min(innerWidth - 1, Math.max(0, r.left + r.width / 2)), cy = Math.min(innerHeight - 1, Math.max(0, r.top + r.height / 2));
    const top = document.elementFromPoint(cx, cy);
    return { t: (e.getAttribute('aria-label') || e.textContent || e.id || e.dataset.p || e.tagName).trim().slice(0, 24), top: Math.round(r.top), bottom: Math.round(r.bottom), off: r.bottom < 0 || r.top > innerHeight, covered: !(top === e || e.contains(top)), cover: top && (top.className || top.tagName) };
  });
  if (r && !r.t.startsWith('跳到') && (r.off || r.covered) && !bad.some((x) => x.t === r.t && x.top === r.top)) bad.push(r);
}
console.log(dir, w + 'x' + h, JSON.stringify(bad, null, 1));
await b.close();



