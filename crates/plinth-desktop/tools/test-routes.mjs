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
  assert.equal(TABS.workspace, undefined, 'workspace has no visible tab strip');
  assert.equal(TABS.prepare, undefined, 'prepare has no visible tab strip');
  assert.deepEqual(TABS.models.map(([k]) => k), ['downloaded', 'find']);
  assert.deepEqual(TABS.monitor.map(([k]) => k), ['live', 'api', 'bench', 'logs']);
});

test('legacy first-level routes land in their object-first homes', () => {
  assert.deepEqual(route('#/tuning'), { view: 'prepare', tab: 'config', panel: 'tuning', moved: true, canonical: '#/prepare/config' });
  assert.deepEqual(route('#/assets'), { view: 'models', tab: 'downloaded', panel: 'assets', moved: true, canonical: '#/models/downloaded' });
  assert.deepEqual(route('#/logs'), { view: 'monitor', tab: 'logs', panel: 'monitor', moved: true, canonical: '#/monitor/logs' });
  assert.deepEqual(route('#/feedback'), { view: 'help', tab: 'feedback', panel: 'feedback', moved: true, canonical: '#/help/feedback' });
});

test('tab-specific legacy and compatibility routes canonicalize without losing functionality', () => {
  assert.deepEqual(route('#/workspace/tuning'), { view: 'prepare', tab: 'config', panel: 'tuning', moved: true, canonical: '#/prepare/config' });
  assert.deepEqual(route('#/workspace/overview'), { view: 'workspace', tab: undefined, panel: 'workspace', moved: true, canonical: '#/workspace' });
  assert.deepEqual(route('#/prepare/confirm'), { view: 'prepare', tab: undefined, panel: 'prepare', moved: true, canonical: '#/prepare' });
  assert.deepEqual(route('#/monitor/hist'), { view: 'monitor', tab: 'logs', panel: 'monitor', moved: true, canonical: '#/monitor/logs' });
});

test('defaults and direct object routes resolve to the right panels', () => {
  assert.deepEqual(route('#/models'), { view: 'models', tab: 'downloaded', panel: 'assets', moved: false, canonical: '#/models/downloaded' });
  assert.deepEqual(route('#/models/find'), { view: 'models', tab: 'find', panel: 'models', moved: false, canonical: '#/models/find' });
  assert.deepEqual(route('#/engines'), { view: 'engines', tab: undefined, panel: 'engines', moved: false, canonical: '#/engines' });
  assert.deepEqual(route('#/prepare'), { view: 'prepare', tab: undefined, panel: 'prepare', moved: false, canonical: '#/prepare' });
  assert.deepEqual(route('#/monitor/api'), { view: 'monitor', tab: 'api', panel: 'monitor', moved: false, canonical: '#/monitor/api' });
  assert.deepEqual(route('#/monitor/bench'), { view: 'monitor', tab: 'bench', panel: 'monitor', moved: false, canonical: '#/monitor/bench' });
});

test('backend error actions land in the object-first shell', () => {
  const main = readFileSync(path.join(js, 'main.js'), 'utf8');
  const errors = readFileSync(path.join(here, '..', 'src', 'real', 'errors.rs'), 'utf8');
  const util = readFileSync(path.join(js, 'util.js'), 'utf8');
  assert.match(errors, /GO_PARAMS: Next = \("act\.go_params", "open_params"\)/, 'the backend names the parameters action');
  assert.match(main, /'open-params'\(\) \{ go\('prepare\/config'\); \}/, 'it opens Prepare custom configuration, not the removed Studio tab');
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
