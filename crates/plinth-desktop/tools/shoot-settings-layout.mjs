// Settings page at three window sizes, light and dark, plus what the layout leaves empty.
//   node tools/shoot-settings-layout.mjs <outDir> [--sizes 1280x800,1280x720,1024x700] [--lang en]
// The build decides the backend: the mock one needs `--features "custom-protocol mock-backend"`, the real one
// `--features custom-protocol`. Every size writes one shot per screenful (the page scrolls inside #main) in light and
// dark, then the row audit (tools/layout-audit.mjs) and, for each column of the settings grid, the space between the
// cards: a gap far larger than the card gap is the hole a row of equal-height cards leaves under a short card. The
// automatic update check is pushed far out (PLINTH_CHECK_DELAY_SECS), so the update card reads the same in a before and
// an after run instead of depending on when the check finished.
import { mkdirSync, writeFileSync } from 'node:fs';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/settings-layout`;
const arg = (name, dflt) => (process.argv.includes(name) ? process.argv[process.argv.indexOf(name) + 1] : dflt);
const sizes = arg('--sizes', '1280x800,1280x720,1024x700').split(',').map((s) => s.split('x').map(Number));
const lang = arg('--lang', null);
mkdirSync(out, { recursive: true });

// What the settings grid does with its space: the cards each column holds, where each column ends, how much of the grid
// is card, and which cards are taller than their own content (a row of equal-height cards stretches the short ones).
const MEASURE = () => {
  const view = document.querySelector('[data-view=settings]');
  const grid = view.querySelector('.grid');
  const gb = grid.getBoundingClientRect();
  const cards = [...grid.querySelectorAll('.card')].filter((c) => c.getClientRects().length);
  const rects = cards.map((c) => ({ id: c.id || c.getAttribute('aria-labelledby') || c.querySelector('h2, h3')?.textContent?.trim() || '?', r: c.getBoundingClientRect(), el: c }));
  // a card that spans the whole grid (the advanced card) sits under both columns: it is its own band, not a column entry
  const full = rects.filter(({ r }) => r.width > gb.width * 0.8).map(({ id, r }) => ({ id, top: Math.round(r.top), h: Math.round(r.height) }));
  const cols = new Map();
  const gap = parseFloat(getComputedStyle(grid).rowGap) || 0;
  for (const { id, r } of rects) {
    if (r.width > gb.width * 0.8) continue;
    const k = Math.round(r.left);
    if (!cols.has(k)) cols.set(k, []);
    cols.get(k).push({ id, top: r.top, bottom: r.bottom, h: r.height });
  }
  const report = [...cols.entries()].sort((a, b) => a[0] - b[0]).map(([, list]) => {
    list.sort((a, b) => a.top - b.top);
    const gaps = list.slice(1).map((c, i) => Math.round(c.top - list[i].bottom));
    return {
      cards: list.length,
      height: Math.round(list[list.length - 1].bottom - list[0].top),
      endsAt: Math.round(list[list.length - 1].bottom),
      gaps: [...new Set(gaps)],
      order: list.map((c) => `${c.id}=${Math.round(c.h)}`),
    };
  });
  // the height a card's own content asks for: its children (and the gaps between them) plus its padding, against the box
  // it got. An auto margin on the last child (a button row pinned to the bottom) then shows as the extra it fills.
  const stretched = rects.map(({ id, r, el }) => {
    const cs = getComputedStyle(el);
    const kids = [...el.children].filter((k) => k.getClientRects().length);
    if (!kids.length) return null;
    const gap = parseFloat(cs.rowGap) || 0;
    const content = Math.round(kids.reduce((a, k) => a + k.getBoundingClientRect().height, 0) + gap * (kids.length - 1) + parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom));
    const shown = Math.round(r.height);
    return shown - content > 8 ? { id, shown, content, extra: shown - content } : null;
  }).filter(Boolean);
  const covered = rects.reduce((a, { r }) => a + r.width * r.height, 0);
  return {
    cards: rects.length,
    columns: report,
    columnEnds: report.map((c) => c.endsAt),
    endSpread: report.length > 1 ? Math.max(...report.map((c) => c.endsAt)) - Math.min(...report.map((c) => c.endsAt)) : 0,
    fullWidth: full,
    stretched,
    coverage: Math.round((covered / (gb.width * gb.height)) * 100),
    pageHeight: Math.round(view.getBoundingClientRect().height),
    pageWidth: Math.round(view.getBoundingClientRect().width),
    rowGap: gap,
    docScrollWidth: document.documentElement.scrollWidth,
    innerWidth,
    nestedScroll: [...view.querySelectorAll('*')].filter((e) => {
      const cs = getComputedStyle(e);
      return /(auto|scroll)/.test(cs.overflowY) && e.scrollHeight > e.clientHeight + 2 && !e.closest('dialog');
    }).map((e) => `${e.tagName.toLowerCase()}${e.id ? '#' + e.id : ''}${e.className ? '.' + String(e.className).split(' ')[0] : ''}`),
  };
};

const app = await launch({ port: 9311, env: { PLINTH_CHECK_DELAY_SECS: '99999' }, data: (() => { const d = `${WORK}/tmp/pd-settings-shots`; mkdirSync(d, { recursive: true }); writeFileSync(`${d}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 8, choices: {} } })); return d; })() });
const { page } = app;
const lines = [];
try {
  await page.waitForTimeout(3000);
  // the mock backend always starts on the welcome screen: leave it before shooting any page underneath
  await page.evaluate(() => document.querySelector('#onb [data-action="onb-skip"]')?.click());
  await page.waitForTimeout(600);
  if (lang) { await page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, lang); await page.waitForTimeout(800); }
  for (const [w, h] of sizes) {
    await page.setViewportSize({ width: w, height: h });
    await page.evaluate(() => { location.hash = '#/settings'; });
    await page.waitForSelector('#sec-update', { timeout: 30000 });
    await page.waitForTimeout(1200);
    const label = `${w}x${h}`;
    for (const theme of ['light', 'dark']) {
      // the theme is a data attribute on <html>, the same one the appearance switch sets
      await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
      await page.waitForTimeout(400);
      // the page scrolls inside #main (#main is the scroll container, not the window), so one shot per screenful
      const n = await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; return Math.ceil(m.scrollHeight / m.clientHeight); });
      for (let p = 0; p < n; p++) {
        await page.evaluate((y) => { document.getElementById('main').scrollTop = y; }, p * (h - 80));
        await page.waitForTimeout(200);
        await page.screenshot({ path: `${out}/settings-${label}-${theme}${n > 1 ? `-p${p + 1}` : ''}.png` });
      }
    }
    await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; document.getElementById('main').scrollTop = 0; });
    await page.waitForTimeout(300);
    const m = await page.evaluate(MEASURE);
    const rows = await page.evaluate(AUDIT);
    const fit = await page.evaluate(FIT);
    lines.push(`== ${label}`);
    lines.push(JSON.stringify(m, null, 1));
    lines.push(`AUDIT ${label}: ${rows.length ? '\n  ' + rows.join('\n  ') : 'ok'}`);
    if (fit.length) lines.push(`FIT ${label}:\n  ${fit.join('\n  ')}`);
  }
  console.log(lines.join('\n'));
  writeFileSync(`${out}/measure.json`, lines.join('\n'));
} finally {
  const errs = app.logs.filter((l) => /error/i.test(l));
  if (errs.length) console.log(errs.join('\n'));
  await app.close();
}
