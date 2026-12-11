// A refresh part with no job must be skipped with a warning, never thrown (issue #83).
//
// Removing a model asked refresh(['library', 'settings', 'current']) after the removal had already succeeded.
// `current` is not a job in store.js (the settings job reads `current_model` back into S.current), so the call
// threw a TypeError, the removal dialog treated it as a removal failure, reopened with the error, and the
// library list was never refreshed. refresh() now skips the unknown part and still runs the rest.
//
// The real store.js runs in Node (the same way test-hub-native-selection.mjs loads it): window.__TAURI__ is
// captured before the import, and the API calls behind the jobs are answered by the stub.
// Run: node --test tools/test-refresh-jobs.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');

const calls = [];
globalThis.window = {
  addEventListener() {},
  __TAURI__: {
    core: {
      invoke: async (cmd, args) => {
        calls.push([cmd, args.req]);
        if (cmd === 'library_list') return [{ id: 'lib-1', repo: 'o/r', files: [] }];
        if (cmd === 'settings_get') return { current_model: { repo: 'o/r', file: 'm.gguf', engine: 'llama_cpp' } };
        return {};
      },
    },
  },
};
globalThis.document = { addEventListener() {} };

const { S, refresh } = await import('../ui/js/store.js');
void S;

test('an unknown refresh part is skipped with a warning and the known parts still run', async () => {
  // the exact call the removal dialog made (issue #83)
  const warnings = [];
  const orig = console.warn;
  console.warn = (m) => warnings.push(String(m));
  try {
    await refresh(['library', 'settings', 'current']);
  } finally {
    console.warn = orig;
  }
  // both real jobs ran, in the order asked
  assert.deepEqual(calls.map(([c]) => c), ['library_list', 'settings_get']);
  // the warning names the part that was skipped
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /current/);
  // the settings job covered `current` on its own: S.current came back from the backend
  assert.deepEqual(S.current, { repo: 'o/r', file: 'm.gguf', engine: 'llama_cpp' });
  assert.equal(S.library.length, 1);
});

test('a refresh of only unknown parts resolves without touching the API', async () => {
  calls.length = 0;
  const warnings = [];
  const orig = console.warn;
  console.warn = (m) => warnings.push(String(m));
  try {
    await refresh(['bogus']);
  } finally {
    console.warn = orig;
  }
  assert.deepEqual(calls, []);
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /bogus/);
});

test('the catalogs the warning-free path needs are unchanged', () => {
  // guard against the store module having been replaced wholesale: the jobs table still exists in the source
  const src = readFileSync(path.join(ui, 'js/store.js'), 'utf8');
  // #138 made the library job read on its own (readLibrary owns S.libraryIndexing, so the first screen does
  // not wait for a large library); it is still a job of the table, just not an `async () =>` arrow any more.
  assert.match(src, /library: \(\) => readLibrary\(\)/);
  assert.match(src, /settings: async/);
});
