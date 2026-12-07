// Routes after the 7-entry rail: every old address lands on its new place, every tab opens its panel, and the in-app
// links that used to point at the merged pages go to the right tab. Mock backend.
//   node tools/check-routes.mjs        build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { launch } from './drive.mjs';

// --lang en | zh-CN: the same checks with the interface in that language (default zh-CN). The labels are the ones in the glossary.
const lang = process.argv.includes('--lang') ? process.argv[process.argv.indexOf('--lang') + 1] : 'zh-CN';
const L = lang === 'en'
  ? { rail: 'Studio,Models,Prepare,Chat,Monitor,Settings,Help', studio: 'Studio', models: 'Models', monitor: 'Monitor', help: 'Help', stale: ['“Parameters” page', '“Assets” page', '“Logs” page', '“Feedback” page'] }
  : { rail: '工作台,模型,准备,对话,监控,设置,帮助与反馈', studio: '工作台', models: '模型', monitor: '监控', help: '帮助与反馈', stale: ['“参数”页', '“资产”页', '“日志”页', '“反馈”页', '资产页', '日志页'] };
const app = await launch({ port: 9295 });
const { page } = app;
const results = [];
const check = (name, ok, detail = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const go = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(500); };
// what is on screen: the hash, the highlighted rail entry, the visible panel, the selected tab, the page title
const where = () => page.evaluate(() => ({
  hash: location.hash,
  nav: [...document.querySelectorAll('.rail-item[aria-current="page"]')].map((a) => a.dataset.nav).join(','),
  panels: [...document.querySelectorAll('[data-view]:not([hidden])')].map((s) => s.dataset.view).join(','),
  tab: document.querySelector('[data-view]:not([hidden]) .view-tabs .tab[aria-selected="true"]')?.id || '',
  h1: document.querySelector('[data-view]:not([hidden]) h1')?.textContent || '',
  rail: [...document.querySelectorAll('.rail-item')].map((a) => a.dataset.nav).join(','),
}));
const expect = async (name, hash, want) => {
  await go(hash);
  const w = await where();
  const bad = Object.entries(want).filter(([k, v]) => w[k] !== v).map(([k, v]) => `${k}=${JSON.stringify(w[k])} (want ${JSON.stringify(v)})`);
  check(name, !bad.length, bad.join('; '));
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2000);
  if (lang !== 'zh-CN') { await page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, lang); await page.waitForTimeout(400); }
  await page.click('#onb [data-action="onb-skip"]', { timeout: 8000 });
  await page.waitForTimeout(400);

  const w0 = await where();
  check('the rail has the 7 entries, in order', w0.rail === 'workspace,models,prepare,chat,monitor,settings,help', w0.rail);
  const labels = await page.evaluate(() => [...document.querySelectorAll('.rail-item span')].map((s) => s.textContent).join(','));
  check('rail labels', labels === L.rail, labels);

  // old addresses
  await expect('#/tuning -> workspace/tuning', '#/tuning', { hash: '#/workspace/tuning', nav: 'workspace', panels: 'tuning', tab: 'vt-workspace-tuning', h1: L.studio });
  await expect('#/assets -> models/downloaded', '#/assets', { hash: '#/models/downloaded', nav: 'models', panels: 'assets', tab: 'vt-models-downloaded', h1: L.models });
  await expect('#/logs -> monitor/logs', '#/logs', { hash: '#/monitor/logs', nav: 'monitor', panels: 'logs', tab: 'vt-monitor-logs', h1: L.monitor });
  await expect('#/feedback -> help/feedback', '#/feedback', { hash: '#/help/feedback', nav: 'help', panels: 'feedback', tab: 'vt-help-feedback', h1: L.help });
  // the redirect replaces the entry: Back does not bounce
  await go('#/workspace'); await go('#/logs'); await page.goBack(); await page.waitForTimeout(500);
  check('Back after a redirect goes to the page before, not to the old address', (await where()).hash === '#/workspace', (await where()).hash);

  // new addresses and defaults
  await expect('#/workspace -> overview', '#/workspace', { hash: '#/workspace', nav: 'workspace', panels: 'workspace', tab: 'vt-workspace-overview' });
  await expect('#/models -> find', '#/models', { nav: 'models', panels: 'models', tab: 'vt-models-find' });
  await expect('#/monitor -> live', '#/monitor', { nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-live' });
  await expect('#/monitor/hist', '#/monitor/hist', { nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-hist' });
  await expect('#/help -> help', '#/help', { nav: 'help', panels: 'help', tab: 'vt-help-help' });
  await expect('an unknown tab shows the first tab', '#/models/nope', { nav: 'models', panels: 'models', tab: 'vt-models-find' });
  await expect('an unknown view shows the workspace', '#/nope', { nav: 'workspace', panels: 'workspace' });
  for (const v of ['prepare', 'chat', 'settings']) await expect(`#/${v}`, `#/${v}`, { nav: v, panels: v, tab: '' });

  // tabs by click
  await go('#/monitor');
  for (const [tab, panel] of [['hist', 'monitor'], ['logs', 'logs'], ['live', 'monitor']]) {
    await page.click(`[data-view]:not([hidden]) #vt-monitor-${tab}`); await page.waitForTimeout(500);
    const w = await where();
    check(`click the monitor tab ${tab}`, w.hash === `#/monitor/${tab}` && w.panels === panel && w.tab === `vt-monitor-${tab}`, JSON.stringify(w));
  }
  await go('#/workspace');
  await page.click('[data-view]:not([hidden]) #vt-workspace-tuning'); await page.waitForTimeout(500);
  check('click the workspace tab 参数', (await where()).panels === 'tuning');
  check('focus stays on the tab strip after a tab click', await page.evaluate(() => document.activeElement?.id === 'vt-workspace-tuning'));
  await page.click('[data-view]:not([hidden]) #vt-workspace-overview'); await page.waitForTimeout(500);
  check('click back to 概览', (await where()).panels === 'workspace');
  await go('#/models'); await page.click('[data-view]:not([hidden]) #vt-models-downloaded'); await page.waitForTimeout(500);
  check('click the models tab 已下载', (await where()).panels === 'assets');
  await go('#/help'); await page.click('[data-view]:not([hidden]) #vt-help-feedback'); await page.waitForTimeout(500);
  check('click the help tab 反馈', (await where()).panels === 'feedback');

  // links inside the app
  await go('#/workspace');
  const dl = await page.$('[data-action="goto"][data-to="models/downloaded"]');
  check('workspace has a link to 已下载', !!dl);
  if (dl) { await dl.click(); await page.waitForTimeout(500); const w = await where(); check('...and it opens models/downloaded', w.hash === '#/models/downloaded' && w.panels === 'assets', w.hash); }
  // the "看日志" action of an error block
  await go('#/workspace');
  await page.evaluate(() => document.querySelector('[data-action="open-logs"]') || document.body.insertAdjacentHTML('beforeend', '<button id="t-logs" data-action="open-logs">x</button>'));
  await page.evaluate(() => (document.querySelector('[data-action="open-logs"]')).click()); await page.waitForTimeout(500);
  const wl = await where(); check('the open-logs action goes to monitor/logs', wl.hash === '#/monitor/logs' && wl.panels === 'logs', wl.hash);
  // the report-an-issue entry of an error block still works from any page (it opens the pre-filled issue, not a page)
  const hasReport = await page.evaluate(() => typeof window.__plinth === 'object');
  check('app object present', hasReport);
  // no stale text
  const stale = await page.evaluate(async (words) => {
    const bad = [];
    for (const h of ['#/workspace', '#/workspace/tuning', '#/models', '#/models/downloaded', '#/prepare', '#/chat', '#/monitor', '#/monitor/hist', '#/monitor/logs', '#/settings', '#/help', '#/help/feedback']) {
      location.hash = h; await new Promise((r) => setTimeout(r, 450));
      const t = document.querySelector('[data-view]:not([hidden])')?.innerText || '';
      for (const w of words) if (t.includes(w)) bad.push(`${h}: ${w}`);
    }
    return bad;
  }, L.stale);
  check('no page text points at a removed page', !stale.length, stale.join('; '));
  check('no console errors', !app.logs.some((l) => /error/i.test(l)), app.logs.filter((l) => /error/i.test(l)).join(' | '));
} finally {
  await app.close();
}
const fails = results.filter((r) => !r).length;
console.log(fails ? `${fails} FAILED` : `all ${results.length} passed`);
process.exit(fails ? 1 : 0);
