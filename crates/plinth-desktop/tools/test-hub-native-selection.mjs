import assert from 'node:assert/strict';
import { test } from 'node:test';

test('a saved native variant uses its own revision and engine even with a different live card', async () => {
  const calls = [];
  globalThis.document = { addEventListener() {} };
  // The real bridge has both directions: screens/settings.js registers `listen('library://move')` at import time
  // (Settings > Storage, #129), so the stub needs the event bridge beside `invoke` or importing the UI throws.
  globalThis.window = {
    addEventListener() {},
    __TAURI__: {
      core: { invoke: async (cmd, args) => { calls.push([cmd, args.req]); } },
      event: { listen: async () => () => {} },
    },
  };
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

test('choosing a GGUF from a pinned card keeps the commit for its download and launch', async () => {
  const calls = [];
  // The Tauri bridge captured this window during the first test. Only the toast needs DOM stubs here.
  window.__TAURI__.core.invoke = async (cmd, args) => { calls.push([cmd, args.req]); };
  window.matchMedia = () => ({ matches: true });
  document.createElement = () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {} });
  document.querySelector = () => ({ append() {}, children: [] });
  globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
  const { S, selectedCard, librarySelection } = await import('../ui/js/store.js');
  const { pick } = await import('../ui/js/screens/models.js');
  const { actions: assets } = await import('../ui/js/screens/assets.js');
  const { api } = await import('../ui/js/api.js');
  const repo = 'test/mixed';
  const file = 'folder/weights.gguf';
  const revision = 'a'.repeat(40);
  S.cards.set(repo, {
    repo, name: 'Mixed', selected_file: file, recommended: 0, engines: ['strata', 'llama_cpp'], engine_default: 'strata',
    files: [{ name: 'twin.strata', native_engine: 'strata' }, { name: file, revision, verdict: { level: 'smooth', engine: 'llama_cpp' } }],
  });
  S.library = [{ repo, files: [{ name: file }] }];
  assert.equal(await pick(repo, null, null), true);
  const selected = { repo, file, engine: 'llama_cpp', revision };
  assert.deepEqual(S.current, selected);
  assert.equal(librarySelection(selected), undefined);
  assert.equal(selectedCard(selected).files[0].native_engine, undefined);
  await api.plan(repo, file, selected.engine, 'fixture', S.current.revision);
  const id = `${repo}@${revision}`;
  S.library = [{ id, repo, files: [{ name: file }], revision }];
  assert.equal(librarySelection(selected).revision, revision);
  assert.equal(librarySelection({ repo, file }), undefined);
  // Reopen the downloaded row without a live card or saved current selection.
  S.cards.clear();
  S.current = null;
  globalThis.location = { hash: '' };
  await assets['asset-use']({ dataset: { id } });
  assert.deepEqual(S.current, selected);
  assert.equal(location.hash, '#/workspace');
  await api.start(repo, file, selected.engine, null, null, S.current.revision);
  assert.deepEqual(calls, [
    ['settings_set', { patch: { current_model: selected } }],
    ['prepare_plan', { ...selected, library_root: 'fixture' }],
    // Issue #163: the chosen file of a row is remembered before it becomes the current model.
    ['settings_set', { patch: { library_files: { [id]: file } } }],
    ['settings_set', { patch: { current_model: selected } }],
    ['instance_start', { ...selected, preset: null, profile: null }],
  ]);
});
