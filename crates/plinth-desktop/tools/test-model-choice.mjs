// Issue #163, the rules without a window: which file of a multi-file library entry "use" offers, how the recommended
// one is picked, and what a speculative-decoding choice means for llama.cpp and PolyStrata.
//
// ui/js/modelfiles.js and ui/js/drafting.js are loaded from a temp copy (their relative imports intact), the way
// tools/test-tuning-revision.mjs loads the real modules. No webview, no backend: the store and api are stubs.
//
// Run: node --test tools/test-model-choice.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const js = path.join(here, '..', 'ui', 'js');

globalThis.window = globalThis;
globalThis.addEventListener = () => {};
globalThis.matchMedia = () => ({ matches: false });
globalThis.document = { addEventListener() {}, querySelector: () => null, querySelectorAll: () => [] };
globalThis.window.__TAURI__ = { core: { invoke: async () => ({}) }, event: { listen: async () => () => {} } };

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-model-choice-'));
for (const f of ['modelidentity.js', 'modelfiles.js', 'drafting.js', 'i18n.js', 'api.js', 'store.js', 'util.js', 'motion.js', 'routes.js']) {
  writeFileSync(path.join(dir, f), readFileSync(path.join(js, f), 'utf8'));
}
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (n) => new URL(`file:///${path.join(dir, n).replace(/\\/g, '/')}`);
const F = await import(file('modelfiles.js'));
const D = await import(file('drafting.js'));

const entry = (files, extra = {}) => ({ id: 'local/Qwen4@main', repo: 'local/Qwen4', files, ...extra });
const f = (name, size_gb, kind = 'model') => ({ name, size_gb, kind });

const hw = (vram_gb, total_gb) => ({ gpus: [{ vram_gb }], ram: { total_gb } });

test('the weight files of an entry are its models, not the projector, a pack companion or an MTP draft', () => {
  const l = entry([f('mmproj-F16.gguf', 0.6, 'mmproj'), f('a-Q4_K_M.gguf', 5), f('MTP/a-MTP-Q8_0.gguf', 1.2, 'draft'), f('a-Q8_0.gguf', 9)]);
  assert.deepEqual(F.weightFiles(l).map((x) => x.name), ['a-Q4_K_M.gguf', 'a-Q8_0.gguf']);
  assert.equal(F.defaultFile(l).name, 'a-Q4_K_M.gguf', 'the first weight file is what the button always took');
  // a folder that holds only companions still hands its first file back, so the plan can say what is missing
  assert.equal(F.defaultFile(entry([f('Vision.strata', 0.4, 'sidecar')])).name, 'Vision.strata');
});

test('the recommendation is the best quantization that fits, else the smallest file', () => {
  const big = entry([f('m-Q4_K_M.gguf', 5), f('m-Q8_0.gguf', 9), f('m-F16.gguf', 17)]);
  assert.equal(F.recommendFile(big, hw(16, 0)).name, 'm-Q8_0.gguf', 'Q8 fits 16 GB of video memory, F16 does not');
  assert.equal(F.recommendFile(big, hw(8, 0)).name, 'm-Q4_K_M.gguf', 'only Q4 fits 8 GB');
  assert.equal(F.recommendFile(big, hw(2, 0)).name, 'm-Q4_K_M.gguf', 'nothing fits: the smallest file');
  assert.equal(F.recommendFile(big, hw(16, 32)).name, 'm-F16.gguf', 'with RAM to spare the best quantization is the one that fits');
  assert.equal(F.recommendFile(big, null).name, 'm-F16.gguf', 'unknown hardware takes the best quantization it can');
  // the K-quant is a little better than the plain one of the same width; the smaller file wins a tie
  assert.ok(F.quantRank('Q4_K_M') > F.quantRank('Q4_0'));
  assert.ok(F.quantRank('BF16') > F.quantRank('Q8_0'));
  assert.equal(F.quantRank(''), 0);
});

