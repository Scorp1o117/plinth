import { test } from 'node:test';
import assert from 'node:assert/strict';
import { externalModels } from '../ui/js/external-models.mjs';
import { savedOpenAIList } from '../ui/js/saved-openai-list.mjs';

const profile = { protocol: 'openai', baseUrl: 'https://one.invalid/team/v1/', model: 'Same', keyRef: 'ref-a' };
const target = { ...profile, modelsUrl: 'https://one.invalid/team/v1/models' };
const payload = { data: [{ id: 'Same' }, { id: 'Same' }, { id: 'NEW' }] };
const unavailable = error => error.message === 'Model list unavailable' && !('cause' in error);

function fixture(overrides = {}) {
  const calls = [];
  const active = { saved: { kind: 'verified', keyRef: profile.keyRef, baseUrl: profile.baseUrl, model: profile.model } };
  const tickets = {
    prepare: ref => 'ticket-' + ref,
    review: () => payload,
    cancel: () => {},
    ...overrides,
  };
  const traced = {};
  for (const [name, fn] of Object.entries(tickets)) {
    traced[name] = (...args) => { calls.push([name, ...args]); return fn(...args); };
  }
  const listModels = savedOpenAIList(() => active.saved, traced);
  const picker = externalModels({ checkByokTarget: () => active.saved, listModels });
  return { active, calls, listModels, picker };
}

test('only a confirmed preview sends a reference then a ticket, leaving parsing to the picker', async () => {
  const { calls, picker } = fixture();
  const preview = picker.prepare({ ...profile, apiKey: 'fake', text: 'private chat', headers: {} });
  await picker.confirm({ ...preview });
  assert.deepEqual(calls, []);
  await Promise.all([picker.confirm(preview), picker.confirm(preview)]);
  assert.deepEqual(calls, [['prepare', 'ref-a'], ['review', 'ticket-ref-a']]);
  assert.deepEqual(picker.state.models, [{ id: 'Same' }, { id: 'NEW' }]);
  assert.equal(picker.state.kind, 'ready');
});

test('no ticket for anonymous, unverified, mismatched, plaintext or non-OpenAI targets', async () => {
  const { calls, active, listModels } = fixture();
  const controller = new AbortController();
  for (const change of [
    { protocol: 'ollama', modelsUrl: 'https://one.invalid/team/v1/tags' },
    { keyRef: undefined, model: undefined }, { keyRef: 'ref-b' }, { model: 'other' },
    { baseUrl: 'https://one.invalid/team/v1' }, { modelsUrl: 'https://two.invalid/v1/models' },
  ]) {
    await assert.rejects(listModels({ ...target, ...change }, controller.signal), unavailable);
  }
  for (const change of [{ kind: 'checking' }, { protocol: 'ollama' },
    { baseUrl: 'http://localhost', modelsUrl: 'http://localhost/v1/models' }]) {
    active.saved = { ...profile, kind: 'verified', ...change };
    await assert.rejects(listModels({ ...target, baseUrl: active.saved.baseUrl,
      modelsUrl: change.modelsUrl ?? target.modelsUrl }, controller.signal), unavailable);
  }
  active.saved = { ...profile, kind: 'verified' };
  controller.abort('private');
  await assert.rejects(listModels(target, controller.signal), unavailable);
  assert.deepEqual(calls, []);
});

test('a late prepare is cancelled by its own ID without opening review or retiring a newer list', async () => {
  const started = Promise.withResolvers();
  const late = Promise.withResolvers();
  const { active, calls, picker } = fixture({
    prepare(ref) {
      if (ref === 'ref-b') return 'new';
      started.resolve();
      return late.promise;
    },
  });
  const old = picker.confirm(picker.prepare(profile));
  await started.promise;
  active.saved = { ...active.saved, keyRef: 'ref-b' };
  await picker.confirm(picker.prepare({ ...active.saved, protocol: 'openai' }));
  const ready = picker.state;
  late.resolve('old');
  await old;
  assert.deepEqual(calls, [['prepare', 'ref-a'], ['prepare', 'ref-b'], ['review', 'new'], ['cancel', 'old']]);
  assert.equal(ready.kind, 'ready');
  assert.equal(picker.state, ready);
});

test('revocation during review cancels exactly once and discards late success even if cancellation fails', async () => {
  const started = Promise.withResolvers();
  const late = Promise.withResolvers();
  const { calls, picker } = fixture({
    review() { started.resolve(); return late.promise; },
    cancel() { return Promise.reject(new Error('private')); },
  });
  const pending = picker.confirm(picker.prepare(profile));
  await started.promise;
  picker.revoke();
  picker.cancel();
  late.resolve(payload);
  await pending;
  assert.deepEqual(calls, [['prepare', 'ref-a'], ['review', 'ticket-ref-a'], ['cancel', 'ticket-ref-a']]);
  assert.deepEqual(picker.state, { kind: 'idle' });
});

test('replacing a verified snapshot during either await invalidates the same-name result', async () => {
  for (const phase of ['prepare', 'review']) {
    const { active, calls, listModels } = fixture({
      [phase]() {
        active.saved = { ...active.saved };
        return phase === 'prepare' ? 'old' : payload;
      },
    });
    await assert.rejects(listModels(target, new AbortController().signal), unavailable);
    assert.deepEqual(calls[1], phase === 'prepare' ? ['cancel', 'old'] : ['review', 'ticket-ref-a']);
  }
});

test('host errors stay opaque, malformed tickets never reach review, completed operations detach cancellation', async () => {
  for (const overrides of [
    { prepare: () => { throw new Error('private'); } },
    { prepare: () => ({ id: 'bad' }) },
    { review: () => Promise.reject(new Error('private')) },
  ]) {
    const { calls, listModels } = fixture(overrides);
    const controller = new AbortController();
    await assert.rejects(listModels(target, controller.signal), unavailable);
    controller.abort();
    assert.equal(calls.length, overrides.review ? 2 : 1);
  }
  const { calls, listModels } = fixture();
  const controller = new AbortController();
  assert.equal(await listModels(target, controller.signal), payload);
  controller.abort();
  assert.equal(calls.length, 2);
});

test('a ticket cannot outlive an in-place protocol change or a failed profile lookup', async () => {
  for (const fail of [false, true]) {
    const { active, calls, listModels } = fixture({
      prepare() {
        if (fail) Object.defineProperty(active, 'saved', { get() { throw new Error('private'); } });
        else active.saved.protocol = 'ollama';
        return 'retired';
      },
    });
    await assert.rejects(listModels(target, new AbortController().signal), unavailable);
    assert.deepEqual(calls, [['prepare', 'ref-a'], ['cancel', 'retired']]);
  }
});
