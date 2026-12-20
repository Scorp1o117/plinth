// No WebView, real credentials, profile, network or provider calls.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { test } from 'node:test';

const source = path => readFileSync(new URL('../ui/' + path, import.meta.url), 'utf8');
// Load the actual bridge and controller with their relative ESM imports.
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.document = { addEventListener() {}, querySelectorAll: () => [], documentElement: { lang: 'en' } };
const ipc = [];
window.__TAURI__ = { core: { invoke: async (command, args) => { ipc.push([command, args]); } } };
const dir = mkdtempSync(join(tmpdir(), 'plinth-byok-'));
mkdirSync(join(dir, 'screens'));
writeFileSync(join(dir, 'package.json'), '{"type":"module"}');
for (const file of ['screens/byok.js', 'api.js', 'util.js', 'i18n.js', 'routes.js', 'motion.js']) {
  writeFileSync(join(dir, file), source('js/' + file));
}
const { byokActions } = await import(pathToFileURL(join(dir, 'screens/byok.js')));
const { api: bridge } = await import(pathToFileURL(join(dir, 'api.js')));
rmSync(dir, { recursive: true });
const fake = 'synthetic-530-test-only';
const saved = { baseUrl: 'https://service.invalid/v1', model: 'a/b', keyRef: 'opaque' };

function setup(profile, approve = false) {
  const nodes = Object.fromEntries(['base', 'model', 'key', 'remove', 'save', 'status'].map(id =>
    ['#byok-' + id, { value: '', focus() {} }]));
  const fields = Object.values(nodes).slice(0, 3);
  const dlg = { dataset: {}, querySelectorAll: s => s === 'input' ? fields : Object.values(nodes) };
  const $ = id => id === '#dlg-byok' ? dlg : nodes[id];
  const calls = [], notices = [];
  const api = {
    byok: async () => { calls.push('get'); return profile; },
    saveByok: async req => { calls.push('save'); assert.equal(req.apiKey, fake); },
    deleteByok: async ref => { calls.push('delete'); assert.equal(ref, saved.keyRef); },
  };
  const actions = byokActions({
    $, api, t: k => k, openDlg: d => { d.open = true; },
    closeDlg: d => { d.open = false; d.onclose(); },
    confirmDialog: async () => approve, toast: m => notices.push(m),
  });
  return { $, api, calls, notices, actions, dlg, nodes };
}

test('the editor is opt-in and the credential input is masked', async () => {
  assert.match(source('index.html'), /id="byok-key" type="password" autocomplete="new-password"/);
  const f = setup(null);
  assert.deepEqual(f.calls, []);
  await f.actions['byok-open']();
  assert.deepEqual(f.calls, ['get']);
  assert.equal(f.$('#byok-remove').hidden, true);
  await f.actions['byok-save']();
  assert.deepEqual(f.calls, ['get']);
  f.$('#byok-key').value = fake;
  await f.actions['byok-save']();
  assert.deepEqual(f.calls, ['get', 'save']);
  assert.equal(f.dlg.open, false);
  assert.ok(!JSON.stringify(f.nodes).includes(fake));
});

test('replacement requires a fresh key and submits the original reference exactly once', async () => {
  const f = setup(saved);
  await f.actions['byok-open']();
  assert.equal(f.$('#byok-key').value, '');
  assert.equal(f.$('#byok-base').value, saved.baseUrl);
  f.$('#byok-model').value = 'new';
  f.$('#byok-key').value = fake;
  const gate = Promise.withResolvers();
  let request;
  f.api.saveByok = req => { f.calls.push('save'); request = req; return gate.promise; };
  const pending = f.actions['byok-save']();
  assert.equal(f.$('#byok-key').value, '');
  assert.deepEqual(request, { baseUrl: saved.baseUrl, model: 'new', previousRef: 'opaque', apiKey: fake });
  await f.actions['byok-save']();
  assert.deepEqual(f.calls, ['get', 'save']);
  gate.reject({ raw: 'untrusted ' + fake });
  await pending;
  assert.equal(f.$('#byok-status').textContent, 'byok.failed');
  assert.equal(f.$('#byok-save').disabled, true);
  assert.ok(!JSON.stringify([f.nodes, f.notices]).includes(fake));
});

test('delete requires confirmation and passes only the reference', async () => {
  for (const approved of [false, true]) {
    const f = setup(saved, approved);
    await f.actions['byok-open']();
    await f.actions['byok-remove']();
    assert.deepEqual(f.calls, approved ? ['get', 'delete'] : ['get']);
    assert.equal(f.dlg.open, !approved);
  }
});

test('dismissal erases drafts and unavailable credentials never fall back to settings', async () => {
  const f = setup(saved);
  await f.actions['byok-open']();
  f.$('#byok-key').value = fake;
  f.dlg.open = false;
  f.dlg.onclose();
  assert.equal(f.$('#byok-key').value, '');
  f.api.byok = async () => { throw { raw: 'byok_unavailable' }; };
  await f.actions['byok-open']();
  assert.equal(f.$('#byok-status').textContent, 'byok.unavailable');
  await f.actions['byok-save']();
  assert.deepEqual(f.calls, ['get']);
});