test('the chooser marks the recommended file, the one used last time and the old default', () => {
  const l = entry([f('m-Q4_K_M.gguf', 5), f('m-Q8_0.gguf', 9)]);
  const settings = { model_files: { 'local/Qwen4@main': 'm-Q4_K_M.gguf' } };
  const rows = F.fileChoices(l, hw(16, 32), settings);
  assert.deepEqual(rows.map((r) => [r.name, r.recommended, r.remembered, r.fallback]), [
    ['m-Q4_K_M.gguf', false, true, true],
    ['m-Q8_0.gguf', true, false, false],
  ]);
  assert.equal(F.firstChoice(l, hw(16, 32), settings), 'm-Q4_K_M.gguf', 'the remembered file is where the chooser starts');
  assert.equal(F.firstChoice(l, hw(16, 32), {}), 'm-Q8_0.gguf', 'without a memory it starts on the recommendation');
  // a remembered name that is no longer there is ignored, never a phantom selection
  assert.equal(F.rememberedFile(l, { model_files: { 'local/Qwen4@main': 'gone.gguf' } }), null);
});

test('the MTP draft files of a model come from its entry and from files the listing marks draft', () => {
  const library = [
    { repo: 'local/Qwen4', mtp_draft: 'MTP/draft.gguf', mtp_draft_id: 'local/Qwen4/imported/MTP/draft.gguf', mtp_draft_size_gb: 1.2 },
    { repo: 'local/Qwen4', revision: 'a'.repeat(40), files: [{ name: 'other.gguf', kind: 'draft', id: 'local/Qwen4/x/other.gguf', size_gb: 0.9 }] },
    { repo: 'local/Other', mtp_draft: 'MTP/d.gguf', mtp_draft_id: 'local/Other/imported/MTP/d.gguf' },
  ];
  assert.deepEqual(D.draftFiles(library, 'local/Qwen4', undefined).map((x) => x.id), ['local/Qwen4/imported/MTP/draft.gguf']);
  assert.deepEqual(D.draftFiles(library, 'local/Qwen4', 'a'.repeat(40)).map((x) => x.id), ['local/Qwen4/x/other.gguf']);
  assert.deepEqual(D.draftFiles(library, 'local/Other', undefined).map((x) => x.name), ['MTP/d.gguf']);
  assert.deepEqual(D.draftFiles(library, 'local/None', undefined), []);
});

test('a drafting choice says what it will do for each engine', () => {
  assert.equal(D.draftState('llama_cpp', '', '', { model_mtp: true, mtp_layers: 1 }).key, 'drafting.llama_auto_mtp');
  assert.equal(D.draftState('llama_cpp', '', '', { model_mtp: false }).key, 'drafting.llama_auto_none');
  assert.equal(D.draftState('llama_cpp', '', '', null).key, 'drafting.llama_reading');
  assert.equal(D.draftState('llama_cpp', '', '', undefined).key, 'drafting.llama_after_download');
  assert.equal(D.draftState('llama_cpp', 'off', '', { model_mtp: true }).key, 'drafting.llama_off');
  assert.equal(D.draftState('llama_cpp', 'mtp', '', { model_mtp: false }).key, 'drafting.llama_mtp');
  assert.equal(D.draftState('llama_cpp', '', 'local/Qwen4/imported/MTP/draft.gguf', { model_mtp: true }).key, 'drafting.llama_file');
  assert.equal(D.draftState('polystrata', '', '', undefined).key, 'drafting.poly_auto');
  assert.equal(D.draftState('polystrata', 'off', '', undefined).key, 'drafting.poly_off');
  assert.equal(D.draftState('strata', '', '', undefined).key, 'drafting.unsupported');
});

test('the choice is written into the presets of its own model file, and nothing else changes', () => {
  const before = { presets: { 'o/r': { 'a.gguf': { ctx: 8192 }, 'b.gguf': { ctx: 4096 } } } };
  const after = D.withDraftChoice(before.presets, 'o/r', 'a.gguf', { drafting: 'mtp', draft_file: 'o/r/main/MTP/d.gguf' });
  assert.deepEqual(after['o/r']['a.gguf'], { ctx: 8192, drafting: 'mtp', draft_file: 'o/r/main/MTP/d.gguf' });
  assert.deepEqual(after['o/r']['b.gguf'], { ctx: 4096 }, 'another file of the same model is untouched');
  assert.deepEqual(D.savedDrafting({ presets: after }, 'o/r', 'a.gguf'), { drafting: 'mtp', draft_file: 'o/r/main/MTP/d.gguf' });
  assert.deepEqual(D.savedDrafting({}, 'o/r', 'a.gguf'), { drafting: '', draft_file: '' });
});
