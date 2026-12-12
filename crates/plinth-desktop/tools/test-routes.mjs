// Object-first routes: legacy hashes keep working, hidden Prepare states canonicalize, and the default model tab is
// the library. Run: node --test tools/test-routes.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')));
i18n.setCatalogs({
  'zh-CN': JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8')),
  en: JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8')),
});
const { parse, hashOf, TABS, TITLES } = await import(pathToFileURL(path.join(js, 'routes.js')));

const route = (hash) => ({ ...parse(hash), canonical: hashOf(parse(hash)) });

test('the object-first rail model and engines exist, and prepare is not a tabbed view', () => {
  assert.ok(TITLES.engines, 'engines has a page title');
  assert.ok(TITLES.instances, 'instances has a page title');
  assert.equal(TABS.workspace, undefined, 'workspace has no visible tab strip');
  assert.equal(TABS.prepare, undefined, 'prepare has no visible tab strip');
  assert.equal(TABS.instances, undefined, 'instances is one page, not a tabbed view');
  assert.deepEqual(TABS.models.map(([k]) => k), ['downloaded', 'find']);
  assert.deepEqual(TABS.monitor.map(([k]) => k), ['live', 'api', 'bench', 'logs']);
});

test('the instances screen is a rail entry between workspace and models, and the shell has its panel', () => {
  const rail = readFileSync(path.join(js, 'rail.js'), 'utf8');
  const ids = [...rail.matchAll(/\{ id: '(\w+)'/g)].map((m) => m[1]);
  assert.deepEqual(ids, ['workspace', 'instances', 'models', 'engines', 'chat', 'monitor', 'settings', 'help'], '运行管理 sits second, right after the workspace');
  assert.match(rail, /\{ id: 'instances', icon: 'terminal', label: lz\('common\.instances'\) \}/, 'the entry has an icon and a catalog label (no CJK in code)');
  // The panel, its page head target and the module the router calls are the three places a view has to exist in.
  const html = readFileSync(path.join(ui, 'index.html'), 'utf8');
  assert.match(html, /<section class="view" data-view="instances" hidden aria-labelledby="h-instances"><\/section>/, 'index.html has the panel');
  const main = readFileSync(path.join(js, 'main.js'), 'utf8');
  assert.match(main, /import \* as instances from '\.\/screens\/instances\.js'/, 'main.js imports the panel');
  assert.match(main, /const SCREENS = \{ workspace, instances, /, 'main.js registers it by name');
  // The icon is a literal name here, and design/mockups/tools/check-icons.mjs only sees literals.
  const sprite = readFileSync(path.join(here, '..', '..', '..', 'design', 'icons', 'sprite.svg'), 'utf8');
  assert.ok(sprite.includes('<symbol id="i-terminal"'), 'the rail icon is in the committed sprite');
});

test('legacy first-level routes land in their object-first homes', () => {
  assert.deepEqual(route('#/tuning'), { view: 'prepare', tab: 'config', panel: 'params', model: '', moved: true, canonical: '#/prepare/config' });
  assert.deepEqual(route('#/assets'), { view: 'models', tab: 'downloaded', panel: 'assets', model: '', moved: true, canonical: '#/models/downloaded' });
  assert.deepEqual(route('#/logs'), { view: 'monitor', tab: 'logs', panel: 'monitor', model: '', moved: true, canonical: '#/monitor/logs' });
  assert.deepEqual(route('#/feedback'), { view: 'help', tab: 'feedback', panel: 'feedback', model: '', moved: true, canonical: '#/help/feedback' });
});

test('tab-specific legacy and compatibility routes canonicalize without losing functionality', () => {
  assert.deepEqual(route('#/workspace/tuning'), { view: 'prepare', tab: 'config', panel: 'params', model: '', moved: true, canonical: '#/prepare/config' });
  assert.deepEqual(route('#/workspace/overview'), { view: 'workspace', tab: undefined, panel: 'workspace', model: '', moved: true, canonical: '#/workspace' });
  assert.deepEqual(route('#/prepare/confirm'), { view: 'prepare', tab: undefined, panel: 'prepare', model: '', moved: true, canonical: '#/prepare' });
  assert.deepEqual(route('#/monitor/hist'), { view: 'monitor', tab: 'logs', panel: 'monitor', model: '', moved: true, canonical: '#/monitor/logs' });
});

test('the per-model parameter editor keeps the model id in its address', () => {
  const r = parse('#/models/params/owner%2Frepo%2Fmain%2Ffile.gguf');
  assert.equal(r.view, 'models');
  assert.equal(r.tab, 'params');
  assert.equal(r.panel, 'params');
  assert.equal(r.model, 'owner%2Frepo%2Fmain%2Ffile.gguf');
  assert.equal(r.moved, false);
  // an unencoded id (a hand-written or prototype link) is kept whole and decoded by the screen
  assert.equal(parse('#/models/params/owner/repo/main/file.gguf').model, 'owner/repo/main/file.gguf');
});

test('defaults and direct object routes resolve to the right panels', () => {
  assert.deepEqual(route('#/models'), { view: 'models', tab: 'downloaded', panel: 'assets', model: '', moved: false, canonical: '#/models/downloaded' });
  assert.deepEqual(route('#/models/find'), { view: 'models', tab: 'find', panel: 'models', model: '', moved: false, canonical: '#/models/find' });
  assert.deepEqual(route('#/engines'), { view: 'engines', tab: undefined, panel: 'engines', model: '', moved: false, canonical: '#/engines' });
  assert.deepEqual(route('#/instances'), { view: 'instances', tab: undefined, panel: 'instances', model: '', moved: false, canonical: '#/instances' });
  assert.deepEqual(route('#/prepare'), { view: 'prepare', tab: undefined, panel: 'prepare', model: '', moved: false, canonical: '#/prepare' });
  assert.deepEqual(route('#/monitor/api'), { view: 'monitor', tab: 'api', panel: 'monitor', model: '', moved: false, canonical: '#/monitor/api' });
  assert.deepEqual(route('#/monitor/bench'), { view: 'monitor', tab: 'bench', panel: 'monitor', model: '', moved: false, canonical: '#/monitor/bench' });
});

test('backend error actions land in the object-first shell', () => {
  const main = readFileSync(path.join(js, 'main.js'), 'utf8');
  const errors = readFileSync(path.join(here, '..', 'src', 'real', 'errors.rs'), 'utf8');
  const util = readFileSync(path.join(js, 'util.js'), 'utf8');
  assert.match(errors, /GO_PARAMS: Next = \("act\.go_params", "open_params"\)/, 'the backend names the parameters action');
  assert.match(main, /'open-params'.*params\.currentId.*models\/params\/.*encodeURIComponent.*prepare\/config/, 'open the selected model editor and fall back when there is no id');
  assert.match(main, /'choose-file'\(\) \{ go\(S\.library\.length \? 'models\/downloaded' : 'models\/find'\); \}/, 'choose-file picks the library when it has models and discovery when it is empty');
  assert.match(util, /replaceAll\('_', '-'\)/, 'snake_case backend actions resolve to the shell\'s kebab-case actions');
});

test('a coded gateway failure renders as words in both monitor API surfaces', () => {
  const logs = readFileSync(path.join(js, 'screens/logs.js'), 'utf8');
  const monitor = readFileSync(path.join(js, 'screens/monitor.js'), 'utf8');
  assert.match(logs, /export const gatewayErrorHtml/, 'logs owns the shared gateway-error renderer');
  assert.ok(logs.includes('msgText(e)'), 'coded backend failures are turned into words');
  assert.ok(monitor.includes('gatewayErrorHtml(g.error)'), 'the monitor API card uses the same renderer');
  i18n.setLanguage('zh-CN');
  assert.match(i18n.msgText({ code: 'gateway_port_taken', params: { port: 17870 } }), /端口 17870/);
  i18n.setLanguage('en');
  assert.match(i18n.msgText({ code: 'gateway_port_taken', params: { port: 17870 } }), /Port 17870/);
});

test('the persistent downloads page is one view behind the top bar, and its old tab-shaped addresses canonicalize', () => {
  assert.ok(TITLES.downloads, 'downloads has a page title');
  assert.equal(TABS.downloads, undefined, 'one page, no tab strip');
  assert.deepEqual(route('#/downloads'), { view: 'downloads', tab: undefined, panel: 'downloads', model: '', moved: false, canonical: '#/downloads' });
  assert.deepEqual(route('#/downloads/active'), { view: 'downloads', tab: undefined, panel: 'downloads', model: '', moved: true, canonical: '#/downloads' });
  // The shell has the panel, the module and the top-bar entry, in that order (a route without them is a blank page).
  const html = readFileSync(path.join(ui, 'index.html'), 'utf8');
  assert.match(html, /<section class="view" data-view="downloads" hidden aria-labelledby="h-downloads"><\/section>/, 'index.html has the panel');
  assert.match(html, /<a class="download-entry" id="download-entry" href="#\/downloads" data-nav="downloads">/, 'the top bar has the persistent entry');
  const main = readFileSync(path.join(js, 'main.js'), 'utf8');
  assert.match(main, /import \* as downloads from '\.\/screens\/downloads\.js'/, 'main.js imports the panel');
  assert.match(main, /const SCREENS = \{ workspace, instances, models, engines, prepare, downloads, /, 'main.js registers it by name');
  assert.match(main, /downloadEntryView\(liveDownloads\(\)\)/, 'the entry is drawn from the real run state');
});

test('the rail and the old addresses are unchanged by the downloads entry, and the model page keeps its object tabs', () => {
  const rail = readFileSync(path.join(js, 'rail.js'), 'utf8');
  const ids = [...rail.matchAll(/\{ id: '(\w+)'/g)].map((m) => m[1]);
  assert.deepEqual(ids, ['workspace', 'instances', 'models', 'engines', 'chat', 'monitor', 'settings', 'help'], 'downloads is not a rail object');
  for (const [hash, canonical] of [['#/tuning', '#/prepare/config'], ['#/assets', '#/models/downloaded'], ['#/logs', '#/monitor/logs'], ['#/feedback', '#/help/feedback'], ['#/prepare/confirm', '#/prepare'], ['#/monitor/hist', '#/monitor/logs']]) {
    assert.equal(route(hash).canonical, canonical, `${hash} still lands on ${canonical}`);
  }
  assert.deepEqual(route('#/models').canonical, '#/models/downloaded', 'the model page opens on my models');
  assert.deepEqual(route('#/models/find'), { view: 'models', tab: 'find', panel: 'models', model: '', moved: false, canonical: '#/models/find' });
  // The model-level parameter page is a page of the Models view (issue #219): it keeps the model id after the page name.
  assert.equal(route('#/models/params/qwen4').view, 'models');
  assert.equal(route('#/models/params/qwen4').tab, 'params');
  assert.equal(route('#/models/params/qwen4').panel, 'params');
});

test('every launch-parameter entry point lands on the one existing surface', () => {
  const assets = readFileSync(path.join(js, 'screens/assets.js'), 'utf8');
  const prepare = readFileSync(path.join(js, 'screens/prepare.js'), 'utf8');
  const workspace = readFileSync(path.join(js, 'screens/workspace.js'), 'utf8');
  const tuning = readFileSync(path.join(js, 'screens/tuning.js'), 'utf8');
  // The model library row, the running server card and the right-hand context all go through the same action.
  assert.match(assets, /data-action="asset-params"/, 'library rows and the server card carry the parameter entry');
  assert.match(assets, /async 'asset-params'\(b\)/, 'the entry changes the selection, then opens the shared page');
  assert.match(assets, /models\/params\//, 'it lands on the one editor, at the selected model');
  assert.match(assets, /: 'prepare\/config'/, 'with no selected file it still lands on Prepare custom configuration');
  // A download in flight is cancelled by a selection change, so that case asks first instead of doing it silently.
  assert.match(assets, /params_stops_download/, 'switching the selection away from a live download asks');
  // Prepare's own custom-run-configuration button, and the workspace's entry to it.
  assert.match(prepare, /data-action="goto" data-to="prepare\/config"/, 'Prepare opens it for the selected model');
  assert.match(workspace, /data-action="goto" data-to="prepare\/config"/, 'the workspace current model opens it too');
  // One editor: the page says so, and no second page/JSON path exists in this release.
  assert.match(tuning, /shared_surface_note/, 'the shared page says it is the one surface');
  assert.match(readFileSync(path.join(js, 'screens/params.js'), 'utf8'), /params\.intro/, 'the one editor says what the file is');
});
