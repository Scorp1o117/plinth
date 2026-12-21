import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { chatTarget } from '../ui/js/screens/chat-target.mjs';
import { describeService, parseModels } from '../lib/service-discovery.mjs';
import * as bundled from '../ui/js/service-discovery.mjs';

const profile = { keyRef: 'ref-a', baseUrl: 'https://example.invalid', model: 'CaseSensitive' };

test('the compatibility entry and the desktop share one service descriptor and parser', () => {
  assert.equal(describeService, bundled.describeService);
  assert.equal(parseModels, bundled.parseModels);
});

test('cancel before lookup completes or switch during verification discards late results', async () => {
  const lookup = Promise.withResolvers();
  const check = Promise.withResolvers();
  const seen = [];
  const target = chatTarget({
    byok: () => lookup.promise,
    checkByokTarget(ref) { seen.push(ref); return check.promise; },
  });
  assert.equal(target.state.kind, 'local');
  const first = target.preview();
  target.local();
  lookup.resolve(profile);
  await first;
  assert.deepEqual(seen, []);
  const second = target.preview();
  await Promise.resolve();
  assert.deepEqual(seen, ['ref-a']);
  target.local();
  check.resolve(profile);
  await second;
  assert.deepEqual(target.state, { kind: 'local' });
});

test('missing, stale, malformed or unavailable bindings never select a fallback', async () => {
  for (const change of [{ keyRef: 'ref-b' }, { model: 'new' }, { baseUrl: 'https://other.invalid' }, null]) {
    const target = chatTarget({
      byok: async () => profile,
      checkByokTarget: async () => change ? { ...profile, ...change } : null,
    });
    await target.preview();
    assert.deepEqual(target.state, { kind: 'failed' });
  }
  for (const saved of [null, { ...profile, baseUrl: 'https://example.invalid/?secret=value' }]) {
    const target = chatTarget({ byok: async () => saved });
    await target.preview();
    assert.deepEqual(target.state, { kind: saved ? 'failed' : 'missing' });
  }
  const denied = chatTarget({ byok: async () => { throw new Error('private'); } });
  await denied.preview();
  assert.deepEqual(denied.state, { kind: 'failed' });
});

test('explicit availability errors are retryable while missing, stale, repair and mismatches stay final', async () => {
  for (const raw of ['byok_store', 'byok_unavailable']) {
    let fail = true;
    const target = chatTarget({
      byok: async () => { if (fail) throw { raw }; return profile; },
      checkByokTarget: async () => { if (fail) throw { raw }; return profile; },
    });
    await target.preview();
    assert.deepEqual(target.state, { kind: 'unavailable' });
    await target.preview();
    assert.deepEqual(target.state, { kind: 'unavailable' });
    fail = false;
    await target.preview();
    assert.equal(target.state.kind, 'verified');
    assert.equal(target.state.keyRef, profile.keyRef);
  }
  const checkFail = chatTarget({
    byok: async () => profile,
    checkByokTarget: async () => { throw { raw: 'byok_store' }; },
  });
  await checkFail.preview();
  assert.deepEqual(checkFail.state, { kind: 'unavailable' });
  for (const raw of ['byok_stale', 'byok_invalid', 'byok_too_large', 'byok_failed']) {
    const target = chatTarget({
      byok: async () => profile,
      checkByokTarget: async () => { throw { raw }; },
    });
    await target.preview();
    assert.deepEqual(target.state, { kind: 'failed' }, raw);
  }
});

test('a revoked selection cannot overwrite a newer preview even if its check completes last', async () => {
  const slow = Promise.withResolvers();
  const next = { ...profile, keyRef: 'ref-b', model: 'next' };
  let saved = profile;
  const target = chatTarget({
    byok: async () => saved,
    checkByokTarget: ref => ref === profile.keyRef ? slow.promise : next,
  });
  const old = target.preview();
  await Promise.resolve();
  target.invalidate();
  saved = next;
  await target.preview();
  slow.resolve(profile);
  await old;
  assert.deepEqual(target.state, { kind: 'verified', ...next, displayUrl: 'https://example.invalid/v1' });
});

test('mock dispatch rechecks only the chosen reference and refuses rotation or deletion', async () => {
  const deliveries = [];
  const requests = [];
  let bound = profile;
  const target = chatTarget({
    byok: async () => bound,
    checkByokTarget: async ref => {
      requests.push(ref);
      if (ref !== bound?.keyRef) throw new Error('stale');
      return bound;
    },
  });
  // The fake sink exists only in this test. Production has no outbound BYOK route.
  const dispatch = () => {
    const selected = target.state;
    if (selected.kind !== 'verified' || selected.keyRef !== bound?.keyRef) return;
    deliveries.push(bound.model);
  };
  await target.preview();
  dispatch();
  bound = { ...profile, keyRef: 'rotated', model: 'replacement' };
  await target.preview();
  assert.equal(target.state.kind, 'failed');
  dispatch();
  assert.deepEqual(requests, ['ref-a', 'ref-a']);
  await target.preview();
  dispatch();
  bound = null;
  await target.preview();
  dispatch();
  assert.deepEqual(deliveries, ['CaseSensitive', 'replacement']);
  assert.deepEqual(requests, ['ref-a', 'ref-a', 'rotated', 'rotated']);
  assert.equal(target.state.kind, 'failed');
});

test('the original descriptor and saved-profile checks share raw URL cases', async () => {
  const cases = JSON.parse(readFileSync(new URL('./byok-url-cases.json', import.meta.url), 'utf8'));
  for (const [baseUrl, error] of cases) {
    const saved = { ...profile, baseUrl };
    if (error) assert.throws(() => describeService('openai', baseUrl), TypeError);
    const refs = [];
    const target = chatTarget({
      byok: async () => saved,
      checkByokTarget: async ref => {
        refs.push(ref);
        if (error) throw { raw: error };
        return saved;
      },
    });
    await target.preview();
    assert.deepEqual(refs, [saved.keyRef]);
    if (!error) {
      assert.equal(target.state.kind, 'verified');
      assert.equal(target.state.baseUrl, baseUrl);
    } else {
      assert.deepEqual(target.state, { kind: 'repair' });
    }
  }
});

test('a late legacy error cannot replace a corrected preview', async () => {
  const old = Promise.withResolvers();
  let saved = { ...profile, baseUrl: 'https://example.invalid/a/../v1' };
  const target = chatTarget({
    byok: async () => saved,
    checkByokTarget: ref => ref === profile.keyRef ? old.promise : saved,
  });
  const pending = target.preview();
  await Promise.resolve();
  target.invalidate();
  saved = { ...profile, keyRef: 'new-ref' };
  await target.preview();
  old.reject({ raw: 'byok_dot_segment' });
  await pending;
  assert.equal(target.state.kind, 'verified');
  assert.equal(target.state.keyRef, saved.keyRef);
});
