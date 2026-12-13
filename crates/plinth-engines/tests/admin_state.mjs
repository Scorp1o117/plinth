// DOM-free test of the `/admin` page's state mapping, its two languages, its settings form and its audit rows.
// Run: node crates/plinth-engines/tests/admin_state.mjs
import assert from 'node:assert/strict';
import {
  LANGS, ORDERS, ENGINE_IDS, detectLang, otherLang, t, fmtUptime, fmtBytes, fmtMib, fmtAgo, mapStatus, mapNet, mapModels,
  mapSession, mapSettings, mapAudit, buildPatch, validateSettings, looksLikeFolderPath, needsLogin, canChange, canRead,
  loginNoteKey, gpuLine, ctxLine, tputLine, auditLine, modelState, needsKey, clientLine, clientSummary, showLanWarning,
} from '../web/admin/state.mjs';

/* language detection and both catalogs complete */
assert.deepEqual(LANGS, ['zh-CN', 'en']);
assert.equal(detectLang('zh-Hans-CN'), 'zh-CN');
assert.equal(detectLang('en-US'), 'en');
assert.equal(detectLang(''), 'en');
assert.equal(otherLang('zh-CN'), 'en');
assert.equal(otherLang('en'), 'zh-CN');
const keys = [
  'title', 'status', 'models', 'lan', 'lan_warn_title', 'lan_warn_body', 'lan_note_no_key', 'login_title', 'login_wrong',
  'settings', 'library', 'engine_section', 'secrets', 'save', 'audit', 'audit_empty', 'footer', 'gpu', 'f_engine', 'f_ctx',
  'invalid_port', 'invalid_proxy', 'invalid_path', 'invalid_key', 'invalid_access_key', 'session_expired', 'engine_update',
  'access_key', 'access_key_hint', 'access_key_changed',
  'settings_locked', 'settings_readonly', 'lan_pill_no_key', 'lan_pill_key', 'lan_pill_off', 'login_hint_exempt',
];
for (const k of keys) {
  assert.ok(t('zh-CN', k) !== k, `zh-CN has ${k}`);
  assert.ok(t('en', k) !== k, `en has ${k}`);
}
assert.ok(/[\u4e00-\u9fff]/.test(t('zh-CN', 'title')), 'Chinese is really Chinese');
assert.ok(!/[\u4e00-\u9fff]/.test(t('en', 'title')), 'English has no CJK');
// The loopback exemption's own note says what local programs may do and what does not change, in both languages.
const exemptNoteEn = t('en', 'login_hint_exempt');
assert.ok(!/[\u4e00-\u9fff]/.test(exemptNoteEn), 'the English exemption note has no CJK');
for (const needle of ['loopback exemption', 'switch or stop the running model', 'without a key', 'does not change model files', 'Other devices still need the key', 'Management actions on this page require a sign-in', 'trust local users and programs']) {
  assert.ok(exemptNoteEn.includes(needle), `the English exemption note names ${needle}`);
}
assert.ok(!exemptNoteEn.includes('change models'), 'the English note must not say "change models" (it reads as editing model files)');
const exemptNoteZh = t('zh-CN', 'login_hint_exempt');
for (const needle of ['本机豁免', '切换或停止正在运行的模型', '这不是改模型文件', '其他设备仍需密钥', '本页管理操作需登录', '信任本机用户和程序']) {
  assert.ok(exemptNoteZh.includes(needle), `the Chinese exemption note names ${needle}`);
}
assert.ok(!exemptNoteZh.includes('不用密钥、也不用这里的登录就能改模型'), 'the Chinese note must not say "改模型" (it reads as editing model files)');
assert.equal(t('en', 'requests', { n: 3 }), '3 requests');
assert.equal(t('zh-CN', 'loading_pct', { pct: 40 }), '加载中 40%');

/* formatting */
assert.equal(fmtUptime(9, 'en'), '9 s');
assert.equal(fmtUptime(90, 'en'), '1 min');
assert.equal(fmtUptime(3700, 'en'), '1 h 1 min');
assert.equal(fmtUptime(90 * 3600, 'zh-CN'), '3 天 18 小时');
assert.equal(fmtBytes(0), '0 B');
assert.equal(fmtBytes(1536), '1.5 KB');
assert.equal(fmtBytes(1024 ** 3), '1 GB');
assert.equal(fmtMib(24576), '24 GB');
assert.equal(fmtMib(8192), '8 GB');
assert.equal(fmtAgo(2, 'en'), 'just now');
assert.equal(fmtAgo(120, 'en'), '2 min ago');
assert.equal(fmtAgo(7200, 'zh-CN'), '2 小时前');

