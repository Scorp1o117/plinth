// Shell motion and focus acceptance: rail travel, cross-page direction, segmented-control motion, dialog Esc focus return,
// engine-list FLIP, monitor number tweens and reduced motion. Mock backend.
//   node tools/check-shell-motion.mjs [outDir]       build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/shell-motion`;
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9306 });
const { page } = app;
let problems = 0;
const check = (name, ok, detail = '') => {
  if (ok) console.log(`ok   ${name}`);
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};
const go = async (hash, wait = 650) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(wait); };
const matrixY = (m) => {
  if (!m || m === 'none') return 0;
  const direct = m.match(/^translate3d\([^,]+,\s*(-?[\d.]+)px,\s*[^)]+\)$/i)?.[1];
  if (direct != null) return Number(direct) || 0;
  const parts = m.match(/^matrix3d\((.+)\)$/)?.[1].split(',').map(Number);
  if (parts) return parts[13] || 0;
  const two = m.match(/^matrix\((.+)\)$/)?.[1].split(',').map(Number);
  return two ? two[5] || 0 : 0;
};
const railY = () => page.evaluate(() => {
  const m = getComputedStyle(document.querySelector('.rail-ind')).transform;
  return m;
}).then(matrixY);
const installAnimRecorder = () => page.evaluate(() => {
  if (!window.__animOriginal) window.__animOriginal = Element.prototype.animate;
  window.__anims = [];
  Element.prototype.animate = function (keyframes, options) {
    let copy = null;
    try { copy = JSON.parse(JSON.stringify(keyframes)); } catch { copy = null; }
    window.__anims.push({ cls: String(this.className || ''), eng: this.dataset?.eng || '', keyframes: copy, duration: options?.duration });
    return window.__animOriginal.call(this, keyframes, options);
  };
});
const anims = () => page.evaluate(() => window.__anims || []);

