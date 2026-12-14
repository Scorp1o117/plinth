// Object-first routes: the rail order, every old address landing on its new home, Back after a replaceState redirect,
// tab clicks and their focus, the hidden Prepare configuration state, and the in-app error-action targets. Mock backend.
//   node tools/check-routes.mjs        build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { launch } from './drive.mjs';

// --lang en | zh-CN: the same checks with the interface in that language (default zh-CN). The labels are the ones in the glossary.
const lang = process.argv.includes('--lang') ? process.argv[process.argv.indexOf('--lang') + 1] : 'zh-CN';
const L = lang === 'en'
  ? { rail: 'Studio,Instances,Models,Engines,Chat,Monitor,Settings,Help', studio: 'Studio', instances: 'Instances', models: 'Models', engines: 'Engines', monitor: 'Monitor', help: 'Help', runOptions: 'Run options', params: 'Launch parameters', prepare: 'Prepare', downloads: 'Downloads', servers: 'Running', library: 'Downloaded & imported', stale: ['“Parameters” page', '“Assets” page', '“Logs” page', '“Feedback” page', 'Assets page', 'Logs page', 'Feedback page'] }
  : { rail: '工作台,运行管理,模型,引擎,对话,监控,设置,帮助与反馈', studio: '工作台', instances: '运行管理', models: '模型', engines: '引擎', monitor: '监控', help: '帮助与反馈', runOptions: '运行选项', params: '启动参数', prepare: '准备', downloads: '下载', servers: '正在运行', library: '已下载和导入', stale: ['“参数”页', '参数页', '“资产”页', '资产页', '“日志”页', '日志页', '“反馈”页', '反馈页'] };
