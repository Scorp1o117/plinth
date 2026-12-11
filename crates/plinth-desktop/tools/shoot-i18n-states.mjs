// Screens that need a state, in English and in Chinese on the mock backend: an error from the backend (the same code worded
// in both languages), the confirm dialog, a running model, a chat answer, a glossary term, and a language switch while the
// run is going.   node tools/shoot-i18n-states.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/states`;
mkdirSync(out, { recursive: true });
const app = await launch({ port: 9297 });
const { page } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const lang = (l) => page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, l);
const setSetting = (p) => page.evaluate(async (p) => { const m = await import('./js/api.js'); await m.api.setSettings(p); const s = await import('./js/store.js'); await s.refresh(['settings']); }, p);
const fit = async (label) => { const f = await page.evaluate(FIT); if (f.length) console.log(`FIT ${label}:\n  ${f.join('\n  ')}`); return f.length; };
const resetRun = () => page.evaluate(async () => { const s = await import('./js/store.js'); s.S.run = null; s.notify('run'); });
const useModel = async (q) => { await go('models/find'); await page.fill('#q', q); await click('[data-action="models-search"]'); await page.waitForTimeout(700); await click('[data-action="model-use"] >> nth=0'); await page.waitForTimeout(700); };
let problems = 0;
const shot = async (name, l, themes = ['light']) => {
  for (const t of themes) {
    await theme(t); await page.waitForTimeout(300);
    problems += await fit(`${name}-${l}`);
    await page.screenshot({ path: `${out}/${name}-${l}${themes.length > 1 ? '-' + t : ''}.png` });
  }
  await theme('light');
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2000);
  await lang('en'); await page.waitForTimeout(300);
  await click('#onb [data-action="onb-skip"]');
  await page.waitForTimeout(400);
  await useModel('Qwen2.5-0.5B');

  // 1. an error from the backend, in both languages
  for (const [mode, name] of [['download_all', 'error-downloads'], ['space', 'error-space']]) {
    await setSetting({ mock_fail: mode }); await resetRun();
    // not enough disk space needs a model bigger than the 2 GB the demo leaves free
    await useModel(mode === 'space' ? 'Qwen2.5-7B' : 'Qwen2.5-0.5B');
    await go('prepare'); await page.waitForTimeout(500);
    const before = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
    // not enough disk space is found when the plan is made, so there is nothing to click
    if (before && mode !== 'space') { await before.click(); await page.waitForTimeout(5000); }
    for (const l of ['en', 'zh-CN']) { await lang(l); await page.waitForTimeout(400); await shot(`prepare-${name}`, l); }
    await lang('en');
  }
  // the big-action confirm dialog (a download of more than the guard allows is not in the mock; the dialog is opened by hand)
  await setSetting({ mock_fail: 'start' }); await resetRun();
  await useModel('Qwen2.5-0.5B');
  await go('prepare');
  await page.waitForTimeout(400);
  const start = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
  if (start) { await start.click(); await page.waitForTimeout(7000); }
  for (const l of ['en', 'zh-CN']) { await lang(l); await page.waitForTimeout(400); await shot('prepare-error-start', l); }
  await lang('en');

  // 2. a run, with the language switched while it goes
  await setSetting({ mock_fail: '' }); await resetRun();
  await go('prepare'); await page.waitForTimeout(400);
  const run = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
  if (run) await run.click();
  await page.waitForTimeout(1500);
  await shot('prepare-running', 'en');
  await lang('zh-CN'); await page.waitForTimeout(500); await shot('prepare-running', 'zh-CN');
  await lang('en'); await page.waitForTimeout(500);
  await page.waitForFunction(() => document.querySelector('.notice.ok-note') || document.querySelector('.err-block'), null, { timeout: 40000 }).catch(() => {});
  await page.waitForTimeout(800);
  await shot('prepare-done', 'en');

  // 3. running model: workspace, chat, monitor
  await go('workspace'); await page.waitForTimeout(800);
  await shot('workspace-running', 'en', ['light', 'dark']);
  await go('chat'); await page.waitForTimeout(500);
  await page.fill('#chat-in', 'Hello, who are you?'); await click('#chat-in ~ button, [data-action="chat-send"]').catch(() => {});
  await page.waitForTimeout(9000);
  await shot('chat-answer', 'en', ['light', 'dark']);
  await lang('zh-CN'); await page.waitForTimeout(400); await shot('chat-answer', 'zh-CN');
  await lang('en');
  await go('monitor'); await page.waitForTimeout(1500);
  await shot('monitor-running', 'en', ['light', 'dark']);
  await go('monitor/logs'); await page.waitForTimeout(800); await shot('monitor-history', 'en');
  // 4. a glossary term dialog and the model detail
  await go('help'); await page.waitForTimeout(500); await shot('help-glossary', 'en', ['light', 'dark']);
  await go('workspace');
  const hintBtn = await page.$('[data-view]:not([hidden]) [data-action="term"]');
  if (hintBtn) { await hintBtn.click(); await page.waitForTimeout(500); await shot('term-dialog', 'en'); await page.keyboard.press('Escape'); }
  console.log(`fit problems: ${problems}`);
} finally {
  console.log(app.logs.filter((l) => /error|pageerror/i.test(l)).join('\n') || 'no console errors');
  await app.close();
}
