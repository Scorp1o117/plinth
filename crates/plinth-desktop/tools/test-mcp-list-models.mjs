// Run with node crates/plinth-desktop/tools/test-mcp-list-models.mjs
import assert from 'node:assert/strict';
import { createConfiguredModelDiscovery, createModelDiscovery, listModelsTool } from '../lib/mcp-list-models.mjs';

const secret = 'PRIVATE_CANARY';
const name = 'plinth_list_models';
const list = { jsonrpc: '2.0', id: 0, method: 'tools/list' };
const call = { jsonrpc: '2.0', id: 'm1', method: 'tools/call', params: { name } };
const grant = { authorized: true, publicIds: new Set(), snapshot: { data: [] } };

function handle(request, scope) {
  const session = createModelDiscovery();
  const approve = session.selectSource('local', scope?.snapshot);
  approve({ source: 'local', authorized: scope?.authorized, publicIds: scope?.publicIds });
  return session.handle(request);
}
assert.equal(listModelsTool.name, name);
assert.equal(listModelsTool.annotations.readOnlyHint, true);
assert.deepEqual(listModelsTool.inputSchema, { type: 'object', properties: {}, additionalProperties: false });
assert.deepEqual(handle(list, grant), { jsonrpc: '2.0', id: 0, result: { tools: [listModelsTool] } });

for (const denied of [undefined, {}, { authorized: true }, { authorized: 'true', publicIds: new Set() },
  { authorized: true, publicIds: ['demo'] },
  { authorized: false, publicIds: new Set(), snapshot: { get data() { assert.fail('read before consent'); } } }]) {
  assert.deepEqual(handle(list, denied).result, { tools: [] });
  assert.deepEqual(handle({ ...call, params: { name, authorized: true } }, denied), {
    jsonrpc: '2.0', id: 'm1', error: { code: -32001, message: 'Model discovery not authorized' },
  });
}
assert.deepEqual(handle({ ...call, id: { secret } }, grant), {
  jsonrpc: '2.0', id: null, error: { code: -32600, message: 'Invalid Request' },
});
assert.equal(handle({ ...call, method: 'tools/run' }, grant).error.code, -32601);
for (const params of [null, [], { name: secret }, { name, snapshot: secret },
  ...[null, false, 0, '', [], { url: secret }, { path: secret }, { publicIds: [secret] },
    JSON.parse('{"__proto__":{}}')].map(args => ({ name, arguments: args }))]) {
  assert.deepEqual(handle({ ...call, params }, grant), {
    jsonrpc: '2.0', id: 'm1', error: { code: -32602, message: 'Invalid params' },
  });
}
for (const snapshot of [null, {}, { data: secret }, { data: [], error: secret }, { object: 'error', data: [] }]) {
  assert.deepEqual(handle(call, { ...grant, snapshot }).result, {
    isError: true, content: [{ type: 'text', text: 'Model list unavailable' }],
  });
}

function check(data, ids, models) {
  const snapshot = { object: 'list', data, token: secret };
  const scope = { ...grant, snapshot, publicIds: new Set(ids) };
  const structuredContent = { models };
  for (const params of [{ name }, { name, arguments: {}, _meta: { secret } }]) {
    const reply = handle({ ...call, params }, scope);
    assert.deepEqual(reply, { jsonrpc: '2.0', id: 'm1', result: {
      structuredContent, content: [{ type: 'text', text: JSON.stringify(structuredContent) }],
    } });
    assert.ok(!JSON.stringify(reply).includes(secret));
  }
}
check([], [], []);
check([{ id: 'private' }], [], []);
const unsafe = [0, '', ' ', '/home/' + secret, 'C:\\' + secret, 'C:' + secret, '../' + secret,
  'file:///' + secret, 'https://host/?token=' + secret, 'org/' + secret + '.gguf',
  'sk-' + secret, 'hf_' + secret, 'id\n' + secret, 'id%2F' + secret, 'user:' + secret + '@host',
  'localhost:8080', '192.168.1.2', '[fd00::1]:9000', 'backend.internal/v1', 'Bearer ' + secret];
check([null, {}, ...unsafe.map(id => ({ id }))], unsafe, []);

// Gateway single/auto-load, multi-instance and OpenAI-compatible cloud rows.
const alias = '团队/Dept/模型 v2 (Q4_K_M)@dev:latest';
const architecture = { input_modalities: ['IMAGE', 'text', 'image', secret], config: secret };
check([
  { id: alias, object: 'model', loaded: true, instance: secret, engine_model: secret, architecture },
  { id: 'Demo', owned_by: 'plinth', model: secret, loaded: false, auto_load: true },
  { id: 'demo', owned_by: secret, architecture },
  { id: 'demo', architecture: { input_modalities: ['audio'] } },
  { id: 'demo', architecture },
  { id: 'cloud/model:7b', architecture: { input_modalities: ['image', 7] } },
  { id: secret, model_alias: 'Demo', architecture },
], [alias, 'Demo', 'demo', 'cloud/model:7b', 'absent'], [
  { id: alias, input_modalities: ['text', 'image'] }, { id: 'Demo' }, { id: 'demo' }, { id: 'cloud/model:7b' },
]);

