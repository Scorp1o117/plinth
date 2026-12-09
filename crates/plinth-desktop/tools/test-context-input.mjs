// The context length's two controls (issue #53): one number, typed into a field above the slider. The rules live in
// ui/js/ctxlen.js; this is what a typed value may become. The module is imported the same way the other UI tests import a
// browser module: as a data URL, because the UI files are plain ES modules and this package is not type: module.
// Run: node --test tools/test-context-input.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/ctxlen.js'), 'utf8');
const { CTX_MIN, CTX_STEP, CTX_MAX_UNKNOWN, ctxMax, ctxClamp, ctxCommit } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const onGrid = (n) => n >= CTX_MIN && (n - CTX_MIN) % CTX_STEP === 0;
// what the slider itself can hold: min, max and step from the field's attributes (ui/js/screens/tuning.js)
const sliderCeiling = (max) => CTX_MIN + Math.floor((max - CTX_MIN) / CTX_STEP) * CTX_STEP;

test('the ceiling is the context the model was trained for, and the old 32768 when the header says nothing', () => {
  assert.equal(ctxMax({ ctx_train: 262144 }), 262144);
  assert.equal(ctxMax({ ctx_train: 131072 }), 131072);
  assert.equal(ctxMax(null), CTX_MAX_UNKNOWN);
  assert.equal(ctxMax({}), CTX_MAX_UNKNOWN);
  assert.equal(ctxMax({ ctx_train: 0 }), CTX_MAX_UNKNOWN);
  // nothing the engines offer is below the smallest step
  assert.equal(ctxMax({ ctx_train: 512 }), CTX_MIN);
  // a probe that gave no answer does not cut a larger number the field already holds
  assert.equal(ctxMax(null, 131072), 131072);
  assert.equal(ctxMax({ ctx_train: 0 }, 65536), 65536);
  assert.equal(ctxMax(null, '32768'), 32768);
  // a model that does answer is believed over the number: it is the limit the start would hit
  assert.equal(ctxMax({ ctx_train: 32768 }, 131072), 32768);
});

test('an exact trained length is reachable by typing it', () => {
  // the two numbers the listener named
  assert.equal(ctxClamp('262144', ctxMax({ ctx_train: 262144 })), 262144);
  assert.equal(ctxClamp('32768', ctxMax({ ctx_train: 32768 })), 32768);
  assert.equal(ctxCommit('262144', 262144, 8192), 262144);
  assert.equal(ctxCommit('32768', 32768, 8192), 32768);
});

test('a typed value is clamped to what the loaded model supports, like the slider', () => {
  // above the trained length: the ceiling, never a number the start command would have to cut anyway
  assert.equal(ctxClamp(999999, 32768), 32768);
  assert.equal(ctxClamp(65536, 32768), 32768);
  assert.equal(ctxCommit('999999', 32768, 8192), 32768);
  // below the smallest context the engines offer
  assert.equal(ctxClamp(0, 32768), CTX_MIN);
  assert.equal(ctxClamp(-4096, 32768), CTX_MIN);
  assert.equal(ctxCommit('256', 32768, 8192), CTX_MIN);
  // and the drag path is clamped the same way
  assert.equal(ctxClamp(4096, 8192), 4096);
  assert.equal(ctxClamp(8192, 8192), 8192);
});

test('every value is one the slider can show: a whole number of steps from the smallest', () => {
  for (const v of [2048, 2049, 3000, 4096, 5000, 8191, 10000, 32767, 32768, 65536, 131072, 262144]) {
    const n = ctxClamp(v, 262144);
    assert.ok(onGrid(n), `${v} -> ${n} is not on the slider's step`);
    assert.ok(n >= CTX_MIN && n <= 262144, `${v} -> ${n} is outside 2048..262144`);
  }
  assert.equal(ctxClamp(5000, 32768), 5120);
  assert.equal(ctxClamp(4600, 32768), 4096);
});

test('a trained length that is not a step keeps the slider usable', () => {
  const max = ctxMax({ ctx_train: 10000 });
  assert.equal(max, 10000);
  assert.equal(ctxClamp(10000, max), sliderCeiling(max));
  assert.equal(ctxClamp(999999, max), sliderCeiling(max));
  assert.ok(onGrid(ctxClamp(999999, max)));
});

test('text that is not a number leaves the value it had: no crash, no half-typed number', () => {
  // the field is type=number, so a letter typed into it arrives as an empty value
  assert.equal(ctxClamp('', 32768), null);
  assert.equal(ctxClamp('   ', 32768), null);
  assert.equal(ctxClamp('abc', 32768), null);
  assert.equal(ctxClamp('8192abc', 32768), null);
  assert.equal(ctxClamp(NaN, 32768), null);
  assert.equal(ctxClamp(Infinity, 32768), null);
  assert.equal(ctxClamp(null, 32768), null);
  assert.equal(ctxClamp(undefined, 32768), null);
  assert.equal(ctxCommit('', 32768, 8192), 8192);
  assert.equal(ctxCommit('abc', 32768, 8192), 8192);
  // and so does a ceiling that could not be read
  assert.equal(ctxClamp(8192, NaN), 8192);
  // groups of digits are one number: a pasted 262,144 is not thrown away
  assert.equal(ctxCommit(' 262,144 ', 262144, 8192), 262144);
  assert.equal(ctxCommit('32 768', 32768, 8192), 32768);
});

test('a context saved in a launch profile survives save and load', () => {
  // the profile the screen makes from the field (ui/js/screens/tuning.js, profileFromOptions): the number, not its text
  const max = ctxMax({ ctx_train: 262144 });
  const profile = { name: 'long chat', engine: 'llama_cpp', preset: 'balanced', context: ctxCommit('131072', max, 8192) };
  assert.equal(typeof profile.context, 'number');
  const loaded = JSON.parse(JSON.stringify(profile));   // plinth.model.json, and the settings presets beside it
  assert.equal(loaded.context, 131072);
  assert.equal(ctxClamp(loaded.context, max), 131072);
  // opened under a model trained for less, the same profile shows the smaller limit instead of a number that would be cut
  const smaller = ctxMax({ ctx_train: 32768 });
  assert.equal(ctxClamp(loaded.context, smaller), 32768);
  // a profile saved with a value between two steps opens on a step
  assert.equal(ctxClamp(JSON.parse(JSON.stringify({ context: 5000 })).context, 32768), 5120);
});

test('issue #72: a native Basalt pack carries its trained length, so the ceiling is not the unknown fallback', () => {
  // The pack has no GGUF header; the backend states the pinned model's trained length in the probe facts
  // (`ctx_train`, from `PINNED_CONTEXT_LENGTH` = the pinned GGUF's `qwen4exp.context_length`). The ceiling decision
  // is then the model's own length, and an exact typed value at that length is reachable.
  const nativePackProbe = { ctx_train: 262144 };
  assert.equal(ctxMax(nativePackProbe), 262144);
  assert.equal(ctxClamp('262144', ctxMax(nativePackProbe)), 262144);
  assert.equal(ctxCommit('262144', ctxMax(nativePackProbe), 8192), 262144);
  assert.equal(ctxClamp(999999, ctxMax(nativePackProbe)), 262144, 'above the trained length still clamps to it');
  // the GGUF path is unchanged: a header that says nothing still falls back, and a saved larger value is kept
  assert.equal(ctxMax({ ctx_train: 0 }), CTX_MAX_UNKNOWN);
  assert.equal(ctxMax(null, 131072), 131072);
});
