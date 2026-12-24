// Read-only synthetic test for api.js review capability decision vs one invocation.
// Simulates capability input directly; no real capability probe, host command,
// network, filesystem write, environment, or real ticket/credential access.
import assert from 'node:assert/strict';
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

const { api, reviewCommandFor, ApiError } = await import(new URL('../ui/js/api.js', import.meta.url).href);

function assertOnly(cmd, id) {
  assert.equal(calls.length, 1, `exactly one bridge call, got ${JSON.stringify(calls)}`);
  assert.equal(calls[0].cmd, cmd);
  assert.deepEqual(calls[0].req, { id });
}

test('capability decision is pure, strict, and defaults to legacy command', () => {
  const before = calls.length;
  assert.equal(reviewCommandFor(undefined), 'byok_review_turn');
  assert.equal(reviewCommandFor(null), 'byok_review_turn');
  assert.equal(reviewCommandFor(false), 'byok_review_turn');
  assert.equal(reviewCommandFor({}), 'byok_review_turn');
  assert.equal(reviewCommandFor({ reviewTurnMeta: false }), 'byok_review_turn');
  assert.equal(reviewCommandFor({ reviewTurnMeta: 'true' }), 'byok_review_turn');
  assert.equal(reviewCommandFor({ reviewTurnMeta: 1 }), 'byok_review_turn');
  assert.equal(reviewCommandFor(true), 'byok_review_turn');
  assert.equal(reviewCommandFor({ reviewTurnMeta: true }), 'byok_review_turn_meta');
  assert.equal(calls.length, before, 'decision never calls the bridge');
});

test('old host string uses old command once; meta answer-only and length objects use meta once', async () => {
  calls.length = 0;
  handler = async () => 'legacy string answer';
  assert.equal(await api.reviewTurn('ticket-old-string'), 'legacy string answer');
  assertOnly('byok_review_turn', 'ticket-old-string');

  calls.length = 0;
  handler = async () => 'legacy truthy capability answer';
  assert.equal(await api.reviewTurn('ticket-old-truthy', { reviewTurnMeta: 'true' }), 'legacy truthy capability answer');
  assertOnly('byok_review_turn', 'ticket-old-truthy');

  calls.length = 0;
  handler = async () => ({ answer: 'normal answer' });
  assert.deepEqual(await api.reviewTurn('ticket-meta-normal', { reviewTurnMeta: true }), { answer: 'normal answer' });
  assertOnly('byok_review_turn_meta', 'ticket-meta-normal');

  calls.length = 0;
  handler = async () => ({ answer: 'partial answer', finishReason: 'length' });
  assert.deepEqual(
    await api.reviewTurn('ticket-meta-length', { reviewTurnMeta: true }),
    { answer: 'partial answer', finishReason: 'length' },
  );
  assertOnly('byok_review_turn_meta', 'ticket-meta-length');
  assert.equal(calls.some((c) => ['byok_prepare_turn', 'byok_cancel_turn', 'chat_send'].includes(c.cmd)), false);
});

test('failure cancel and expiry each reject once with original code and never probe or fall back', async () => {
  const cases = [
    ['ticket-old-fail', undefined, 'byok_request_failed', 'byok_review_turn'],
    ['ticket-old-expire', undefined, 'byok_stale', 'byok_review_turn'],
    ['ticket-meta-fail', { reviewTurnMeta: true }, 'byok_after_handoff', 'byok_review_turn_meta'],
    ['ticket-meta-cancel', { reviewTurnMeta: true }, 'byok_cancelled', 'byok_review_turn_meta'],
    ['ticket-meta-expire', { reviewTurnMeta: true }, 'byok_stale', 'byok_review_turn_meta'],
  ];
  for (const [id, capability, code, expectedCmd] of cases) {
    calls.length = 0;
    let invocations = 0;
    handler = async () => { invocations += 1; throw code; };
    let caught = null;
    try { await api.reviewTurn(id, capability); } catch (e) { caught = e; }
    assert.ok(caught instanceof ApiError, `${id}: original failure must reject`);
    assert.equal(caught.raw, code, `${id}: original raw error must be preserved`);
    assert.equal(caught.message, code, `${id}: original message must not be swallowed`);
    assert.equal(invocations, 1, `${id}: exactly one review invocation`);
    assertOnly(expectedCmd, id);
    assert.equal(calls.some((c) => ['byok_prepare_turn', 'byok_cancel_turn', 'chat_send'].includes(c.cmd)), false,
      `${id}: no probe, fallback, or send`);
  }
});