/* status: connected, no key, LAN on without a key, and a card with its memory */
const raw = {
  gateway: 'ok', version: '0.1.8', pid: 42, port: 17870, listen: '0.0.0.0:17870', uptime_secs: 125,
  backend: { port: 18080, alias: 'qwen3-8b', engine: 'llama_cpp' },
  load: { state: 'ready', model: 'a/b.gguf' },
  model: {
    state: 'generating', engine: 'llama_cpp', alias: 'qwen3-8b', ctx_used: 1200, ctx_max: 8192,
    last_speed: { prefill_tps: 320.5, decode_tps: 41.25 }, live_decode_tps: 44.1, requests_in_flight: 1, requests_total: 7,
  },
  gpu: { source: 'monitor', gpus: [{ index: 0, name: 'NVIDIA GeForce RTX 4090', vram_used_mib: 8192, vram_total_mib: 24576, util_percent: 41 }], ram: { used_bytes: 8 * 1024 ** 3, total_bytes: 64 * 1024 ** 3 } },
  lan: { enabled: true, require_key: false },
  clients: [{ ip: '192.168.1.7', requests: 4, last_seen_secs: 30, last_path: '/v1/models' }],
  recent_log: ['{"path":"/v1/models"}', '{"path":"/health"}'],
  sessions: 2,
  program: { version: '0.1.8', library: 'D:/models', engines: [{ id: 'llama_cpp', label: 'llama.cpp', installed: true }], proxy: null },
};
const s = mapStatus(raw, 'en');
assert.equal(s.connected, true);
assert.equal(s.model, 'qwen3-8b');
assert.equal(s.alias, 'qwen3-8b');
assert.equal(s.engine, 'llama_cpp', 'the engine comes from the model state, then the backend');
assert.equal(s.state, 'ready');
assert.equal(s.stateLabel, 'Running');
assert.equal(s.port, 17870);
assert.equal(s.uptimeLabel, '2 min');
assert.equal(s.clientCount, 1);
assert.equal(s.keyRequired, false);
assert.equal(s.recent.length, 2);
assert.equal(s.version, '0.1.8');
assert.equal(s.sessions, 2);
assert.equal(showLanWarning(s.lan), true);
assert.equal(s.context.used, 1200);
assert.equal(s.context.max, 8192);
assert.equal(ctxLine(s, 'en'), '1200 / 8192 tokens');
assert.equal(tputLine(s, 'en'), 'prefill 320.5 · decode 44.1 tok/s');
assert.equal(s.gpu.cards.length, 1);
assert.equal(gpuLine(s.gpu.cards[0], 'en'), 'NVIDIA GeForce RTX 4090 · VRAM 8 GB / 24 GB · 41% busy');
assert.equal(s.gpu.ram.total, 64 * 1024 ** 3);
assert.equal(mapStatus({}, 'en').engine, null);

/* a model that is loading says so, with a percentage when there is one */
const loading = mapStatus({ ...raw, backend: null, load: { state: 'loading', model: 'a/b.gguf' }, model: { state: 'loading', loading_progress: 0.42 } }, 'en');
assert.equal(loading.state, 'loading');
assert.equal(loading.progress, 0.42);
assert.equal(modelState(loading, { id: 'x', name: 'b', apiName: 'b', loaded: false }).state, 'loading');
assert.equal(modelState(loading, { id: 'x', name: 'b', apiName: 'b', loaded: false }).pct, 0.42);
assert.deepEqual(modelState(s, { id: 'x', name: 'a', loaded: true }), { state: 'running', label: 'running', pct: null });

/* key mode says so, and a missing/errored body is the disconnected shape, never a throw */
const keyed = mapStatus({ ...raw, lan: { enabled: true, require_key: true } }, 'en');
assert.equal(keyed.keyRequired, true);
assert.equal(showLanWarning(keyed.lan), false);
const down = mapStatus(null, 'en');
assert.equal(down.connected, false);
assert.equal(down.model, null);
assert.equal(down.uptimeLabel, '—');
assert.equal(down.clientCount, 0);
assert.deepEqual(down.gpu.cards, []);
assert.equal(ctxLine(down, 'en'), null);
assert.equal(needsKey(down, 0), false);
assert.equal(needsKey(down, 401), true);
assert.equal(needsKey(keyed, 200), true);

