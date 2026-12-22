// Run with node crates/plinth-desktop/tools/test-mcp-confirmed-tool.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createConfirmedModelTools } from '../lib/mcp-confirmed-tool.mjs';
import { listModelsTool } from '../lib/mcp-list-models.mjs';

const secret = 'PRIVATE_CONFIRMED_CANARY';
const tool = listModelsTool.name;
const listRequest = { jsonrpc: '2.0', id: 0, method: 'tools/list' };
const allowed = '团队/Demo Model v2 (Q4)@dev:latest';
const approvedIds = new Set([allowed]);
const snapshot = {
  object: 'list',
  token: secret,
  data: [
    { id: allowed, loaded: true, instance: secret, architecture: { input_modalities: ['IMAGE', 'text', 'image'], extra: secret } },
    { id: 'private-row', architecture: { input_modalities: ['text'] } },
    { id: secret, architecture: { input_modalities: ['audio'] } },
  ],
};
const expectedModels = [{ models: [{ id: allowed, input_modalities: ['text', 'image'] }] }];

function call(id = 'c1', extra = {}) {
  return { jsonrpc: '2.0', id, method: 'tools/call', params: { name: tool, ...extra } };
}

function configure(host, profile = 'A', source = 'local', config = snapshot) {
  const generation = host.beginConfiguration(profile, source);
  const accept = host.acceptSnapshot(generation, config);
  assert.equal(typeof accept, 'function');
  assert.equal(accept({ generation, source, authorized: true, publicIds: approvedIds }), true);
  return generation;
}

function response(options = {}) {
  return { jsonrpc: '2.0', id: 'c1', ...options };
}

// No default control: without explicit publication consent neither listing nor
// preparing a call works, and _meta cannot authorize anything.
{
  const host = createConfirmedModelTools();
  assert.deepEqual(host.handle(listRequest).result, { tools: [] });
  const forged = call('f1', { arguments: {}, _meta: { authorized: true, publicIds: [secret], generation: {} } });
  const rejected = { ok: false, response: { jsonrpc: '2.0', id: 'f1', error: { code: -32001, message: 'Model discovery not authorized' } } };
  assert.deepEqual(host.prepareCall(forged), rejected);
  assert.deepEqual(host.handle(forged), rejected.response);
  const generation = host.beginConfiguration('A', 'local');
  const accept = host.acceptSnapshot(generation, snapshot);
  assert.equal(accept({ generation, source: 'cloud', authorized: true, publicIds: approvedIds }), false);
  assert.equal(host.prepareCall(call()).ok, false);
}