test('the real bridge sends the four credential commands with the agreed payloads', async () => {
  assert.deepEqual(ipc, []);
  const req = { baseUrl: saved.baseUrl, model: saved.model, apiKey: fake, previousRef: null };
  await bridge.byok();
  await bridge.checkByokTarget(saved.keyRef);
  await bridge.saveByok(req);
  await bridge.deleteByok(saved.keyRef);
  assert.deepEqual(ipc, [
    ['byok_get', {}],
    ['byok_check_target', { req: { keyRef: saved.keyRef } }],
    ['byok_save', { req }],
    ['byok_delete', { req: { keyRef: saved.keyRef } }],
  ]);
});

test('oversize rejection clears the key but permits retry with the original reference', async () => {
  const f = setup(saved);
  await f.actions['byok-open']();
  f.api.saveByok = async () => { throw { raw: 'byok_too_large' }; };
  f.$('#byok-key').value = fake;
  await f.actions['byok-save']();
  assert.equal(f.$('#byok-status').textContent, 'byok.too_large');
  assert.equal(f.$('#byok-key').value, '');
  assert.equal(f.$('#byok-model').value, saved.model);
  assert.equal(f.$('#byok-save').disabled, false);
  assert.deepEqual(f.notices, []);
  f.api.saveByok = async req => { assert.equal(req.previousRef, saved.keyRef); };
  f.$('#byok-key').value = fake;
  await f.actions['byok-save']();
  assert.deepEqual(f.notices, ['common.saved']);
});

test('failed deletion requires a fresh read and does not claim success', async () => {
  const f = setup(saved, true);
  f.api.deleteByok = async () => { throw { raw: fake }; };
  await f.actions['byok-open']();
  await f.actions['byok-remove']();
  assert.equal(f.dlg.open, true);
  assert.equal(f.$('#byok-status').textContent, 'byok.failed');
  assert.equal(f.$('#byok-remove').hidden, true);
  assert.deepEqual(f.notices, []);
  assert.ok(!JSON.stringify(f.nodes).includes(fake));
  f.dlg.open = false;
  f.dlg.onclose();
  await f.actions['byok-open']();
  assert.equal(f.$('#byok-remove').hidden, false);
  assert.equal(f.$('#byok-base').value, saved.baseUrl);
});

test('an old save cannot clear or close a reopened editor', async () => {
  const f = setup(saved);
  const gate = Promise.withResolvers();
  f.api.saveByok = () => gate.promise;
  await f.actions['byok-open']();
  f.$('#byok-key').value = fake;
  const pending = f.actions['byok-save']();
  f.dlg.open = false;
  f.dlg.onclose();
  await f.actions['byok-open']();
  f.$('#byok-model').value = 'next';
  gate.resolve();
  await pending;
  assert.equal(f.dlg.open, true);
  assert.equal(f.$('#byok-model').value, 'next');
  assert.deepEqual(f.notices, []);
});

for (const [baseUrl, raw, message] of [
  ['https:example.invalid/path://v1', 'byok_url_prefix', 'byok.url_prefix'],
  ['https://service.invalid/team/%2E./v1', 'byok_dot_segment', 'byok.dot_segment'],
  ['https://service.invalid/v1\ufeff', 'byok_url_chars', 'byok.url_chars'],
]) test('legacy profile repair and confirmed removal for ' + raw, async () => {
  const legacy = { ...saved, baseUrl };
  for (const approved of [false, true]) {
    const f = setup(legacy, approved);
    await f.actions['byok-open']();
    assert.equal(f.$('#byok-base').value, legacy.baseUrl);
    f.$('#byok-key').value = fake;
    f.api.saveByok = async req => {
      assert.equal(req.baseUrl, legacy.baseUrl);
      assert.equal(req.previousRef, saved.keyRef);
      throw { raw };
    };
    await f.actions['byok-save']();
    assert.equal(f.$('#byok-status').textContent, message);
    assert.equal(f.$('#byok-key').value, '');
    assert.equal(f.$('#byok-base').disabled, false);
    assert.equal(f.$('#byok-remove').hidden, false);
    assert.ok(!JSON.stringify([f.nodes, f.notices]).includes(fake));
    await f.actions['byok-remove']();
    assert.deepEqual(f.calls, approved ? ['get', 'delete'] : ['get']);
    if (!approved) {
      f.$('#byok-base').value = saved.baseUrl;
      f.$('#byok-key').value = fake;
      f.api.saveByok = async req => {
        assert.equal(req.baseUrl, saved.baseUrl);
        assert.equal(req.previousRef, saved.keyRef);
      };
      await f.actions['byok-save']();
      assert.deepEqual(f.notices, ['common.saved']);
    }
  }
});