/* the session answer: what the sign-in form and the header show */
const session = mapSession({ authenticated: true, method: 'session', csrf_token: 'c'.repeat(43), expires_in: 7200, idle_timeout_secs: 7200, login_available: true, key_required: true, management_remote: false, sessions: 1 }, 'en');
assert.equal(session.authenticated, true);
assert.equal(session.csrf.length, 43);
assert.equal(session.expiresLabel, '2 h 0 min');
assert.equal(needsLogin(session), false);
assert.equal(canChange(session), true);
assert.equal(canRead(session), true, 'a signed-in page may read the dashboard');
const anon = mapSession({ authenticated: false, login_available: true, key_required: true }, 'zh-CN');
assert.equal(anon.authenticated, false);
assert.equal(needsLogin(anon), true);
assert.equal(canChange(anon), false);
// Before a sign-in on a key gateway, not one management read may be sent: each refused one is counted as a wrong key.
assert.equal(canRead(anon), false, 'the page must wait for the sign-in before reading status, net or models');
const openLan = mapSession({ authenticated: false, login_available: false, no_key_lan: true }, 'en');
assert.equal(needsLogin(openLan), false, 'nothing to sign in with in no-key mode');
assert.equal(canChange(openLan), true, 'but the page may change things, as in 0.1.7');
assert.equal(canRead(openLan), true, 'and the no-key LAN mode is the open read-only panel');
// A local-only gateway (no LAN mode) leaves the reads open too: key_required is the LAN key mode, not "this request".
const local = mapSession({ authenticated: false, login_available: true, key_required: false, management_from_here: true }, 'en');
assert.equal(needsLogin(local), true, 'it still offers the sign-in for the settings');
assert.equal(canRead(local), true, 'but its status and network view are readable without one');
assert.equal(canRead(null), false, 'an unanswered session is not a reason to guess and send a refused read');
assert.equal(mapSession(null, 'en').authenticated, false);
// The gateway's own answer for this very request: under the loopback exemption an unsigned key-mode page is readable,
// and the page is the local read-only panel (reads yes, writes no) — the one case the mode words cannot tell apart.
const exempt = mapSession({ authenticated: false, login_available: true, key_required: true, no_key_lan: false, read_without_session: true, management_from_here: true }, 'en');
assert.equal(exempt.readWithoutSession, true);
assert.equal(needsLogin(exempt), true, 'the sign-in is still offered for the settings');
assert.equal(canRead(exempt), true, 'the local read-only panel loads before a sign-in under the exemption');
assert.equal(canChange(exempt), false, 'but nothing may be changed from it without a sign-in');
assert.equal(exempt.keyRequired, true, 'the key mode switch itself is unchanged');
assert.equal(loginNoteKey(exempt), 'login_hint_exempt', 'the exemption gets its own risk note');
assert.equal(loginNoteKey(local), 'login_hint_local', 'a local key-mode page without the exemption keeps the old note');
assert.equal(loginNoteKey(anon), null, 'a page with no local hint from the gateway gets no note');
assert.equal(loginNoteKey(openLan), 'login_open', 'the no-key LAN mode keeps its own note');
assert.equal(loginNoteKey(null), null, 'no session answer, no note');
const sealed = mapSession({ authenticated: false, login_available: true, key_required: true, read_without_session: false }, 'en');
assert.equal(sealed.readWithoutSession, false);
assert.equal(canRead(sealed), false, 'the gateway says those reads would be refused and counted: send none');
assert.equal(loginNoteKey(sealed), null, 'a page that is not on this PC gets no local note');
assert.equal(mapSession({ authenticated: false, key_required: true }, 'en').readWithoutSession, null, 'an older gateway does not send the hint and the page keeps its old answer');

