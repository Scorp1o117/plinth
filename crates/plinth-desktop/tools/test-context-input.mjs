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
const { CTX_MIN, CTX_STEP, CTX_MAX_FILE, ctxFacts, ctxMax, ctxClamp, ctxCommit, ctxExact, ctxCommitExact } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const onGrid = (n) => n >= CTX_MIN && (n - CTX_MIN) % CTX_STEP === 0;
// what the slider itself can hold: min, max and step from the field's attributes (ui/js/screens/tuning.js)
const sliderCeiling = (max) => CTX_MIN + Math.floor((max - CTX_MIN) / CTX_STEP) * CTX_STEP;

test('the ceiling is the length the model states, and never a number Plinth made up', () => {
  assert.equal(ctxMax({ ctx_train: 262144 }), 262144);
  assert.equal(ctxMax({ ctx_train: 131072 }), 131072);
  assert.equal(ctxMax({ ctx_train: 1048576 }), 1048576);
  // nothing the engines offer is below the smallest step
  assert.equal(ctxMax({ ctx_train: 512 }), CTX_MIN);
  // a model that does answer is believed over the number the field already holds: it is the limit the start would hit
  assert.equal(ctxMax({ ctx_train: 32768 }, 131072), 32768);
});

test('issue #279: a model that states no length is unknown, not 32768', () => {
  // A native pack reached through a Hub row used to answer `ctx_train: 0`, and the slider then stopped at 32768 as if
  // the model did. Nothing states a length now, so Plinth states none either: the only bound left is its own launch-file
  // rule, and a value the field already holds is kept.
  for (const probe of [null, undefined, {}, { ctx_train: 0 }, { ctx_train: 'nope' }, { ctx_train: NaN }]) {
    const f = ctxFacts(probe);
    assert.equal(f.known, false, `${JSON.stringify(probe)} must stay unknown`);
    assert.equal(f.declared, null);
    assert.equal(ctxMax(probe), CTX_MAX_FILE, 'the file rule, not a model length');
  }
  assert.equal(ctxFacts({ ctx_train: 0 }).source, 'unknown');
  assert.equal(ctxMax(null, 131072), CTX_MAX_FILE, 'a saved value is never cut down, and never below the file rule');
  // 256K, 512K and 1M are all reachable when nothing states a length; the engine decides what it can start
  for (const n of [262144, 524288, 1048576]) assert.equal(ctxClamp(n, ctxMax({ ctx_train: 0 })), n);
});

test('issue #279: a pack that states 1M reaches 256K, 512K and 1M without any scaling', () => {
  // The pack's own header states the length it was built for (`native_pack_header`). Every value inside it is the
  // model's own context: none of them is past the stated length, so none of them asks for a scaling of its own.
  const probe = { ctx_train: 1048576, ctx_source: 'native_pack_header' };
  const f = ctxFacts(probe);
  assert.equal(f.known, true);
  assert.equal(f.declared, 1048576);
  assert.equal(f.source, 'native_pack_header');
  const max = ctxMax(probe);
  for (const n of [262144, 524288, 1048576]) {
    assert.equal(ctxClamp(String(n), max), n, `${n} is inside what the pack states`);
    assert.equal(ctxCommit(String(n), max, 8192), n);
  }
  assert.equal(ctxClamp(2097152, max), 1048576, 'past the stated length the ceiling is the stated length');
});

test('the same file answers the same way from every entry it is reached from', () => {
  // A local import, a Hub download and a file the Hub route reused by hash are the same bytes: the backend answers from
  // the file (`library_probe`), so the probe shape is the same whatever the row is called and the ceiling cannot change.
  const local = { ctx_train: 1048576, ctx_source: 'native_pack_header' };
  const hub = { ctx_train: 1048576, ctx_source: 'native_pack_header' };
  assert.equal(ctxMax(local), ctxMax(hub));
  assert.equal(ctxFacts(local).source, ctxFacts(hub).source);
  // a Hub answer about a repository that holds no readable header stays unknown instead of borrowing another row's number
  assert.equal(ctxFacts({ ctx_train: 0, ctx_source: 'unknown' }).known, false);
});

test('an exact stated length is reachable by typing it', () => {
  // the two numbers the listener named
  assert.equal(ctxClamp('262144', ctxMax({ ctx_train: 262144 })), 262144);
  assert.equal(ctxClamp('32768', ctxMax({ ctx_train: 32768 })), 32768);
  assert.equal(ctxCommit('262144', 262144, 8192), 262144);
  assert.equal(ctxCommit('32768', 32768, 8192), 32768);
});

