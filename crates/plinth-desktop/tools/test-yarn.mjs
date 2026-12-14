// The explicit YaRN extension of the context (issue #279): what the parameters screen says before a start.
// Run: node --test tools/test-yarn.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/yarn.js'), 'utf8');
const { ROPE_FLAGS, namesRopeFlag, yarnPreview } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

test('nothing typed means no scaling at all', () => {
  for (const v of [null, undefined, '', '   ', 'abc', NaN, 0, -1]) assert.equal(yarnPreview({ ctx_train: 262144 }, v).state, 'off', `${JSON.stringify(v)}`);
});

test('a target past the stated length is the one case that is written', () => {
  const p = yarnPreview({ ctx_train: 262144, ctx_source: 'gguf_header' }, 524288);
  assert.equal(p.state, 'ok');
  assert.equal(p.declared, 262144);
  assert.equal(p.target, 524288);
  assert.equal(p.factor, 2);
  // 256K, 512K and 1M inside a stated 1M are the model's own context: none of them is an extension
  for (const n of [262144, 524288, 1048576]) assert.equal(yarnPreview({ ctx_train: 1048576 }, n).state, 'refused', `${n} is inside what the model states`);
  assert.equal(yarnPreview({ ctx_train: 1048576 }, 1048576).reason, 'not_longer');
  assert.equal(yarnPreview({ ctx_train: 1048576 }, 2097152).state, 'ok');
});

test('a model that already scales is never given a second scaling', () => {
  const probe = { ctx_train: 262144, ctx_rope_scaling: { kind: 'yarn', factor: 4, original_context: 65536 } };
  const p = yarnPreview(probe, 524288);
  assert.equal(p.state, 'refused');
  assert.equal(p.reason, 'stacked');
});

test('a model that states no length is not given a guessed factor', () => {
  for (const probe of [null, {}, { ctx_train: 0 }, { ctx_train: 'nope' }]) {
    const p = yarnPreview(probe, 524288);
    assert.equal(p.state, 'refused', `${JSON.stringify(probe)}`);
    assert.equal(p.reason, 'unknown');
  }
});

test('the person\'s own rope arguments decide the scaling', () => {
  for (const args of [['--rope-scaling', 'linear'], ['--rope-freq-scale=0.5'], ['--yarn-orig-ctx', '65536'], ['--rope-scale', '2']]) {
    assert.equal(namesRopeFlag(args), true, `${args}`);
    assert.equal(yarnPreview({ ctx_train: 262144 }, 524288, args).state, 'raw');
  }
  assert.equal(namesRopeFlag(['--temp', '0.7', '-n', '512']), false);
  assert.equal(namesRopeFlag([]), false);
  assert.equal(namesRopeFlag(null), false);
  assert.equal(ROPE_FLAGS.length, 6);
});

test('a target that is not longer than the stated length is not an extension', () => {
  const p = yarnPreview({ ctx_train: 262144 }, 262144);
  assert.equal(p.state, 'refused');
  assert.equal(p.reason, 'not_longer');
  assert.equal(yarnPreview({ ctx_train: 262144 }, 131072).reason, 'not_longer');
  // a typed number with a fraction is read as a whole number of tokens
  assert.equal(yarnPreview({ ctx_train: 262144 }, '524288.9').target, 524288);
});
