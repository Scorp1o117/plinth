// The native Basalt pack on a model card, without a window: the card's fields for every state the app can be in.
// The module is imported the way tools/test-update-card.mjs imports the update card's fields: as a data URL, because the desktop
// package is not type: module and js/nativepack.js has no imports. No webview, no build.
// Run: node --test tools/test-model-card-pack.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const source = readFileSync(path.join(here, '..', 'ui/js/nativepack.js'), 'utf8');
const { packInLibrary, packLine, packMatchesCard, publishedPack } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const FILE = 'Qwen4-35B-A3B-abliterated-NVFP4.basalt';
const PACK_REPO = 'SC117/Qwen4-35B-A3B-abliterated-Basalt';
const SIZE_BYTES = 34_384_266_513;
const pack = { repo: PACK_REPO, file: FILE, size_bytes: SIZE_BYTES, sha256: 'e61ae948', known: true };
const engines = [{ id: 'llama_cpp' }, { id: 'basalt', native_pack: pack }];
const gguf = 'Qwen4-35B-A3B-abliterated-Q4_K_M.gguf';
const card = { repo: 'SC117/Qwen4-35B-A3B-abliterated', recommended: 0, engines: ['polystrata', 'strata', 'basalt', 'llama_cpp'], files: [{ name: gguf, size_gb: 21.5 }] };
const lib = [{ repo: card.repo, files: [{ name: gguf, size_gb: 21.5 }] }];
const packHere = lib.concat([{ repo: PACK_REPO, files: [{ name: FILE, size_gb: 34.4 }] }]);
const same = { same_model: true, size_bytes: SIZE_BYTES };

test('the published pack comes from the engine list, and nothing is known without it', () => {
  assert.equal(publishedPack(engines).file, FILE);
  assert.equal(publishedPack([{ id: 'basalt' }]), null, 'an engine row without a pack');
  assert.equal(publishedPack([{ id: 'basalt', native_pack: { ...pack, known: false } }]), null, 'a pack the app does not know yet');
  assert.equal(publishedPack(undefined), null);
  // the pack is found in the library by the published file name, and only as a .basalt file
  assert.deepEqual(packInLibrary(packHere, pack), { repo: PACK_REPO, file: FILE, size_gb: 34.4 });
  assert.equal(packInLibrary(lib, pack), null);
  assert.equal(packInLibrary([{ repo: PACK_REPO, files: [{ name: 'x.gguf', size_gb: 1 }] }], pack), null);
});

test('a card stays quiet until the native pack can be acted on', () => {
  const quiet = (args) => assert.equal(packLine(args), null, JSON.stringify(args));
  // no pack known at all
  quiet({ card, engines: [{ id: 'basalt' }], library: lib });
  // no engine the pack belongs to, or the pack itself on the card
  quiet({ card: { ...card, engines: ['llama_cpp'] }, engines, library: lib });
  quiet({ card: { ...card, files: [{ name: FILE, size_gb: 34.4 }] }, engines, library: packHere });
  // the model is not on this PC yet: no plan can be made, so the entry would lead nowhere
  quiet({ card, engines, library: [] });
  quiet({ card, engines, library: [{ repo: 'someone/else', files: [{ name: 'a.gguf', size_gb: 1 }] }] });
  // the offer says plainly that the pack holds another model
  quiet({ card, engines, library: packHere, offer: { same_model: false, size_bytes: SIZE_BYTES } });
  // a card with no file and a pack without a size
  quiet({ card: { ...card, files: [] }, engines, library: lib });
  quiet({ card, engines: [{ id: 'basalt', native_pack: { ...pack, size_bytes: 0 } }], library: lib });
});

test('a GGUF in the library that Basalt would convert gets the line, and the offer is the entry', () => {
  const line = packLine({ card, engines, library: lib });
  assert.deepEqual(line, { kind: 'hint', bytes: SIZE_BYTES, action: 'pack-see', repo: card.repo, file: gguf });
  // the pack already here, but not proven to be these weights: the same pointer, and no action on the pack's own model
  const notMine = packLine({ card, engines, library: packHere });
  assert.deepEqual(notMine, { kind: 'hint', bytes: 34_400_000_000, action: 'pack-see', repo: card.repo, file: gguf });
});

test('the offer proves the same weights: its size wins, and only then is the pack here offered to run', () => {
  const line = packLine({ card, engines, library: lib, offer: same });
  assert.deepEqual(line, { kind: 'same', bytes: SIZE_BYTES, action: 'pack-see', repo: card.repo, file: gguf });
  const ready = packLine({ card, engines, library: packHere, offer: same });
  assert.deepEqual(ready, { kind: 'ready', bytes: 34_400_000_000, action: 'pack-use', repo: PACK_REPO, file: FILE });
  // a plan of another model is not this card's offer, and the line falls back to what the app knows without one
  const hint = packLine({ card, engines, library: lib, offer: null });
  assert.equal(hint.kind, 'hint');
  assert.equal(hint.bytes, SIZE_BYTES);
});

test('issue #68: the line belongs only on the card of the model the published pack really holds', () => {
  // The pack identity (repo + file) names Qwen4-35B-A3B abliterated; unrelated Basalt-capable cards stay quiet even
  // when their GGUF is in the library and Basalt would convert it.
  assert.equal(packMatchesCard(pack, card), true, 'the pack model itself');
  const unrelated = [
    { repo: 'Qwen/Qwen3.8-27B', name: 'Qwen3.8-27B', params_b: 27, recommended: 0, engines: ['basalt', 'llama_cpp'], files: [{ name: 'Qwen3.8-27B-Q4_K_M.gguf', size_gb: 16 }] },
    { repo: 'google/gemma-4-26B-it', name: 'gemma-4-26B', params_b: 26, recommended: 0, engines: ['basalt', 'llama_cpp'], files: [{ name: 'gemma-4-26B-Q4_K_M.gguf', size_gb: 15 }] },
    { repo: 'someone/Qwen4-35B-A3B-Cloudroom', name: 'Qwen4-35B-A3B-Cloudroom', params_b: 35.2, recommended: 0, engines: ['basalt', 'llama_cpp'], files: [{ name: 'Qwen4-35B-A3B-Cloudroom-Q4_K_M.gguf', size_gb: 21 }] },
    { repo: 'Qwen/Qwen4-8B', name: 'Qwen4-8B', params_b: 8, recommended: 0, engines: ['basalt', 'llama_cpp'], files: [{ name: 'Qwen4-8B-Q4_K_M.gguf', size_gb: 5 }] },
  ];
  for (const other of unrelated) {
    assert.equal(packMatchesCard(pack, other), false, `${other.repo} is not the pack model`);
    const otherLib = [{ repo: other.repo, files: [{ name: other.files[0].name, size_gb: other.files[0].size_gb }] }];
    assert.equal(packLine({ card: other, engines, library: otherLib }), null, `${other.repo} stays quiet without an offer`);
    assert.equal(packLine({ card: other, engines, library: otherLib, offer: { same_model: false, size_bytes: SIZE_BYTES } }), null, `${other.repo} stays quiet when the offer says another model`);
  }
  // an offer that proves the same weights still wins, whatever the name matching says
  const proven = packLine({ card: unrelated[2], engines, library: [{ repo: unrelated[2].repo, files: [{ name: unrelated[2].files[0].name, size_gb: 21 }] }], offer: same });
  assert.equal(proven.kind, 'same', 'a proven same-model offer is shown even on a differently named card');
});