test('a typed value is clamped to what the loaded model supports, like the slider', () => {
  // above the stated length: the ceiling, never a number the start command would have to cut anyway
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
  for (const v of [2048, 2049, 3000, 4096, 5000, 8191, 10000, 32767, 32768, 65536, 131072, 262144, 524288, 1048576]) {
    const n = ctxClamp(v, 1048576);
    assert.ok(onGrid(n), `${v} -> ${n} is not on the slider's step`);
    assert.ok(n >= CTX_MIN && n <= 1048576, `${v} -> ${n} is outside 2048..1048576`);
  }
  assert.equal(ctxClamp(5000, 32768), 5120);
  assert.equal(ctxClamp(4600, 32768), 4096);
});

test('a stated length that is not a step keeps the slider usable', () => {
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
  // opened under a model that states less, the same profile shows the smaller limit instead of a number that would be cut
  const smaller = ctxMax({ ctx_train: 32768 });
  assert.equal(ctxClamp(loaded.context, smaller), 32768);
  // an old record written when the ceiling was 32768 is not cut down by a model that states nothing
  const old = JSON.parse(JSON.stringify({ context: 262144 }));
  assert.equal(ctxClamp(old.context, ctxMax({ ctx_train: 0 })), 262144);
  // a profile saved with a value between two steps opens on a step
  assert.equal(ctxClamp(JSON.parse(JSON.stringify({ context: 5000 })).context, 32768), 5120);
});

test('issue #279 review: an explicit length that is not a slider step is kept exactly', () => {
  // The field is where an exact length is written (100000 from another tool, a length a model was trained for); the
  // slider's steps are the slider's own, so nothing rewrites a number nobody moved into a step.
  const max = ctxMax({ ctx_train: 1048576 });
  for (const v of [100000, 100352, 262144, 100001, '100000', 4096]) {
    assert.equal(ctxExact(v, max), Number(v), `${v} is kept as it is`);
    assert.equal(ctxCommitExact(String(v), max, 8192), Number(v), `${v} survives leaving the field`);
  }
  // it is still bounded by what the model states and by the smallest context the engines offer
  assert.equal(ctxExact(2097152, max), 1048576, 'past the stated length the ceiling is the stated length');
  assert.equal(ctxExact(0, max), CTX_MIN);
  assert.equal(ctxExact(-4096, max), CTX_MIN);
  assert.equal(ctxCommitExact('256', max, 8192), CTX_MIN);
  // text that is not a number leaves the value it had, as the stepped commit does
  for (const text of ['', '   ', 'abc', '8192abc', NaN, Infinity, null, undefined]) {
    assert.equal(ctxExact(text, max), null, `${JSON.stringify(text)}`);
    assert.equal(ctxCommitExact(text, max, 100000), 100000, `${JSON.stringify(text)} keeps the exact value it had`);
  }
  // groups of digits are one number here too
  assert.equal(ctxCommitExact(' 100,000 ', max, 8192), 100000);
  // an unknown length is still bounded by Plinth's own launch-file rule, never by a number it made up
  assert.equal(ctxExact(100000, ctxMax({ ctx_train: 0 })), 100000);
  assert.equal(ctxExact(8388608, ctxMax({ ctx_train: 0 })), CTX_MAX_FILE);
  // the slider itself keeps its grid: a drag is a move on the steps
  assert.equal(ctxClamp(5000, 32768), 5120);
});

test('Basalt\'s Low video memory default of 1,024 is reachable through the same rules (#362)', () => {
  // The adapter writes 1,024 for that preset (`control::context_for`), so the page's floor there is 1,024, not 2,048:
  // the value a start writes must be one the control can hold. The default floor and every old answer are unchanged.
  assert.equal(ctxClamp(1024, 1048576, 1024), 1024);
  assert.equal(ctxClamp(1600, 1048576, 1024), 2048, 'the steps start at 1,024 when that is the floor');
  assert.equal(ctxExact(1024, 1048576, 1024), 1024);
  assert.equal(ctxCommit('1024', 1048576, 8192, 1024), 1024);
  assert.equal(ctxCommitExact('1024', 1048576, 8192, 1024), 1024);
  assert.equal(ctxCommit('', 1048576, 1024, 1024), 1024);
  // the floor never raises the ceiling, and the default floor still starts at 2,048
  assert.equal(ctxClamp(4096, 2048, 1024), 2048);
  assert.equal(ctxClamp(1024, 1048576), 2048);
  assert.equal(ctxExact(1024, 1048576), 2048);
});
