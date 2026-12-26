// Synthetic read-only test for one-time startup capability probe and legacy default.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const calls = [];
let handler = async () => { throw new Error('unexpected bridge call'); };
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} }, dataset: {}, children: [], append() {}, remove() {},
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.window = {
  __TAURI__: {
    core: {
      invoke: async (cmd, payload) => {
        const req = payload && Object.prototype.hasOwnProperty.call(payload, 'req') ? payload.req : undefined;
        calls.push({ cmd, req: req === undefined ? undefined : structuredClone(req) });
        return handler(cmd, req);
      },
    },
    event: { listen: async () => () => {} },
  },
  matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
  addEventListener() {}, removeEventListener() {}, innerHeight: 800,
};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, body: fakeEl(), addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: () => fakeEl(),
};
globalThis.MutationObserver = undefined;
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.requestAnimationFrame = () => 0;
globalThis.cancelAnimationFrame = () => {};

let instance = 0;
async function freshApi() {
  const url = new URL(`../ui/js/api.js?startup-case=${++instance}`, import.meta.url).href;
  return await import(url);
}
function only(cmd, reqValue = undefined) {
  assert.equal(calls.length, 1, JSON.stringify(calls));
  assert.equal(calls[0].cmd, cmd);
  assert.deepEqual(calls[0].req, reqValue);
}

test('direct import is legacy and does not probe', async () => {
  calls.length = 0;
  const { api } = await freshApi();
  assert.equal(calls.length, 0, 'direct import must not send capability probe');
  handler = async (cmd) => {
    if (cmd === 'byok_review_turn') return 'legacy answer';
    throw new Error(`unexpected ${cmd}`);
  };
  assert.equal(await api.reviewTurn('ticket-direct'), 'legacy answer');
  only('byok_review_turn', { id: 'ticket-direct' });
});

test('in-flight legacy review stays unchanged when capability succeeds; next review selects meta once', async () => {
  calls.length = 0;
  const { api, probeReviewCapabilities, ApiError } = await freshApi();
  let resolveCapability;
  let resolveLegacy;
  let legacySettled = false;
  handler = async (cmd) => {
    if (cmd === 'byok_review_capabilities') return new Promise((resolve) => { resolveCapability = resolve; });
    if (cmd === 'byok_review_turn') return new Promise((resolve) => { resolveLegacy = resolve; });
    throw new Error(`unexpected ${cmd}`);
  };
  const probe = probeReviewCapabilities();
  const legacy = api.reviewTurn('ticket-inflight');
  legacy.then(() => { legacySettled = true; });
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_capabilities', 'byok_review_turn']);
  assert.deepEqual(calls[1].req, { id: 'ticket-inflight' });
  resolveCapability({ reviewTurnMeta: true });
  await probe;
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(legacySettled, false, 'in-flight old review remains pending');
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_capabilities', 'byok_review_turn'], 'late capability must not retry or switch in-flight old review');
  resolveLegacy('legacy in-flight answer');
  assert.equal(await legacy, 'legacy in-flight answer');
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_capabilities', 'byok_review_turn']);
  assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 1, 'probe runs once');

  calls.length = 0;
  handler = async (cmd) => {
    if (cmd === 'byok_review_turn_meta') return { answer: 'meta partial', finishReason: 'length' };
    throw new Error(`unexpected ${cmd}`);
  };
  assert.deepEqual(await api.reviewTurn('ticket-meta'), { answer: 'meta partial', finishReason: 'length' });
  only('byok_review_turn_meta', { id: 'ticket-meta' });
  assert.equal(calls.some((c) => ['settings_set', 'byok_save', 'byok_delete'].includes(c.cmd)), false);

  for (const [code] of [['byok_request_failed'], ['byok_cancelled'], ['byok_stale']]) {
    calls.length = 0;
    handler = async (cmd) => {
      if (cmd === 'byok_review_turn_meta') throw code;
      throw new Error(`unexpected ${cmd}`);
    };
    let caught = null;
    try { await api.reviewTurn('ticket-error'); } catch (e) { caught = e; }
    assert.ok(caught instanceof ApiError);
    assert.equal(caught.raw, code);
    only('byok_review_turn_meta', { id: 'ticket-error' });
  }
});

test('fresh old-host module keeps legacy errors single-call with no fallback', async () => {
  calls.length = 0;
  const { api, probeReviewCapabilities, ApiError } = await freshApi();
  handler = async (cmd) => {
    if (cmd === 'byok_review_capabilities') throw 'command not found';
    throw new Error(`unexpected ${cmd}`);
  };
  await probeReviewCapabilities();
  only('byok_review_capabilities');
  for (const code of ['byok_request_failed', 'byok_cancelled', 'byok_stale']) {
    calls.length = 0;
    handler = async (cmd) => {
      if (cmd === 'byok_review_turn') throw code;
      throw new Error(`unexpected ${cmd}`);
    };
    let caught = null;
    try { await api.reviewTurn('ticket-old-error'); } catch (e) { caught = e; }
    assert.ok(caught instanceof ApiError);
    assert.equal(caught.raw, code);
    only('byok_review_turn', { id: 'ticket-old-error' });
  }
});