/* the settings view, its form values and the patch a save sends */
const program = {
  version: '0.1.8',
  library: { active: 'D:/Plinth/library', known: ['D:/Plinth/library', 'E:/models'] },
  engines: [
    { id: 'llama_cpp', label: 'llama.cpp', installed: true, builds: [{ version: 'b12971', current: true }], latest: 'b12971', update_available: false, can_update: true },
    { id: 'strata', label: 'Strata', installed: false, builds: [], latest: '0.1.3', update_available: true, can_update: false, why: 'no checksum' },
  ],
  load_default: 'llama_cpp',
  proxy: 'http://127.0.0.1:7890',
  sources: { order: 'modelscope_first', hf_endpoints: ['https://huggingface.co'], modelscope_endpoints: ['https://modelscope.cn'], github_mirrors: [] },
  updates: { mode: 'remind', endpoint: '' },
  secrets: { hf_token: { set: true }, modelscope_token: { set: false }, management_key: { set: true }, access_key: { set: true } },
  language: 'zh-CN',
};
const view = mapSettings({ editable: true, gateway: { version: '0.1.8', port: 17870, listen: '127.0.0.1:17870' }, lan: { enabled: true, require_key: true, management_remote: false, port: 17870 }, program });
assert.equal(view.editable, true);
assert.equal(view.library.active, 'D:/Plinth/library');
assert.deepEqual(view.library.known, ['D:/Plinth/library', 'E:/models']);
assert.equal(view.sources.order, 'modelscope_first');
assert.equal(view.sources.hfEndpoints, 'https://huggingface.co', 'a textarea holds one address per line');
assert.equal(view.sources.modelscopeEndpoints, 'https://modelscope.cn');
assert.equal(view.updates.mode, 'remind');
assert.equal(view.secrets.hfTokenSet, true);
assert.equal(view.secrets.modelscopeTokenSet, false);
assert.equal(view.secrets.accessKeySet, true, 'the page shows only whether an access key is set');
assert.equal(view.secrets.accessKeyValue, undefined, 'the access key itself never reaches the page');
assert.equal(view.engines[1].canUpdate, false);
assert.equal(view.engines[1].why, 'no checksum');
assert.equal(view.engines[0].builds[0].version, 'b12971');
assert.equal(view.engines[0].builds[0].current, true);
assert.equal(view.lan.port, '17870', 'the form holds strings');
assert.equal(mapSettings(null).editable, false);
assert.equal(mapSettings({ program: { sources: { order: 'nonsense' } } }).sources.order, 'hf_first', 'an unknown order falls back to the default');
assert.deepEqual(ORDERS, ['hf_first', 'modelscope_first', 'modelscope_only']);
assert.deepEqual(ENGINE_IDS, ['llama_cpp', 'strata', 'polystrata', 'basalt']);

/* only what changed is sent, and a secret that is already there is never sent back */
assert.deepEqual(buildPatch({
  library: 'D:/Plinth/library', loadDefault: 'llama_cpp', proxy: 'http://127.0.0.1:7890',
  order: 'modelscope_first', hfEndpoints: 'https://huggingface.co', msEndpoints: 'https://modelscope.cn', ghMirrors: '',
  lanOn: true, lanKey: true, lanMgmt: false, port: '17870', updateMode: 'remind', updateEndpoint: '',
  hfToken: '', modelscopeToken: '', managementKey: '', accessKey: '',
}, view), {}, 'no change is an empty patch, so the page can say nothing was saved');
const changed = buildPatch({
  library: 'E:/models', loadDefault: 'strata', proxy: '', order: 'hf_first', hfEndpoints: 'https://huggingface.co\nhttps://hf-mirror.example/', msEndpoints: '', ghMirrors: 'https://ghproxy.example/',
  lanOn: false, lanKey: false, lanMgmt: true, port: '18000', updateMode: 'auto', updateEndpoint: 'https://updates.example/latest.json',
  hfToken: 'hf_newtoken0123456789abcdef', modelscopeToken: '', managementKey: '', accessKey: 'custom-lan-key-0123456789',
}, view);
assert.equal(changed.library.active, 'E:/models');
assert.equal(changed.engines.load_default, 'strata');
assert.equal(changed.network.proxy, '');
assert.equal(changed.sources.order, 'hf_first');
assert.deepEqual(changed.sources.hf_endpoints, ['https://huggingface.co', 'https://hf-mirror.example'], 'one address per line, de-duplicated, trailing slash dropped');
assert.deepEqual(changed.sources.modelscope_endpoints, []);
assert.deepEqual(changed.sources.github_mirrors, ['https://ghproxy.example']);
assert.deepEqual(changed.lan, { enabled: false, require_key: false, management_remote: true, port: 18000 });
assert.deepEqual(changed.updates, { mode: 'auto', endpoint: 'https://updates.example/latest.json' });
assert.equal(changed.secrets.hf_token, 'hf_newtoken0123456789abcdef');
assert.equal(changed.secrets.management_key, undefined, 'an untouched secret is not sent');
assert.equal(changed.secrets.access_key, 'custom-lan-key-0123456789', 'a typed access key is sent, and only when typed');
assert.deepEqual(buildPatch({ library: 'D:/Plinth/library', loadDefault: 'llama_cpp', proxy: 'http://127.0.0.1:7890', order: 'modelscope_first', hfEndpoints: 'https://huggingface.co', msEndpoints: 'https://modelscope.cn', ghMirrors: '', lanOn: true, lanKey: true, lanMgmt: false, port: '17870', updateMode: 'remind', updateEndpoint: '', hfToken: '', modelscopeToken: '', managementKey: '', accessKey: '', clearHfToken: true }, view).secrets, { hf_token: '' }, 'clearing is an empty string');