// Explicit confirmation and exactly one execution for the exact tool and args.
{
  const host = createConfirmedModelTools();
  configure(host);
  assert.deepEqual(host.handle(listRequest).result, { tools: [listModelsTool] });
  const direct = host.handle(call('direct'));
  assert.deepEqual(direct, response({ id: 'direct', error: { code: -32002, message: 'Confirmation required' } }));
  assert.ok(!JSON.stringify(direct).includes(secret));

  const request = call('m1', { arguments: {} });
  const prepared = host.prepareCall(request);
  assert.equal(prepared.ok, true);
  assert.deepEqual(prepared.ticket, { tool, arguments: '{}' });
  assert.ok(Object.isFrozen(prepared.ticket));
  assert.throws(() => { prepared.ticket.tool = 'other'; }, TypeError);
  assert.throws(() => { prepared.ticket.arguments = '{"secret":"x"}'; }, TypeError);
  assert.ok(!JSON.stringify(prepared).includes(secret));
  assert.ok(!JSON.stringify(prepared).includes(allowed));

  // The pending confirmation captured the original request, not later edits.
  request.id = 'changed';
  request.params.name = 'other';
  request.params.arguments = { evil: secret };
  const confirmed = host.confirmCall(prepared.ticket);
  assert.equal(confirmed.ok, true);
  assert.equal(confirmed.response.id, 'm1');
  assert.deepEqual(confirmed.response.result.structuredContent, expectedModels[0]);
  assert.deepEqual(JSON.parse(confirmed.response.result.content[0].text), expectedModels[0]);
  assert.ok(!JSON.stringify(confirmed).includes(secret));
  assert.ok(!JSON.stringify(confirmed).includes('private-row'));

  const once = JSON.stringify(confirmed.response);
  assert.deepEqual(host.confirmCall(prepared.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.cancelCall(prepared.ticket), false);
  assert.equal(host.handle(call('m1')).error.code, -32002);
  assert.equal(JSON.stringify(host.confirmCall(prepared.ticket)), JSON.stringify({ ok: false, reason: 'rejected' }));
  assert.equal(once, JSON.stringify(confirmed.response));

  // Omitted arguments and an explicit empty object are the same exact call.
  const omitted = host.prepareCall({ jsonrpc: '2.0', id: 'm2', method: 'tools/call', params: { name: tool } });
  assert.equal(omitted.ok, true);
  assert.deepEqual(omitted.ticket, prepared.ticket);
  assert.equal(host.confirmCall(omitted.ticket).ok, true);
  assert.equal(host.confirmCall(omitted.ticket).ok, false);
}

// Clones, wrong tickets and another host cannot consume or confirm a pending call.
{
  const host = createConfirmedModelTools();
  const other = createConfirmedModelTools();
  configure(host);
  configure(other, 'B', 'cloud');
  const pending = host.prepareCall(call('k1'));
  assert.equal(pending.ok, true);
  assert.deepEqual(host.confirmCall({ ...pending.ticket }), { ok: false, reason: 'rejected' });
  assert.equal(host.cancelCall({ ...pending.ticket }), false);
  assert.deepEqual(other.confirmCall(pending.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.confirmCall(pending.ticket).ok, true);
  assert.equal(host.confirmCall(pending.ticket).ok, false);
}

// Cancel rejects the late confirmation without executing; wrong cancel
// cannot clear a newer pending call.
{
  const host = createConfirmedModelTools();
  configure(host);
  const cancelled = host.prepareCall(call('x1'));
  assert.equal(cancelled.ok, true);
  assert.equal(host.cancelCall(cancelled.ticket), true);
  assert.deepEqual(host.confirmCall(cancelled.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.cancelCall(cancelled.ticket), false);

  const first = host.prepareCall(call('r1'));
  const second = host.prepareCall(call('r2'));
  assert.equal(first.ok, true);
  assert.equal(second.ok, true);
  assert.deepEqual(host.confirmCall(first.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.cancelCall(first.ticket), false);
  const confirmed = host.confirmCall(second.ticket);
  assert.equal(confirmed.ok, true);
  assert.equal(confirmed.response.id, 'r2');
  assert.equal(host.confirmCall(second.ticket).ok, false);
}

// Revocation, configuration switches and stale approvals reject pending work
// and require fresh consent plus a fresh confirmation.
{
  const host = createConfirmedModelTools();
  configure(host);
  const pending = host.prepareCall(call('q1'));
  assert.equal(pending.ok, true);
  host.revoke();
  assert.deepEqual(host.confirmCall(pending.ticket), { ok: false, reason: 'rejected' });
  assert.deepEqual(host.handle(listRequest).result, { tools: [] });
  assert.equal(host.prepareCall(call('q2')).ok, false);

  const first = configure(host);
  const afterRevoke = host.prepareCall(call('q3'));
  assert.equal(afterRevoke.ok, true);
  assert.deepEqual(host.confirmCall(pending.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.confirmCall(afterRevoke.ticket).ok, true);

  const switched = host.prepareCall(call('q4'));
  assert.equal(switched.ok, true);
  const next = host.beginConfiguration('A', 'local');
  assert.deepEqual(host.confirmCall(switched.ticket), { ok: false, reason: 'rejected' });
  assert.equal(host.acceptSnapshot(first, snapshot), null);
  const accept = host.acceptSnapshot(next, snapshot);
  assert.equal(accept({ generation: next, source: 'local', authorized: true, publicIds: approvedIds }), true);
  assert.deepEqual(host.confirmCall(switched.ticket), { ok: false, reason: 'rejected' });

  const late = host.prepareCall(call('q5'));
  assert.equal(late.ok, true);
  assert.equal(host.acceptSnapshot(first, snapshot), null);
  assert.equal(host.confirmCall(late.ticket).ok, true);

  const invalidated = host.prepareCall(call('q6'));
  assert.equal(invalidated.ok, true);
  assert.throws(() => host.beginConfiguration(' ', 'local'), TypeError);
  assert.deepEqual(host.confirmCall(invalidated.ticket), { ok: false, reason: 'rejected' });
  assert.deepEqual(host.handle(listRequest).result, { tools: [] });
}

// Only the exact protocol shape for plinth_list_models with no arguments is
// accepted. Invalid shapes never echo the fixture value and are never executed.
{
  const host = createConfirmedModelTools();
  configure(host);
  const invalid = [
    [{ jsonrpc: '1.0', id: 'b1', method: 'tools/call', params: { name: tool } }, -32600],
    [{ jsonrpc: '2.0', id: { secret }, method: 'tools/call', params: { name: tool } }, -32600],
    [call('b3', { arguments: { extra: secret } }), -32602],
    [call('b4', { arguments: null }), -32602],
    [call('b5', { arguments: [] }), -32602],
    [call('b6', { arguments: 'x' }), -32602],
    [call('b7', { arguments: Object.create({ inherited: secret }) }), -32602],
    [call('b8', { arguments: true }), -32602],
    [call('b9', { name: 'plinth_other' }), -32602],
    [call('b10', { snapshot }), -32602],
    [{ ...call('b11'), params: null }, -32602],
    [{ ...call('b12'), params: [] }, -32602],
    [{ ...call('b13'), params: { name: tool, args: {} } }, -32602],
    [JSON.parse('{"jsonrpc":"2.0","id":"b14","method":"tools/call","params":{"name":"plinth_list_models","arguments":{"__proto__":{}}}}'), -32602],
  ];
  for (const [request, code] of invalid) {
    const prepared = host.prepareCall(request);
    assert.equal(prepared.ok, false);
    assert.equal(prepared.response.error.code, code);
    assert.ok(!JSON.stringify(prepared).includes(secret));
    const handled = host.handle(request);
    assert.equal(handled.error.code, code);
    assert.ok(!JSON.stringify(handled).includes(secret));
  }
  // Preparation expects tools/call, while handle still serves read-only tools/list.
  const listAsCall = { jsonrpc: '2.0', id: 'b2', method: 'tools/list' };
  assert.equal(host.prepareCall(listAsCall).response.error.code, -32601);
  assert.deepEqual(host.handle(listAsCall).result, { tools: [listModelsTool] });
  // A malformed attempt retires an older pending confirmation and still executes nothing.
  const live = host.prepareCall(call('live'));
  assert.equal(live.ok, true);
  assert.equal(host.prepareCall(call('bad', { arguments: { x: 1 } })).ok, false);
  assert.deepEqual(host.confirmCall(live.ticket), { ok: false, reason: 'rejected' });
}

// A valid but unauthorized generation scope is always rechecked, and an
// already-authorized call with a damaged snapshot still returns its fixed tool
// error only once.
{
  const host = createConfirmedModelTools();
  const generation = host.beginConfiguration('A', 'local');
  const accept = host.acceptSnapshot(generation, { data: secret });
  assert.equal(typeof accept, 'function');
  assert.equal(accept({ generation, source: 'local', authorized: true, publicIds: approvedIds }), true);
  assert.deepEqual(host.handle(listRequest).result, { tools: [listModelsTool] });
  const prepared = host.prepareCall(call('bad-snapshot'));
  assert.equal(prepared.ok, true);
  const confirmed = host.confirmCall(prepared.ticket);
  assert.equal(confirmed.ok, true);
  assert.deepEqual(confirmed.response.result, {
    isError: true, content: [{ type: 'text', text: 'Model list unavailable' }],
  });
  assert.ok(!JSON.stringify(confirmed).includes(secret));
  assert.deepEqual(host.confirmCall(prepared.ticket), { ok: false, reason: 'rejected' });

  // Wrong generation or source approval is refused by the delegated consent.
  for (const mutation of [{ source: 'cloud' }, { generation: { ...generation } }]) {
    const fresh = createConfirmedModelTools();
    const ticket = fresh.beginConfiguration('A', 'local');
    const approve = fresh.acceptSnapshot(ticket, snapshot);
    assert.equal(approve({ generation: ticket, source: 'local', authorized: true, publicIds: approvedIds, ...mutation }), false);
    assert.equal(fresh.prepareCall(call('late')).ok, false);
  }
}

// The production module has no shell, network, filesystem or environment use.
const source = readFileSync(new URL('../lib/mcp-confirmed-tool.mjs', import.meta.url), 'utf8');
assert.deepEqual([...source.matchAll(/from\s+['"]([^'"]+)['"]/g)].map(match => match[1]), ['./mcp-list-models.mjs']);
for (const forbidden of ['child_process', 'node:net', 'node:http', 'node:https', 'node:fs',
  'fetch(', 'XMLHttpRequest', 'process.env', 'require(', 'eval(']) {
  assert.ok(!source.includes(forbidden), forbidden);
}