test('probe error and non-true values resolve safely to legacy path and never re-probe', async () => {
  const scenarios = [
    ['error', async () => { throw 'command not found'; }],
    ['false', async () => { return { reviewTurnMeta: false }; }],
    ['string-true', async () => { return { reviewTurnMeta: 'true' }; }],
    ['number', async () => { return { reviewTurnMeta: 1 }; }],
    ['missing', async () => { return {}; }],
    ['null', async () => { return null; }],
  ];
  for (const [name, capabilityHandler] of scenarios) {
    calls.length = 0;
    {
      const { api, probeReviewCapabilities } = await freshApi();
      handler = async (cmd) => {
        if (cmd === 'byok_review_capabilities') return await capabilityHandler();
        if (cmd === 'byok_review_turn') return `legacy ${name}`;
        throw new Error(`unexpected ${cmd}`);
      };
      await probeReviewCapabilities();
      await probeReviewCapabilities();
      assert.equal(calls.filter((c) => c.cmd === 'byok_review_capabilities').length, 1, name);
      calls.length = 0;
      assert.equal(await api.reviewTurn(`ticket-${name}`), `legacy ${name}`);
      only('byok_review_turn', { id: `ticket-${name}` });
      assert.equal(calls.some((c) => c.cmd === 'byok_review_turn_meta'), false, name);
    }
  }
});

test('real startup entry fires one non-blocking probe before init and never awaits it', () => {
  const mainSrc = readFileSync(new URL('../ui/js/main.js', import.meta.url), 'utf8');
  assert.match(mainSrc, /import \{ inTauri, api, probeReviewCapabilities \} from '\.\/api\.js';/);
  assert.equal((mainSrc.match(/probeReviewCapabilities\(\)/g) || []).length, 1);
  assert.equal(mainSrc.includes('await probeReviewCapabilities'), false);
  const start = mainSrc.indexOf('async function boot()');
  const end = mainSrc.indexOf('subscribe((what)', start);
  assert.ok(start >= 0 && end > start);
  const body = mainSrc.slice(start, end);
  const probeAt = body.indexOf('void probeReviewCapabilities();');
  assert.ok(probeAt >= 0);
  assert.ok(probeAt > body.indexOf('if (!inTauri)'));
  assert.ok(probeAt < body.indexOf('await init();'));
});

test('unresolved probe never blocks legacy review; late success never retries or changes already-started review', async () => {
  calls.length = 0;
  const neverModule = await freshApi();
  let neverResolve;
  handler = async (cmd) => {
    if (cmd === 'byok_review_capabilities') return new Promise((resolve) => { neverResolve = resolve; });
    if (cmd === 'byok_review_turn') return 'old while permanently pending';
    throw new Error(`unexpected ${cmd}`);
  };
  const pendingProbe = neverModule.probeReviewCapabilities();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, 'byok_review_capabilities');
  assert.equal(await neverModule.api.reviewTurn('ticket-permanent-pending'), 'old while permanently pending');
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_capabilities', 'byok_review_turn']);
  assert.equal(typeof neverResolve, 'function', 'probe remains unresolved without timers');

  calls.length = 0;
  const lateModule = await freshApi();
  let resolveCapability;
  handler = async (cmd) => {
    if (cmd === 'byok_review_capabilities') return new Promise((resolve) => { resolveCapability = resolve; });
    if (cmd === 'byok_review_turn') return 'old before late capability';
    throw new Error(`unexpected ${cmd}`);
  };
  const lateProbe = lateModule.probeReviewCapabilities();
  assert.equal(await lateModule.api.reviewTurn('ticket-before-late'), 'old before late capability');
  const beforeLate = JSON.stringify(calls.map((c) => c.cmd));
  resolveCapability({ reviewTurnMeta: true });
  await lateProbe;
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(JSON.stringify(calls.map((c) => c.cmd)), beforeLate, 'late success must not retry or start a second review');
  calls.length = 0;
  handler = async (cmd) => {
    if (cmd === 'byok_review_turn_meta') return { answer: 'future meta answer' };
    throw new Error(`unexpected ${cmd}`);
  };
  assert.deepEqual(await lateModule.api.reviewTurn('ticket-future'), { answer: 'future meta answer' });
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_review_turn_meta']);
});

test('two probes issued while the first is unresolved make one bridge call; both finish and the next review selects meta once', async () => {
  calls.length = 0;
  const { api, probeReviewCapabilities } = await freshApi();
  let resolveCapability;
  let capabilityAttempts = 0;
  handler = async (cmd) => {
    if (cmd === 'byok_review_capabilities') {
      capabilityAttempts += 1;
      return new Promise((resolve) => { resolveCapability = resolve; });
    }
    throw new Error(`unexpected ${cmd}`);
  };
  const first = probeReviewCapabilities();
  const second = probeReviewCapabilities();
  assert.equal(capabilityAttempts, 1, 'second probe while first is pending must not invoke the bridge again');
  only('byok_review_capabilities');
  assert.equal(typeof resolveCapability, 'function');
  resolveCapability({ reviewTurnMeta: true });
  await Promise.all([first, second]);
  only('byok_review_capabilities');

  calls.length = 0;
  handler = async (cmd) => {
    if (cmd === 'byok_review_turn_meta') return { answer: 'meta after concurrent probes', finishReason: 'length' };
    throw new Error(`unexpected ${cmd}`);
  };
  assert.deepEqual(await api.reviewTurn('ticket-after-concurrent-probe'), { answer: 'meta after concurrent probes', finishReason: 'length' });
  only('byok_review_turn_meta', { id: 'ticket-after-concurrent-probe' });
});