/* the checks the page runs before a save mirror the gateway's */
const ok = { library: 'D:/Plinth/library', proxy: 'http://127.0.0.1:7890', order: 'hf_first', hfEndpoints: 'https://huggingface.co', msEndpoints: '', ghMirrors: '', port: '17870', updateEndpoint: '', managementKey: '', accessKey: '' };
assert.deepEqual(validateSettings(ok), {});
assert.deepEqual(validateSettings({ ...ok, port: '80' }), { port: 'invalid_port' });
assert.deepEqual(validateSettings({ ...ok, port: 'x' }), { port: 'invalid_port' });
assert.deepEqual(validateSettings({ ...ok, proxy: 'socks5://x' }), { proxy: 'invalid_proxy' });
assert.deepEqual(validateSettings({ ...ok, hfEndpoints: 'https://ok\nnonsense' }), { hfEndpoints: 'invalid_url' });
assert.deepEqual(validateSettings({ ...ok, order: 'weird' }), { order: 'invalid_order' });
assert.deepEqual(validateSettings({ ...ok, updateEndpoint: 'http://insecure' }), { endpoint: 'invalid_endpoint' });
assert.deepEqual(validateSettings({ ...ok, library: 'relative/folder' }), { library: 'invalid_path' });
assert.deepEqual(validateSettings({ ...ok, library: 'D:/a/../b' }), { library: 'invalid_path' });
assert.deepEqual(validateSettings({ ...ok, managementKey: 'short' }), { managementKey: 'invalid_key' });
assert.deepEqual(validateSettings({ ...ok, accessKey: 'short' }), { accessKey: 'invalid_access_key' });
assert.deepEqual(validateSettings({ ...ok, accessKey: 'has a space inside' }), { accessKey: 'invalid_access_key' });
assert.deepEqual(validateSettings({ ...ok, accessKey: 'x'.repeat(129) }), { accessKey: 'invalid_access_key' });
assert.deepEqual(validateSettings({ ...ok, accessKey: 'custom-lan-key-0123456789' }), {}, 'a good custom access key passes');
assert.deepEqual(validateSettings({ ...ok, accessKey: '  custom-lan-key-0123456789  ' }), {}, 'surrounding space is trimmed, as the gateway trims');
assert.deepEqual(validateSettings({ ...ok, proxy: '', hfEndpoints: '', managementKey: '' }), {}, 'empty optional fields are fine');
assert.equal(looksLikeFolderPath('D:\\Plinth\\library'), true);
assert.equal(looksLikeFolderPath('\\\\server\\share\\models'), true);
assert.equal(looksLikeFolderPath('/home/me/models'), true);
assert.equal(looksLikeFolderPath('models'), false);
assert.equal(looksLikeFolderPath(''), false);

/* the audit rows are worded, and a failure is not hidden */
const audit = mapAudit({ entries: [
  { id: 3, ts: '2026-01-05T09:41:12Z', action: 'model_load', model: 'a/a.gguf', remote: '192.168.1.24', actor: 'admin_session', ok: true, detail: 'strata' },
  { id: 2, ts: '2026-01-05T09:41:09Z', action: 'settings', model: null, remote: '127.0.0.1', actor: 'admin_session', ok: false, detail: 'lan.port' },
  { id: 1, ts: '2026-01-05T09:41:00Z', action: 'login', remote: '127.0.0.1', actor: 'session', ok: true },
] });
assert.equal(audit.length, 3);
assert.equal(audit[0].action, 'model_load');
assert.equal(auditLine(audit[0], 'en').action, 'load model');
assert.equal(auditLine(audit[0], 'en').time, '09:41:12');
assert.equal(auditLine(audit[0], 'zh-CN').action, '加载模型');
assert.equal(auditLine(audit[1], 'en').result, 'failed');
assert.equal(auditLine(audit[1], 'en').model, '—');
assert.equal(auditLine(audit[2], 'en').action, 'sign-in');
assert.deepEqual(mapAudit(null), []);
assert.deepEqual(mapAudit({ entries: 'nope' }), []);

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
    { id: 'a/m/a-00001-of-00002.gguf', name: 'a', size_bytes: 5 * 1024 ** 3, shards: 2, loaded: true, api_name: 'a-api' },
  ],
});
assert.deepEqual(models.map((m) => m.name), ['a', 'b']);
assert.equal(models[0].size, '5 GB');
assert.equal(models[0].shards, 2);
assert.equal(models[0].loaded, true);
assert.equal(models[0].apiName, 'a-api');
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