// A delayed decision, an earlier grant and metadata cannot authorize a new source.
const session = createModelDiscovery();
const shared = '跨源/Model v2 (Q4)@dev:latest';
const local = { source: 'local', authorized: true, publicIds: new Set([shared]) };
const cloud = { ...local, source: 'cloud' };
const forged = { source: 'local', authorized: true, publicIds: [secret] };
const snapshotFor = input => ({ ...forged, data: [
  { id: shared, architecture: { input_modalities: [input] } },
  { id: secret, ...forged },
] });
const read = () => session.handle({ ...call, params: { name, _meta: forged } });
const denied = () => {
  assert.deepEqual(session.handle(list).result.tools, []);
  assert.equal(read().error.code, -32001);
};
const pending = session.selectSource('local', snapshotFor('text'));
denied();
assert.equal(session.selectSource('cloud', snapshotFor('image'))(local), false);
denied();
const current = snapshotFor('text');
const approve = session.selectSource('local', current);
assert.equal(pending(local), false);
assert.equal(approve(local), true);
current.data[0].id = secret;
read().result.structuredContent.models[0].id = secret;
assert.deepEqual(read().result.structuredContent.models, [{ id: shared, input_modalities: ['text'] }]);
assert.ok(!JSON.stringify(read()).includes(secret));
const switchToCloud = session.selectSource('cloud', snapshotFor('image'));
denied();
assert.equal(switchToCloud(cloud), true);
assert.deepEqual(read().result.structuredContent.models, [{ id: shared, input_modalities: ['image'] }]);
session.revoke();
assert.equal(switchToCloud(cloud), false);
denied();
const cancelled = session.selectSource('local', snapshotFor('text'));
session.revoke();
assert.equal(cancelled(local), false);
denied();

const hidden = ['file:/private', 'unix:/socket', 'host:9', 'host:80 ', 'config/key.pem', 'fe80:1:2:3:4:5:6:7', 'host.localdomain/api',
  'fd00::1', 'dir/../private', 'weights.gguf ', 'custom:1234', 'C:relative'];
check(hidden.map(id => ({ id })), hidden, []);

// Host handoff starts before asynchronous snapshot acquisition.
{
  const host = createConfiguredModelDiscovery();
  const consent = generation => ({ ...local, generation });
  const hidden = () => {
    assert.deepEqual(host.handle(list).result.tools, []);
    assert.equal(host.handle({ ...call, params: { name, _meta: forged } }).error.code, -32001);
  };
  const visible = input => {
    const result = host.handle(call).result;
    const expected = { models: [{ id: shared, input_modalities: [input] }] };
    assert.deepEqual(result.structuredContent, expected);
    assert.deepEqual(JSON.parse(result.content[0].text), expected);
    assert.ok(!JSON.stringify(result).includes(secret));
  };
  const unapproved = host.beginConfiguration('A', 'local');
  assert.equal(host.acceptSnapshot(unapproved, snapshotFor('text'))(local), false);
  hidden();
  const first = host.beginConfiguration('A', 'local');
  const firstGrant = consent(first);
  assert.equal(host.acceptSnapshot(first, snapshotFor('text'))(firstGrant), true);
  visible('text');
  const other = host.beginConfiguration('B', 'local');
  hidden();
  assert.equal(host.acceptSnapshot(other, snapshotFor('image'))(firstGrant), false);
  hidden();
  const pending = host.beginConfiguration('A', 'local');
  const lateApproval = host.acceptSnapshot(pending, snapshotFor('audio'));
  host.revoke();
  hidden();
  const old = host.beginConfiguration('A', 'local');
  host.revoke();
  assert.equal(host.acceptSnapshot(old, snapshotFor('audio')), null);
  const current = host.beginConfiguration('A', 'local');
  assert.equal(host.acceptSnapshot({ ...current }, snapshotFor('text')), null);
  assert.equal(host.acceptSnapshot(old, snapshotFor('audio')), null);
  const approve = host.acceptSnapshot(current, snapshotFor('image'));
  hidden();
  assert.equal(lateApproval(consent(pending)), false);
  assert.equal(approve(consent(current)), true);
  assert.equal(host.acceptSnapshot(old, snapshotFor('text')), null);
  assert.equal(host.acceptSnapshot(current, snapshotFor('audio')), null);
  visible('image');
  host.revoke();
  hidden();
  const rebound = host.beginConfiguration('A', 'local');
  assert.equal(host.acceptSnapshot(rebound, snapshotFor('video'))(consent(current)), false);
  hidden();
  const fresh = host.beginConfiguration('B', 'local');
  assert.equal(host.acceptSnapshot(fresh, snapshotFor('audio'))(consent(fresh)), true);
  visible('audio');
  assert.throws(() => host.beginConfiguration(' ', 'local'), TypeError);
  hidden();
}
