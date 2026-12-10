// DOM-free test of the `/admin` page's state mapping and its two languages.
// Run: node crates/plinth-engines/tests/admin_state.mjs
import assert from 'node:assert/strict';
import {
  LANGS, detectLang, otherLang, t, fmtUptime, fmtBytes, fmtAgo, mapStatus, mapNet, mapModels,
  needsKey, clientLine, clientSummary, showLanWarning,
} from '../web/admin/state.mjs';

/* language detection and both catalogs complete */
assert.deepEqual(LANGS, ['zh-CN', 'en']);
assert.equal(detectLang('zh-Hans-CN'), 'zh-CN');
assert.equal(detectLang('en-US'), 'en');
assert.equal(detectLang(''), 'en');
assert.equal(otherLang('zh-CN'), 'en');
assert.equal(otherLang('en'), 'zh-CN');
const keys = ['title', 'status', 'models', 'lan', 'lan_warn_title', 'lan_warn_body', 'lan_note_no_key', 'key_title', 'program', 'footer'];
for (const k of keys) {
  assert.ok(t('zh-CN', k) !== k, `zh-CN has ${k}`);
  assert.ok(t('en', k) !== k, `en has ${k}`);
}
assert.ok(/[\u4e00-\u9fff]/.test(t('zh-CN', 'title')), 'Chinese is really Chinese');
assert.ok(!/[\u4e00-\u9fff]/.test(t('en', 'title')), 'English has no CJK');
assert.equal(t('en', 'requests', { n: 3 }), '3 requests');

/* formatting */
assert.equal(fmtUptime(9, 'en'), '9 s');
assert.equal(fmtUptime(90, 'en'), '1 min');
assert.equal(fmtUptime(3700, 'en'), '1 h 1 min');
assert.equal(fmtUptime(90 * 3600, 'zh-CN'), '3 天 18 小时');
assert.equal(fmtBytes(0), '0 B');
assert.equal(fmtBytes(1536), '1.5 KB');
assert.equal(fmtBytes(1024 ** 3), '1 GB');
assert.equal(fmtAgo(2, 'en'), 'just now');
assert.equal(fmtAgo(120, 'en'), '2 min ago');
assert.equal(fmtAgo(7200, 'zh-CN'), '2 小时前');

/* status: connected, no key, LAN on without a key */
const raw = {
  gateway: 'ok', port: 17870, listen: '0.0.0.0:17870', uptime_secs: 125,
  backend: { port: 18080, alias: 'qwen3-8b' }, load: { state: 'ready', model: 'a/b.gguf' },
  lan: { enabled: true, require_key: false },
  clients: [{ ip: '192.168.1.7', requests: 4, last_seen_secs: 30, last_path: '/v1/models' }],
  recent_log: ['{"path":"/v1/models"}', '{"path":"/health"}'],
  program: { version: '0.1.7', library: 'D:/models', engines: [{ id: 'llama_cpp', label: 'llama.cpp', installed: true }], proxy: null },
};
const s = mapStatus(raw, 'en');
assert.equal(s.connected, true);
assert.equal(s.model, 'qwen3-8b');
assert.equal(s.state, 'ready');
assert.equal(s.stateLabel, 'Running');
assert.equal(s.port, 17870);
assert.equal(s.uptimeLabel, '2 min');
assert.equal(s.clientCount, 1);
assert.equal(s.keyRequired, false);
assert.equal(s.recent.length, 2);
assert.equal(s.version, '0.1.7');
assert.equal(showLanWarning(s.lan), true);

/* key mode says so, and a missing/errored body is the disconnected shape, never a throw */
const keyed = mapStatus({ ...raw, lan: { enabled: true, require_key: true } }, 'en');
assert.equal(keyed.keyRequired, true);
assert.equal(showLanWarning(keyed.lan), false);
const down = mapStatus(null, 'en');
assert.equal(down.connected, false);
assert.equal(down.model, null);
assert.equal(down.uptimeLabel, '—');
assert.equal(down.clientCount, 0);
assert.equal(needsKey(down, 0), false);
assert.equal(needsKey(down, 401), true);
assert.equal(needsKey(keyed, 200), true);

/* net: addresses, switches, program */
const net = mapNet({
  port: 17870,
  lan: { enabled: true, require_key: false },
  can_switch: true,
  urls: ['http://192.168.1.5:17870/v1', { url: 'http://127.0.0.1:17870/v1' }],
  admin_urls: ['http://192.168.1.5:17870/admin'],
  clients: [{ ip: '192.168.1.7', requests: 2, last_seen_secs: 5 }],
  program: { library: 'D:/models', engines: ['llama_cpp'], proxy: 'http://127.0.0.1:7890' },
});
assert.deepEqual(net.urls, ['http://192.168.1.5:17870/v1', 'http://127.0.0.1:17870/v1']);
assert.equal(net.adminUrls[0], 'http://192.168.1.5:17870/admin');
assert.equal(net.canSwitch, true);
assert.equal(net.lan.require_key, false);
assert.equal(net.program.proxy, 'http://127.0.0.1:7890');
assert.equal(mapNet(null), null, 'an older gateway without /net is not an error');

/* models: the running one first, sizes and shards */
const models = mapModels({
  object: 'list',
  data: [
    { id: 'b/m/b.gguf', name: 'b', size_bytes: 2 * 1024 ** 3, shards: 1, loaded: false },
    { id: 'a/m/a-00001-of-00002.gguf', name: 'a', size_bytes: 5 * 1024 ** 3, shards: 2, loaded: true },
  ],
});
assert.deepEqual(models.map((m) => m.name), ['a', 'b']);
assert.equal(models[0].size, '5 GB');
assert.equal(models[0].shards, 2);
assert.equal(models[0].loaded, true);
assert.deepEqual(mapModels({ data: [] }), []);
assert.deepEqual(mapModels(null), []);

/* a client row carries its own words */
const row = clientLine({ ip: '192.168.1.7', requests: 4, last_seen_secs: 70, last_path: '/v1/models' }, 'en');
assert.equal(row.ip, '192.168.1.7');
assert.equal(row.detail, '4 requests');
assert.equal(row.ago, '1 min ago');
assert.equal(row.path, '/v1/models');
assert.equal(clientSummary([{ ip: '192.168.1.7', requests: 2 }], 'en'), '192.168.1.7 (2 requests)');
assert.equal(clientSummary([], 'en'), 'none');

console.log('admin state: ok');
