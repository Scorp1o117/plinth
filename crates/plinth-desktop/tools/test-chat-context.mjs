import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
const source = readFileSync(new URL('../ui/js/chat-context.js', import.meta.url));
const { context, compact } = await import('data:text/javascript;base64,' + source.toString('base64'));
const messages = [
  { role: 'user', content: '旧🙂'.repeat(800) },
  { role: 'assistant', content: 'first' },
  { role: 'user', content: 'recent' },
  { role: 'assistant', content: 'answer', stats: { total_tokens: 1528 } },
];
const opts = { messages, limit: 1536, draft: () => 'draft', current: () => true, progress() {} };

test('usage is per request, unknown limit stays unknown, 8 left warns', () => {
  assert.deepEqual(context(messages, 1536), { used: 1528, max: 1536, left: 8, estimated: false, warn: true });
  assert.equal(context(messages, 0).left, null);
  assert.equal(context([], null).used, null);
  assert.equal(context(messages.slice(0, 2), 1536).estimated, true);
});

test('large Unicode turn splits safely and independent calls merge until draft and reply fit', async () => {
  let pass, calls = 0, input = '';
  const result = await compact({ ...opts, progress(n) { pass = n; }, generate: async (m, output) => {
    calls++;
    assert.equal(m.length, 2);
    assert.ok(Buffer.byteLength(m[0].content + m[1].content) + output + 128 <= 1536);
    assert.ok(!m[1].content.includes('�'));
    if (pass === 1) input += m[1].content;
    return pass === 1 ? 'a'.repeat(190) : 'merged';
  } });
  assert.ok(calls > 6 && pass === 2);
  assert.equal(input, 'user: ' + messages[0].content + '\nassistant: first\n');
  assert.deepEqual(result.slice(1).map(m => m.content), messages.slice(-2).map(m => m.content));
  assert.equal(result.at(-1).stats.total_tokens, 1528);
  assert.equal(messages.at(-1).beforeCompaction, undefined);
  const after = context(result, 1536, 'draft');
  assert.ok(after.estimated && after.left > 1000 && !after.warn);
  const next = context([...result, { role: 'user', content: 'draft' },
    { role: 'assistant', content: 'reply', stats: { total_tokens: 96 } }], 1536);
  assert.deepEqual(next, { used: 96, max: 1536, left: 1440, estimated: false, warn: false });
  assert.equal(result[0].role, 'system');
  assert.equal(result[0].content, 'merged\nmerged');
});

test('failure, empty output, cancellation, late completion, lack of progress or space preserve all messages', async () => {
  const before = JSON.stringify(messages);
  for (const reason of ['fail', 'empty', 'cancelled', 'stale', 'progress', 'space', 'unknown']) {
    let n = 0;
    await assert.rejects(compact({ ...opts,
      limit: reason === 'unknown' ? null : 1536,
      draft: () => reason === 'space' ? 'x'.repeat(1400) : 'draft',
      current: () => !(reason === 'cancelled' && n >= 2 || reason === 'stale' && n >= 6),
      generate: async m => {
        n++;
        if (reason === 'fail' && n === 2) throw Error('failed');
        if (reason === 'empty' && n === 2) return ' ';
        return reason === 'progress' ? m[1].content : 'ok';
      },
    }));
    assert.equal(JSON.stringify(messages), before);
    assert.equal(context(messages, 1536).left, 8);
  }
});
