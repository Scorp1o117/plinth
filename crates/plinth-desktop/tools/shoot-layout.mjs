// Layout check: cards that share a grid row must have the same height (bottoms line up).
// Mock backend, every screen in light and dark at 1280x800, plus the rail at 1280x720 and 1600x900, and a row audit that
// lists every grid/flex row whose cards differ in height.   node tools/shoot-layout.mjs <outDir> [--audit-only]
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/lay`;
const auditOnly = process.argv.includes('--audit-only');
// --lang en | zh-CN: switch the interface language first (the same call as Settings > Appearance > Language)
const lang = process.argv.includes('--lang') ? process.argv[process.argv.indexOf('--lang') + 1] : null;
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9293 });
const { page } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);

const audit = async (label) => {
  const r = await page.evaluate(AUDIT), f = await page.evaluate(FIT);
  console.log(`AUDIT ${label}: ${r.length ? '\n  ' + r.join('\n  ') : 'ok'}`);
  if (f.length) console.log(`FIT ${label}:\n  ${f.join('\n  ')}`);
  return r.length + f.length;
};

let uneven = 0;
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2000);
  if (lang) { await page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, lang); await page.waitForTimeout(500); }
  // one screenshot per screenful (the page scrolls inside #main), in light and dark
  const shotT = async (name, paged = true) => {
    for (const t of ['light', 'dark']) {
      await theme(t); await page.waitForTimeout(350);
      if (auditOnly) continue;
      const { sh, ch } = await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; return { sh: m.scrollHeight, ch: m.clientHeight }; });
      const n = paged ? Math.min(4, Math.ceil((sh - 4) / ch)) : 1;
      for (let p = 0; p < n; p++) {
        await page.evaluate((y) => { document.getElementById('main').scrollTop = y; }, p * (ch - 80));
        await page.waitForTimeout(150);
        await page.screenshot({ path: `${out}/${name}${n > 1 ? `-${p + 1}` : ''}-${t}.png` });
      }
      await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
    }
    await theme('light');
  };  // onboarding steps
  await audit('onb-0');
  await shotT('onboarding-1-welcome', false);
  for (let i = 1; i <= 3; i++) {
    await click('#onb-next'); await page.waitForTimeout(500);
    if (i === 2) { await click('#onb .row.pick >> nth=0').catch(() => {}); await page.waitForTimeout(600); }
    uneven += await audit(`onb-${i}`);
    await shotT(`onboarding-${i + 1}`, false);
  }
  await click('#onb [data-action="onb-skip"]');
  await page.waitForTimeout(400);
  // rail at three window sizes
  for (const [w, h] of [[1280, 720], [1280, 800], [1600, 900]]) {
    await page.setViewportSize({ width: w, height: h }); await page.waitForTimeout(300);
    if (!auditOnly) await page.screenshot({ path: `${out}/rail-${w}x${h}.png`, clip: { x: 0, y: 0, width: 220, height: h } });
    const bad = await page.evaluate(() => [...document.querySelectorAll('.rail-item')].filter((a) => { const r = a.getBoundingClientRect(); return r.bottom > innerHeight || !document.querySelector(`symbol[id="${a.querySelector('use').getAttribute('href').split('#')[1]}"]`) && false; }).map((a) => a.dataset.nav));
    const rail = await page.evaluate(() => { const r = document.querySelector('.rail'); return { scroll: r.scrollHeight > r.clientHeight }; });
    console.log(`RAIL ${w}x${h}: ${bad.length ? 'cut off: ' + bad : 'all items on screen'}${rail.scroll ? ', rail scrolls' : ''}`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  // workspace empty
  await go('workspace'); uneven += await audit('workspace-empty'); await shotT('workspace-empty');
  // pick a model so prepare, workspace, tuning and chat have content
  await go('models/find');
  uneven += await audit('models'); await shotT('models-find');
  await page.fill('#q', 'Qwen2.5-7B'); await click('[data-action="models-search"]'); await page.waitForTimeout(700);
  await click('[data-action="model-use"] >> nth=0'); await page.waitForTimeout(700);
  await go('prepare'); uneven += await audit('prepare-plan'); await shotT('prepare-plan');
  await go('models/find'); await page.fill('#q', ''); await click('[data-action="models-search"]'); await page.waitForTimeout(500);
  await click('[data-action="model-detail"] >> nth=0'); await page.waitForTimeout(600);
  uneven += await audit('model-detail'); await shotT('model-detail');
  await page.keyboard.press('Escape');
  // object-first shell coverage: workspace, prepare configuration, chat, downloaded models, monitor live and logs; a real backend covers the request history
  for (const [n, name] of [['workspace', 'workspace'], ['prepare/config', 'prepare-config'], ['chat', 'chat'], ['models/downloaded', 'models-downloaded'], ['monitor', 'monitor-live'], ['monitor/logs', 'monitor-logs']]) { await go(n); uneven += await audit(name); await shotT(name); }
  // the context length's typed field above its slider (issue #53) at the CSS viewport each display scaling leaves: 1280x800
  // at 100%, 853x533 at 150% and the app's own 720x400 floor at 200% (a 1440x800 desktop). The pair is shot on its own, in
  // both themes, so the field and the slider are readable at the sizes the row audit would otherwise bury in a full page.
  const bounds = await page.evaluate(() => {
    const field = document.getElementById('ctx-num'), range = document.getElementById('p-ctx');
    return field && range ? { field: [field.min, field.max, field.step], slider: [range.min, range.max, range.step], value: [field.value, range.value] } : null;
  });
  console.log(`CTX bounds: ${JSON.stringify(bounds)}`);
  for (const [w, h, name] of [[1280, 800, 'ctx-field-100'], [853, 533, 'ctx-field-150'], [720, 400, 'ctx-field-200']]) {
    await page.setViewportSize({ width: w, height: h }); await page.waitForTimeout(400);
    await go('prepare/config'); uneven += await audit(name);
    if (auditOnly) continue;
    const pair = page.locator('[data-view=tuning] .param[data-k=ctx]');
    // the top of the scroll area, not just "visible": the save bar is sticky over the bottom of it
    await pair.evaluate((e) => { e.scrollIntoView({ block: 'start' }); const m = document.getElementById('main'); m.scrollTop = Math.max(0, m.scrollTop - 8); });
    for (const t of ['light', 'dark']) { await theme(t); await page.waitForTimeout(250); await pair.screenshot({ path: `${out}/${name}-${t}.png` }); }
    await theme('light');
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  // the history tab needs the real backend: shoot-monitor-layout.mjs
  await go('settings'); uneven += await audit('settings'); await shotT('settings');
  await go('help/feedback'); uneven += await audit('help-feedback'); await shotT('help-feedback');
  await go('help'); uneven += await audit('help'); await shotT('help');
  // the Hugging Face token field of 设置 › 网络: empty, typed with the eye open, and saved (shown as dots)
  await go('settings');
  const net = page.locator('section[aria-labelledby="h-net"]');
  const shotNet = async (name) => { if (auditOnly) return; for (const t of ['light', 'dark']) { await theme(t); await page.waitForTimeout(250); await net.scrollIntoViewIfNeeded(); await net.screenshot({ path: `${out}/${name}-${t}.png` }); } };
  await shotNet('settings-token-empty');
  await page.fill('#s-hf-token', 'hf_exampleTokenForTheScreenshot0000');
  await click('[data-action="tok-toggle"]'); await shotNet('settings-token-typed');
  await click('[data-action="tok-save"]'); await page.waitForTimeout(600); await shotNet('settings-token-saved');
  uneven += await audit('settings-token-saved');
  // the studio row (slab beside the engine card) must end on the same line in a larger window too, and the model list's aside stays put
  await page.setViewportSize({ width: 1600, height: 900 }); await page.waitForTimeout(300);
  for (const [n, name] of [['workspace', 'workspace-1600x900'], ['models', 'models-find-1600x900']]) { await go(n); uneven += await audit(name); await shotT(name, false); }
  await page.setViewportSize({ width: 1280, height: 800 });
  console.log(`uneven rows: ${uneven}`);
} finally {
  console.log(app.logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors');
  await app.close();
}
