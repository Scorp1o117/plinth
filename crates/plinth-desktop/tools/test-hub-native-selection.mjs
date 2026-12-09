import assert from 'node:assert/strict';
import { test } from 'node:test';

test('a saved native variant uses its own revision and engine even with a different live card', async () => {
  const calls = [];
  globalThis.document = { addEventListener() {} };
  globalThis.window = { addEventListener() {}, __TAURI__: { core: { invoke: async (cmd, args) => { calls.push([cmd, args.req]); } } } };
  const { S, selectedCard, librarySelection, setCurrent } = await import('../ui/js/store.js');
  const { api } = await import('../ui/js/api.js');
  const repo = 'test/mixed';
  const file = 'selected path/twin.strata';
  const selected = { repo, file, engine: 'strata', revision: 'a'.repeat(40) };
  const wrong = { repo, files: [{ name: file }], revision: 'b'.repeat(40), engine: 'strata' };
  S.cards.set(repo, { repo, name: 'Mixed', engines: ['llama_cpp'], files: [{ name: 'model.gguf' }, { name: file, revision: wrong.revision }] });
  S.library = [wrong];
  assert.equal(librarySelection(selected), undefined);
  assert.deepEqual(selectedCard(selected).engines, ['strata']);
  assert.equal(selectedCard(selected).files[0].name, file);
  const right = { ...wrong, revision: selected.revision };
  S.library.push(right);
  assert.equal(librarySelection(selected), right);

  await setCurrent(selected);
  await api.plan(repo, file, selected.engine, 'fixture', selected.revision);
  await api.start(repo, file, selected.engine, null, null, selected.revision);
  assert.deepEqual(calls, [
    ['settings_set', { patch: { current_model: selected } }],
    ['prepare_plan', { ...selected, library_root: 'fixture' }],
    ['instance_start', { ...selected, preset: null, profile: null }],
  ]);
});