// PLINTH_MOCK_DATA: a throw-away profile whose settings.json names a free gateway_port, for a machine where the demo
// backend's default port (17870) already belongs to a running Plinth. Unset, launch() makes its own fresh profile as
// before. Only the launched profile changes here; every assertion below stays as it is.
const app = await launch({ port: 9295, data: process.env.PLINTH_MOCK_DATA });
const { page } = app;
const results = [];
const check = (name, ok, detail = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const go = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(500); };
// what is on screen: the hash, the highlighted rail entry, the visible panel, the selected tab, the page title,
// and which inner monitor tab panel is visible (the monitor tabs share one outer panel)
const where = () => page.evaluate(() => ({
  hash: location.hash,
  nav: [...document.querySelectorAll('.rail-item[aria-current="page"]')].map((a) => a.dataset.nav).join(','),
  panels: [...document.querySelectorAll('[data-view]:not([hidden])')].map((s) => s.dataset.view).join(','),
  tab: document.querySelector('[data-view]:not([hidden]) .view-tabs .tab[aria-selected="true"]')?.id || '',
  h1: document.querySelector('[data-view]:not([hidden]) h1')?.textContent || '',
  rail: [...document.querySelectorAll('.rail-item')].map((a) => a.dataset.nav).join(','),
  sub: ['m-live', 'm-api', 'm-benchtab', 'm-logs'].filter((id) => { const n = document.getElementById(id); return n && !n.hidden && !n.closest('[data-view]')?.hidden; }).join(','),
  active: document.activeElement?.id || '',
  viewTabs: document.querySelectorAll('[data-view]:not([hidden]) > .view-tabs').length,
}));
const expect = async (name, hash, want) => {
  await go(hash);
  const w = await where();
  const bad = Object.entries(want).filter(([k, v]) => w[k] !== v).map(([k, v]) => `${k}=${JSON.stringify(w[k])} (want ${JSON.stringify(v)})`);
  check(name, !bad.length, bad.join('; '));
  return w;
};
const clickAction = async (action) => {
  await page.evaluate((a) => {
    document.getElementById('route-action-probe')?.remove();
    document.body.insertAdjacentHTML('beforeend', `<button id="route-action-probe" data-action="${a}">probe</button>`);
    document.getElementById('route-action-probe').click();
    document.getElementById('route-action-probe')?.remove();
  }, action);
  await page.waitForTimeout(500);
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2000);
  if (lang !== 'zh-CN') { await page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, lang); await page.waitForTimeout(400); }
  await page.click('#onb [data-action="onb-skip"]', { timeout: 8000 });
  await page.waitForTimeout(400);

  const w0 = await where();
  check('the rail has the object-first entries, in order', w0.rail === 'workspace,instances,models,engines,chat,monitor,settings,help', w0.rail);
  const labels = await page.evaluate(() => [...document.querySelectorAll('.rail-item span')].map((s) => s.textContent).join(','));
  check('rail labels', labels === L.rail, labels);

  // old addresses: they keep working, but their address is replaced by the object-first one
  await expect('#/tuning -> prepare/config', '#/tuning', { hash: '#/prepare/config', nav: '', panels: 'params', tab: '', h1: L.params, viewTabs: 0 });
  await expect('#/workspace/tuning -> prepare/config', '#/workspace/tuning', { hash: '#/prepare/config', nav: '', panels: 'params', tab: '', h1: L.params, viewTabs: 0 });
  await expect('#/assets -> models/downloaded', '#/assets', { hash: '#/models/downloaded', nav: 'models', panels: 'assets', tab: 'vt-models-downloaded', h1: L.models });
  await expect('#/logs -> monitor/logs', '#/logs', { hash: '#/monitor/logs', nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-logs', h1: L.monitor, sub: 'm-logs' });
  await expect('#/feedback -> help/feedback', '#/feedback', { hash: '#/help/feedback', nav: 'help', panels: 'feedback', tab: 'vt-help-feedback', h1: L.help });
  await expect('#/monitor/hist -> monitor/logs', '#/monitor/hist', { hash: '#/monitor/logs', nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-logs', sub: 'm-logs' });

  // the redirect replaces the entry: Back does not bounce through the old address
  await go('#/workspace'); await go('#/logs'); await page.goBack(); await page.waitForTimeout(500);
  check('Back after a redirect goes to the page before, not to the old address', (await where()).hash === '#/workspace', (await where()).hash);

  // new addresses and defaults
  await expect('#/workspace', '#/workspace', { nav: 'workspace', panels: 'workspace', tab: '', h1: L.studio, viewTabs: 0 });
  await expect('#/engines', '#/engines', { nav: 'engines', panels: 'engines', tab: '', h1: L.engines, viewTabs: 0 });
  await expect('#/instances', '#/instances', { nav: 'instances', panels: 'instances', tab: '', h1: L.instances, viewTabs: 0 });
  // 运行管理 (0.1.9): the two cards the page is built from, the unified API address the gateway serves, and — whatever
  // the backend answered — words on screen instead of a raw { code, params } object (the demo backend has no instance
  // commands yet, so this is the state it shows there).
  const ins = await page.evaluate(() => {
    const view = document.querySelector('[data-view=instances]');
    const text = view?.innerText || '';
    return {
      list: document.getElementById('h-inslist')?.textContent || '',
      api: document.getElementById('h-insapi')?.textContent || '',
      address: view?.querySelector('.keybox')?.textContent || '',
      raw: /instance_[a-z_]+|\{\s*"code"/.test(text),
      routing: view?.querySelector('.ins-routing')?.dataset.routing || '',
    };
  });
  check('the instances page draws its list card and its unified API card', !!ins.list && !!ins.api, JSON.stringify(ins));
  check('...the API card names the loopback /v1 address the gateway serves', /^http:\/\/127\.0\.0\.1:\d+\/v1$/.test(ins.address), ins.address);
  check('...and no raw error object or code reaches the page', !ins.raw, ins.address);
  check('...and it says whether /v1 routes the instances yet', ['on', 'off'].includes(ins.routing), ins.routing);
  await expect('#/models defaults to my models', '#/models', { nav: 'models', panels: 'assets', tab: 'vt-models-downloaded', h1: L.models });
  const importOpen = await page.$('[data-view=assets] [data-action="import-open"]');
  check('the empty library keeps an import action', !!importOpen);
  if (importOpen) {
    await importOpen.click(); await page.waitForTimeout(700);
    const wi = await where();
    check('...and it reaches the import form on find models', wi.hash === '#/models/find' && wi.panels === 'models' && wi.active === 'imp-path', `${wi.hash} active=${wi.active}`);
  }
  await expect('#/models/find', '#/models/find', { nav: 'models', panels: 'models', tab: 'vt-models-find', h1: L.models });
  await expect('#/monitor defaults to overview', '#/monitor', { nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-live', h1: L.monitor, sub: 'm-live' });
  await expect('#/monitor/api', '#/monitor/api', { nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-api', sub: 'm-api' });
  await expect('#/monitor/bench', '#/monitor/bench', { nav: 'monitor', panels: 'monitor', tab: 'vt-monitor-bench', sub: 'm-benchtab' });
  await expect('#/help defaults to help', '#/help', { nav: 'help', panels: 'help', tab: 'vt-help-help', h1: L.help });
  await expect('#/prepare is deep-linkable but not a rail page', '#/prepare', { nav: '', panels: 'prepare', tab: '', h1: L.prepare, viewTabs: 0 });
  await expect('#/prepare/confirm canonicalizes', '#/prepare/confirm', { hash: '#/prepare', nav: '', panels: 'prepare', tab: '', h1: L.prepare, viewTabs: 0 });
  await expect('#/prepare/config opens custom configuration', '#/prepare/config', { nav: '', panels: 'params', tab: '', h1: L.params, viewTabs: 0 });
  await expect('#/models/params/<id> opens the same editor for one model', '#/models/params/demo%2Fmodel%2Fmain%2Fdemo.gguf', { hash: '#/models/params/demo%2Fmodel%2Fmain%2Fdemo.gguf', nav: 'models', panels: 'params', tab: '', h1: L.params, viewTabs: 0 });
  // The persistent Downloads entry (#235): a page under the top bar, not a rail object, reachable from every screen.
  await expect('#/downloads is one page behind the top bar', '#/downloads', { hash: '#/downloads', nav: '', panels: 'downloads', tab: '', h1: L.downloads, viewTabs: 0 });
  await expect('#/downloads/active canonicalizes', '#/downloads/active', { hash: '#/downloads', panels: 'downloads', h1: L.downloads, viewTabs: 0 });
  {
    const entry = await page.evaluate(() => {
      const a = document.getElementById('download-entry');
      const count = document.getElementById('download-count');
      return { href: a?.getAttribute('href') || '', label: a?.querySelector('[data-i18n]')?.textContent || '', aria: a?.getAttribute('aria-label') || '', countHidden: !!count?.hidden, meterHidden: !!document.getElementById('download-meter')?.hidden, onTopBar: !!a?.closest('.topbar'), current: a?.getAttribute('aria-current') };
    });
    check('the top bar always shows the downloads entry', entry.href === '#/downloads' && entry.label === L.downloads && entry.onTopBar, JSON.stringify(entry));
    check('...with no fake count or bar while nothing downloads', entry.countHidden && entry.meterHidden && entry.aria === (lang === 'en' ? 'Open downloads' : '打开下载管理'), JSON.stringify(entry));
    check('...marked as the current page when its page is open', entry.current === 'page', entry.current);
  }
  {
    // The models page is an object space: running servers above the library, one library row per model, and the
    // selected object's context beside it. No second server object for a stopped model.
    const objects = await page.evaluate(() => {
      const view = document.querySelector('[data-view=assets]');
      return {
        servers: document.getElementById('h-model-servers')?.textContent || '',
        library: document.getElementById('h-model-library')?.textContent || '',
        detail: !!document.getElementById('model-detail'),
        rows: view?.querySelectorAll('.lib-list > li').length || 0,
        serverRows: view?.querySelectorAll('.server-card').length || 0,
        params: view?.querySelectorAll('[data-action="asset-params"]').length || 0,
      };
    });
    check('models separates running and local files', objects.servers === L.servers && objects.library === L.library, JSON.stringify(objects));
    check('...with the selected object context beside the list', objects.detail, JSON.stringify(objects));
    check('...no server card while nothing runs, and every library row reaches the parameter surface', objects.serverRows === 0 && objects.params === objects.rows, JSON.stringify(objects));
  }
  {
    // A repeated download (#235): the same file while it is still downloading does not create a second task — the entry
    // counts it, the page holds the row, and the duplicate lands on that row with a sentence instead of a second row.
    const dup = await page.evaluate(async () => {
      const { S, notify } = await import('./js/store.js');
      const dl = await import('./js/screens/downloads.js');
      S.run = {
        task_id: 'task-dup', mode: 'prepare_and_start',
        plan: { repo: 'o/dup', file: 'dup.gguf', engine: 'llama_cpp', name: 'Duplicate fixture' },
        steps: { check: { state: 'done' }, download: { state: 'running', phase: 'downloading', bytes_done: 5e8, bytes_total: 1e9, pct: 0.5, rate_bps: 2e7, rate_ts: Date.now(), bytes_ts: Date.now() }, convert: { state: 'todo' }, launch: { state: 'todo' } },
        error: null, finished: false, cancelled: false, started: Date.now(),
      };
      notify('run'); // what the store does when a run arrives: the shell's entry and count are drawn from that
      location.hash = '#/workspace';
      await new Promise((r) => setTimeout(r, 500));
      dl.jumpToDuplicate(S.run);
      await new Promise((r) => setTimeout(r, 900));
      const row = document.getElementById('download-task-dup');
      const res = {
        hash: location.hash,
        note: !!document.getElementById('dl-dup-note'),
        row: !!row,
        highlighted: !!row?.classList.contains('is-highlighted'),
        count: document.getElementById('download-count')?.textContent || '',
        countShown: !document.getElementById('download-count')?.hidden,
        meterShown: !document.getElementById('download-meter')?.hidden,
        pause: !!row?.querySelector('[data-action="dl-pause"]'),
      };
      S.run = null;
      return res;
    });
    check('a repeated download lands on the row that is already going', dup.hash === '#/downloads' && dup.note && dup.row && dup.highlighted, JSON.stringify(dup));
    check('...the top-bar entry counts it, with a real total and this row\'s own pause', dup.countShown && dup.count === '1' && dup.meterShown && dup.pause, JSON.stringify(dup));
  }
  await expect('an unknown tab shows the first tab', '#/models/nope', { nav: 'models', panels: 'assets', tab: 'vt-models-downloaded' });
  await expect('an unknown view shows the workspace', '#/nope', { nav: 'workspace', panels: 'workspace' });
  for (const v of ['chat', 'settings']) await expect(`#/${v}`, `#/${v}`, { nav: v, panels: v, tab: '' });

  // tabs by click: the selected tab keeps focus after the same-view route render
  await go('#/monitor');
  for (const tab of ['api', 'bench', 'logs', 'live']) {
    await page.click(`[data-view]:not([hidden]) #vt-monitor-${tab}`); await page.waitForTimeout(500);
    const w = await where();
    const sub = { live: 'm-live', api: 'm-api', bench: 'm-benchtab', logs: 'm-logs' }[tab];
    check(`click the monitor tab ${tab}`, w.hash === `#/monitor/${tab}` && w.panels === 'monitor' && w.tab === `vt-monitor-${tab}` && w.sub === sub && w.active === `vt-monitor-${tab}`, JSON.stringify(w));
  }
  const duplicateMonitorIds = await page.evaluate(() => {
    const seen = new Map();
    for (const n of document.querySelectorAll('[data-view="monitor"] [id]')) if (n.id) seen.set(n.id, (seen.get(n.id) || 0) + 1);
    return [...seen.entries()].filter(([, n]) => n > 1).map(([id]) => id);
  });
  check('monitor tab markup has no duplicate ids', !duplicateMonitorIds.length, duplicateMonitorIds.join(','));

  await go('#/monitor/logs'); await page.waitForTimeout(800);
  const monLogs = await page.evaluate(() => ({
    range: !!document.querySelector('input[name="mon_range"]:checked'),
    modelFilter: !!document.getElementById('m-model'),
    refresh: !!document.querySelector('[data-action="mon-refresh"]'),
    csv: !!document.querySelector('[data-action="mon-export"]'),
    activity: !!document.getElementById('log-box'),
    histText: document.getElementById('m-hist')?.innerText.trim().length || 0,
  }));
  check('monitor/logs keeps request history filters, CSV and the activity log reachable', monLogs.range && monLogs.modelFilter && monLogs.refresh && monLogs.csv && monLogs.activity && monLogs.histText > 0, JSON.stringify(monLogs));

  await go('#/models');
  for (const [tab, panel] of [['find', 'models'], ['downloaded', 'assets']]) {
    await page.click(`[data-view]:not([hidden]) #vt-models-${tab}`); await page.waitForTimeout(500);
    const w = await where();
    check(`click the models tab ${tab}`, w.hash === `#/models/${tab}` && w.panels === panel && w.tab === `vt-models-${tab}` && w.active === `vt-models-${tab}`, JSON.stringify(w));
  }
  await go('#/help');
  await page.click('[data-view]:not([hidden]) #vt-help-feedback'); await page.waitForTimeout(500);
  const wh = await where();
  check('click the help tab feedback', wh.hash === '#/help/feedback' && wh.panels === 'feedback' && wh.active === 'vt-help-feedback', JSON.stringify(wh));

  // Prepare custom configuration is a page state, with an explicit way back to confirmation.
  await go('#/prepare/config');
  const back = await page.$('[data-view]:not([hidden]) [data-action="goto"][data-to="prepare"]');
  check('prepare/config has a back-to-confirmation control', !!back);
  if (back) { await back.click(); await page.waitForTimeout(500); check('...and it opens prepare', (await where()).hash === '#/prepare' && (await where()).panels === 'prepare', (await where()).hash); }

  // Links inside the app: object-first targets, not the removed first-level pages.
  await go('#/workspace');
  const find = await page.$('[data-view=workspace] #slab-main');
  check('workspace has a link to find models', !!find);
  if (find) { await find.click(); await page.waitForTimeout(500); const w = await where(); check('...and it opens models/find', w.hash === '#/models/find' && w.panels === 'models', w.hash); }

  await go('#/workspace');
  await clickAction('open-logs');
  const wl = await where(); check('the open-logs action goes to monitor/logs', wl.hash === '#/monitor/logs' && wl.panels === 'monitor' && wl.sub === 'm-logs', wl.hash);

  await go('#/workspace');
  const emptyLibrary = await page.evaluate(() => window.__plinth?.S.library.length === 0);
  await clickAction('choose-file');
  const cf0 = await where();
  check('choose-file with an empty library goes to discovery', emptyLibrary && cf0.hash === '#/models/find' && cf0.panels === 'models', `${cf0.hash} empty=${emptyLibrary}`);
  await go('#/workspace');
  await page.evaluate(() => { window.__plinth.S.library.push({ id: 'probe/model', repo: 'probe/model', files: [], size_gb: 0, source: 'download', path: '' }); });
  await clickAction('choose-file');
  const cf1 = await where();
  check('choose-file with models in the library goes to my models', cf1.hash === '#/models/downloaded' && cf1.panels === 'assets', cf1.hash);
  await page.evaluate(() => { window.__plinth.S.library.length = 0; });

  await go('#/workspace');
  await clickAction('open-params');
  const wp = await where();
  check('the open-params error action goes to prepare/config', wp.hash === '#/prepare/config' && wp.panels === 'params', wp.hash);

  // no stale text pointing at pages that no longer exist
  const stale = await page.evaluate(async (words) => {
    const bad = [];
    for (const h of ['#/workspace', '#/models', '#/models/find', '#/engines', '#/prepare', '#/prepare/config', '#/models/params/demo%2Fmodel%2Fmain%2Fdemo.gguf', '#/downloads', '#/chat', '#/monitor', '#/monitor/api', '#/monitor/bench', '#/monitor/logs', '#/settings', '#/help', '#/help/feedback']) {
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