try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2200);
  await page.click('#onb [data-action="onb-skip"]', { timeout: 8000 }).catch(() => {});
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Animation.enable');
  await cdp.send('Animation.setPlaybackRate', { playbackRate: 0.12 });

  await go('#/workspace');
  // At 0.12x even the initial tab move outlasts go(). Check direction from rest.
  await page.waitForFunction(() => !document.querySelector('[data-view=workspace]').getAnimations().length);
  await installAnimRecorder();
  await go('#/settings');
  const forward = (await anims()).find((a) => a.cls === 'view');
  check('forward rail travel enters the next view from the right', !!forward && /translate3d\(14px, 0(?:px)?, 0\)/.test(forward.keyframes?.[0]?.transform || ''), JSON.stringify(forward));
  // Measure direction from rest. A reversal during the slowed first slide inherits its current offset.
  await page.waitForFunction(() => !document.querySelector('[data-view=settings]').getAnimations().length);
  await installAnimRecorder();
  await go('#/workspace');
  const backward = (await anims()).find((a) => a.cls === 'view');
  check('backward rail travel enters the next view from the left', !!backward && /translate3d\(-14px, 0(?:px)?, 0\)/.test(backward.keyframes?.[0]?.transform || ''), JSON.stringify(backward));

  const beforeRail = await railY();
  await page.evaluate(() => { location.hash = '#/settings'; });
  const samples = [];
  for (const wait of [120, 220, 500]) {
    await page.waitForTimeout(wait);
    samples.push(await railY());
  }
  await page.waitForTimeout(1200);
  const afterRail = await railY();
  check('the rail indicator glides instead of jumping', beforeRail !== afterRail && samples.some((y) => y !== beforeRail && y !== afterRail), `${beforeRail} -> ${samples.join(', ')} -> ${afterRail}`);
  await page.screenshot({ path: `${out}/rail-settings.png` });
  await cdp.send('Animation.setPlaybackRate', { playbackRate: 1 });

  const segBefore = await page.evaluate(() => {
    const seg = [...document.querySelectorAll('.seg')].find((x) => x.querySelector('input[name="theme"]'));
    const pill = seg?.querySelector('.seg-pill');
    return pill && { transform: pill.style.transform, transition: getComputedStyle(pill).transitionDuration, on: seg.dataset.segOn };
  });
  await page.evaluate(() => {
    const seg = [...document.querySelectorAll('.seg')].find((x) => x.querySelector('input[name="theme"]'));
    seg?.querySelector('input[value="dark"]')?.click();
  });
  await page.waitForTimeout(700);
  const segAfter = await page.evaluate(() => {
    const seg = [...document.querySelectorAll('.seg')].find((x) => x.querySelector('input[name="theme"]'));
    const pill = seg?.querySelector('.seg-pill');
    return pill && { transform: pill.style.transform, transition: getComputedStyle(pill).transitionDuration, on: seg.dataset.segOn, checked: seg.querySelector('input:checked')?.value };
  });
  check('the segmented-control pill retargets with motion', !!segBefore && !!segAfter && segBefore.transform !== segAfter.transform && !/^0s/.test(segAfter.transition) && segAfter.checked === 'dark', JSON.stringify({ before: segBefore, after: segAfter }));

  await go('#/chat');
  await page.evaluate(() => { window.__opener = document.querySelector('.chat-stats button.hint'); });
  await page.click('.chat-stats button.hint');
  await page.waitForTimeout(350);
  check('a term dialog opens from the chat hint', await page.evaluate(() => document.getElementById('dlg-term')?.open === true));
  await page.screenshot({ path: `${out}/dialog-open.png` });
  await page.keyboard.press('Escape');
  await page.waitForTimeout(900);
  const focusBack = await page.evaluate(() => ({ open: document.getElementById('dlg-term')?.open, same: document.activeElement === window.__opener, active: document.activeElement?.className || document.activeElement?.tagName }));
  check('Esc closes the dialog and returns focus to its opener', !focusBack.open && focusBack.same, JSON.stringify(focusBack));

  await go('#/engines');
  await installAnimRecorder();
  await page.evaluate(async () => {
    const engines = await import('/js/screens/engines.js');
    window.__plinth.S.engines.reverse();
    engines.render();
  });
  await page.waitForTimeout(500);
  const flips = (await anims()).filter((a) => a.eng && a.keyframes?.[0]?.transform?.startsWith('translate3d('));
  check('reordering the engine list keeps keyed-row FLIP motion', flips.length >= 2 && flips.some((a) => a.keyframes.some((k) => k.offset === 0.55)), JSON.stringify(flips.slice(0, 2)));
  await page.screenshot({ path: `${out}/engines-after-flip.png` });

  await go('#/monitor');
  await page.evaluate(async () => {
    const S = window.__plinth.S;
    S.mon.available = true;
    S.mon.recent = [];
    S.mon.series = { ts: [], vram: [], ram: [], util: [], temp: [], power: [] };
    S.mon.model = { state: 'ready', engine: 'llama_cpp', state_since_ms: Date.now(), requests_total: 0 };
    S.mon.status = { interval_ms: 1000 };
    S.mon.sample = { ts_ms: Date.now(), gpus: [{ name: 'NVIDIA GeForce RTX 4080 SUPER', source: 'mock', vram_used_mib: 2000, vram_total_mib: 16384 }], ram: { used_bytes: 8 * 1073741824, total_bytes: 32 * 1073741824 } };
    const monitor = await import('/js/screens/monitor.js');
    monitor.update('sample');
  });
  await page.waitForTimeout(600);
  const first = await page.evaluate(() => document.getElementById('mv-vram')?.textContent || '');
  await page.evaluate(async () => {
    window.__plinth.S.mon.sample.gpus[0].vram_used_mib = 6000;
    const monitor = await import('/js/screens/monitor.js');
    monitor.update('sample');
  });
  const seen = new Set();
  for (let i = 0; i < 14; i++) {
    await page.waitForTimeout(50);
    seen.add(await page.evaluate(() => document.getElementById('mv-vram')?.textContent || ''));
  }
  const last = await page.evaluate(() => document.getElementById('mv-vram')?.textContent || '');
  const num = (x) => Number(String(x).match(/[\d.]+/)?.[0] || 0);
  const middle = [...seen].filter((x) => num(x) > num(first) && num(x) < num(last));
  check('a live monitor number tweens through intermediate values and lands exactly', middle.length > 0 && last === '5.86 GB', `${first} -> ${[...seen].join(', ')}`);

  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.waitForTimeout(250);
  await go('#/workspace');
  await installAnimRecorder();
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(350);
  const reduced = await page.evaluate(() => ({
    reduce: matchMedia('(prefers-reduced-motion: reduce)').matches,
    shift: getComputedStyle(document.documentElement).getPropertyValue('--motion-shift-lg').trim(),
    press: getComputedStyle(document.documentElement).getPropertyValue('--motion-press-scale').trim(),
    railInline: document.querySelector('.rail-ind')?.style.transform || '',
    railComputed: getComputedStyle(document.querySelector('.rail-ind')).transform,
  }));
  const reducedViews = (await anims()).filter((a) => a.cls === 'view');
  check('reduced motion collapses travel tokens and skips the view slide', reduced.reduce && reduced.shift === '0px' && reduced.press === '1' && reducedViews.length === 0, JSON.stringify({ ...reduced, viewAnimations: reducedViews.length }));
  check('reduced motion puts the rail indicator at its destination', matrixY(reduced.railComputed) === matrixY(reduced.railInline), JSON.stringify(reduced));
  await page.screenshot({ path: `${out}/reduced-motion-settings.png` });

  const errors = app.logs.filter((l) => /error/i.test(l));
  check('no console errors during the motion checks', !errors.length, errors.join(' | '));
  console.log(`\n${problems ? `${problems} check(s) failed` : 'all checks passed'} — screenshots in ${out}`);
} finally {
  await app.close();
}
process.exit(problems ? 1 : 0);
