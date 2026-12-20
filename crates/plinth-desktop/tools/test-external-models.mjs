import { test } from 'node:test';
import assert from 'node:assert/strict';
import { externalModels } from '../ui/js/external-models.mjs';

const profile = Object.freeze({
  protocol: 'openai', baseUrl: 'https://one.invalid/team/v1/', keyRef: 'ref-a', model: 'saved',
});
const other = Object.freeze({ protocol: 'ollama', baseUrl: 'http://[::1]:11434' });
const catalog = { data: [{ id: 'Same' }, { id: 'Same' }, { id: 'New/未知' }] };

test('only exact, single-use confirmation hands the immutable public snapshot to the host', async () => {
  const calls = [];
  const session = externalModels({
    checkByokTarget(ref) { calls.push(ref); return profile; },
    listModels(target) { calls.push(target); return catalog; },
  });
  const input = { ...profile, apiKey: 'fixture-only', headers: {} };
  const preview = session.prepare(input);
  input.baseUrl = 'https://changed.invalid';
  await session.confirm({ ...preview });
  assert.deepEqual(calls, []);
  assert.throws(() => { preview.target.keyRef = 'other'; }, TypeError);
  await Promise.all([session.confirm(preview), session.confirm(preview)]);
  assert.deepEqual(calls, ['ref-a', { ...profile, modelsUrl: 'https://one.invalid/team/v1/models' }, 'ref-a']);
  assert.deepEqual(session.state.models, [{ id: 'Same' }, { id: 'New/未知' }]);
  assert.equal(session.state.kind, 'ready');
  await session.select(session.state.models[1]);
  assert.deepEqual(session.state, { kind: 'selected', target: preview.target, model: 'New/未知' });
  assert.equal(calls.at(-1), 'ref-a');
  session.revoke();
  assert.equal(session.state.kind, 'idle');
});

test('switching sources retires previews and rows even with identical model IDs', async () => {
  const calls = [];
  const session = externalModels({
    checkByokTarget: () => profile,
    listModels(target) {
      calls.push(target);
      return target.protocol === 'openai' ? catalog : { models: [{ name: 'Same' }] };
    },
  });
  const old = session.prepare(other);
  const current = session.prepare(profile);
  await session.confirm(old);
  assert.equal(calls.length, 0);
  await session.confirm(current);
  const stale = session.state.models[0];
  await session.confirm(session.prepare(other));
  assert.deepEqual(calls[1], { ...other, modelsUrl: 'http://[::1]:11434/api/tags' });
  await session.select(stale);
  await session.select({ id: 'Same' });
  assert.equal(session.state.kind, 'ready');
  await session.select(session.state.models[0]);
  assert.equal(session.state.model, 'Same');
  assert.equal(session.state.target.protocol, 'ollama');
});

test('cancel before verification completes prevents even the first list call', async () => {
  const check = Promise.withResolvers();
  let calls = 0;
  const session = externalModels({
    checkByokTarget: () => check.promise, listModels() { calls++; },
  });
  const pending = session.confirm(session.prepare(profile));
  session.cancel();
  check.resolve(profile);
  await pending;
  assert.equal(calls, 0);
  assert.deepEqual(session.state, { kind: 'idle' });
});

test('late success and failure cannot publish or disarm a replacement request', async () => {
  for (const outcome of ['resolve', 'reject']) {
    const requests = [];
    const session = externalModels({
      listModels(_, signal) {
        const request = Promise.withResolvers();
        requests.push({ signal, ...request });
        return request.promise;
      },
    });
    const first = session.confirm(session.prepare(other));
    await Promise.resolve();
    const second = session.confirm(session.prepare({ ...other, baseUrl: 'http://localhost:8080' }));
    await Promise.resolve();
    assert.equal(requests[0].signal.aborted, true);
    requests[0][outcome]({ models: [{ model: 'late' }] });
    await first;
    assert.equal(session.state.kind, 'loading');
    session.revoke();
    assert.equal(requests[1].signal.aborted, true);
    requests[1].resolve({ models: [] });
    await second;
    assert.deepEqual(session.state, { kind: 'idle' });
  }
});

test('recheck exact saved binding before dispatch, publication and explicit selection', async () => {
  for (const change of [null, { ...profile, keyRef: 'ref-b' },
    { ...profile, baseUrl: 'https://one.invalid/team/v1' }, { ...profile, model: 'different' }]) {
    for (const step of [1, 2, 3]) {
      let checks = 0, calls = 0;
      const session = externalModels({
        checkByokTarget: () => ++checks === step ? change : profile,
        listModels() { calls++; return catalog; },
      });
      await session.confirm(session.prepare(profile));
      if (step === 3) await session.select(session.state.models[0]);
      assert.equal(calls, step === 1 ? 0 : 1);
      assert.deepEqual(session.state, { kind: 'failed' });
    }
  }
});

test('revocation during selection discards late verification', async () => {
  const check = Promise.withResolvers();
  let count = 0;
  const session = externalModels({
    checkByokTarget: () => ++count === 3 ? check.promise : profile,
    listModels: () => catalog,
  });
  await session.confirm(session.prepare(profile));
  const pending = session.select(session.state.models[0]);
  session.revoke();
  check.resolve(profile);
  await pending;
  assert.deepEqual(session.state, { kind: 'idle' });
});

test('no implicit protocol, plaintext credential handoff or anonymous downgrade', () => {
  const session = externalModels({});
  for (const change of [{ protocol: 'auto' }, { baseUrl: 'http://localhost' },
    { baseUrl: 'https://user@one.invalid' }, { keyRef: undefined }, { keyRef: '' }, { model: '' }]) {
    assert.throws(() => session.prepare({ ...profile, ...change }), TypeError);
    assert.equal(session.state.kind, 'idle');
  }
});

test('failure preserves local choice without fallback or leaking host errors', async () => {
  for (const result of [() => { throw new Error('private fixture'); }, () => ({ data: [null] })]) {
    let calls = 0;
    const local = { model: 'Same' };
    const session = externalModels({
      checkByokTarget: () => profile,
      listModels() { calls++; return result(); },
      selectModel(model) { local.model = model; },
    });
    await session.confirm(session.prepare(profile));
    assert.deepEqual(session.state, { kind: 'failed' });
    assert.equal(calls, 1);
    assert.equal(local.model, 'Same');
  }
});

test('confirmation expires while the credential check is pending', async t => {
  let now = 0, calls = 0;
  t.mock.method(performance, 'now', () => now);
  const session = externalModels({
    checkByokTarget() { now = 60_000; return profile; },
    listModels() { calls++; return catalog; },
  });
  await session.confirm(session.prepare(profile));
  assert.equal(calls, 0);
  assert.equal(session.state.kind, 'failed');
});

test('an empty catalog stays empty and cannot select the saved model', async () => {
  const session = externalModels({ checkByokTarget: () => profile, listModels: () => ({ data: [] }) });
  await session.confirm(session.prepare(profile));
  await session.select({ id: profile.model });
  assert.equal(session.state.kind, 'ready');
  assert.deepEqual(session.state.models, []);
});
