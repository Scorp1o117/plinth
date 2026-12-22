// Issue #84: the downloaded list's row label. A row used to be named by its quantization only
// (`UD-Q4_K_XL`), so two imported models, or two quants of one family, read the same. The builder
// in js/modelidentity.js now puts the model's own name first, the file or folder second, and the
// quantization in a tag. These cases pin that order without a webview (the module is imported as
// a data URL, the way tools/test-model-family.mjs does it).
// Run: node --test tools/test-model-identity.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/modelidentity.js'), 'utf8');
const { fileRoleKey, quantOf, isQuantOnly, modelNameOf, libraryIdentity } =
  await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const row = (folder, file, size_gb, repo, name) => ({
  repo: repo || `local/${folder}`,
  name: name || folder,
  path: `D:/Plinth/models/local/${folder}/imported`,
  size_gb,
  files: [{ name: file, size_gb, kind: 'model' }],
});

const qwenQ4 = row('UD-Q4_K_XL', 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf', 24.7);
const qwenQ5 = row('UD-Q5_K_XL', 'Qwen4-35B-A3B-abliterated-UD-Q5_K_XL-00001-of-00002.gguf', 30.9);
const llama = row('Q4_K_M', 'Llama-3.3-8B-Instruct-Q4_K_M.gguf', 4.9);

test('more than one imported model: each row leads with its model, never with the quantization', () => {
  const qwen = libraryIdentity(qwenQ4);
  const meta = libraryIdentity(llama);
  assert.equal(qwen.name, 'Qwen4-35B-A3B-abliterated');
  assert.equal(meta.name, 'Llama-3.3-8B-Instruct', 'the dotted version keeps its dots');
  assert.notEqual(qwen.name, meta.name);
  for (const id of [qwen, meta]) {
    assert.notEqual(id.name, id.quant, 'the quantization is a tag, not the name');
    assert.notEqual(id.secondary, id.name, 'the file name sits under the model name');
    assert.match(id.secondary, /\.gguf$/);
  }
  assert.equal(qwen.quant, 'UD-Q4_K_XL');
  assert.equal(meta.quant, 'Q4_K_M');
  assert.equal(qwen.sizeGb, 24.7);
});

test('two quants of one family read the same model name and differ by tag, file and size', () => {
  const q4 = libraryIdentity(qwenQ4);
  const q5 = libraryIdentity(qwenQ5);
  assert.equal(q4.name, q5.name, 'both are the same model');
  assert.equal(q4.quant, 'UD-Q4_K_XL');
  assert.equal(q5.quant, 'UD-Q5_K_XL');
  assert.notEqual(q4.secondary, q5.secondary);
  assert.notEqual(q4.sizeGb, q5.sizeGb, 'the size tells two rows apart even when the names collide');
  assert.equal(q4.files[0].quant, 'UD-Q4_K_XL');
  assert.equal(q5.files[0].quant, 'UD-Q5_K_XL');
});

test('a downloaded row leads with the card name and keeps the folder name underneath', () => {
  const id = libraryIdentity({
    repo: 'unsloth/Qwen3.8-27B-GGUF',
    name: 'Qwen3.8-27B-GGUF',
    size_gb: 16.4,
    files: [{ name: 'Qwen3.8-27B-Q4_K_M.gguf', size_gb: 16.4, kind: 'model' }],
  });
  assert.equal(id.name, 'Qwen3.8-27B', 'the same -GGUF trimming the model card does');
  assert.equal(id.secondary, 'Qwen3.8-27B-GGUF');
  assert.equal(id.quant, 'Q4_K_M');
  // a card name the screen already has wins, and the row still keeps the folder as its second line
  const carded = libraryIdentity({
    repo: 'someone/Qwen4-35B-A3B-abliterated-GGUF',
    name: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL',
    files: [{ name: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf' }],
  }, 'Qwen4-35B-A3B-abliterated');
  assert.equal(carded.name, 'Qwen4-35B-A3B-abliterated');
  assert.equal(carded.secondary, 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL');
});

test('a long name stays whole for the title attribute; truncation is the row CSS, not the label', () => {
  const long = `Qwen4-35B-A3B-abliterated-${'very-long-variant-name-'.repeat(7)}UD-Q4_K_XL`;
  const id = libraryIdentity(row('UD-Q4_K_XL', `${long}-00001-of-00002.gguf`, 38.7));
  assert.equal(id.name, long.replace(/-UD-Q4_K_XL$/, ''));
  assert.ok(id.name.length > 120, 'nothing is cut in the builder');
  assert.match(id.secondary, /^Qwen4-35B-A3B-abliterated-very-long/);
  assert.equal(id.quant, 'UD-Q4_K_XL');
});

test('quantization parsing follows the ecosystem spellings, and a quant-only folder is not a model name', () => {
  assert.equal(quantOf('Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf'), 'UD-Q4_K_XL');
  assert.equal(quantOf('model.Q8_0.gguf'), 'Q8_0');
  assert.equal(quantOf('model-bf16.gguf'), 'bf16');
  assert.equal(quantOf('model-MXFP4.gguf'), 'MXFP4');
  assert.equal(quantOf('model-NVFP4.gguf'), 'NVFP4');
  assert.equal(quantOf('Qwen3-8B-Instruct'), '');
  assert.equal(isQuantOnly('UD-Q4_K_XL'), true);
  assert.equal(isQuantOnly('Qwen4-Q4_K_XL'), false);
  assert.equal(modelNameOf('UD-Q4_K_XL'), '');
  assert.equal(modelNameOf('Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf'), 'Qwen4-35B-A3B-abliterated');
  assert.equal(modelNameOf('Qwen3-8B-Instruct-GGUF'), 'Qwen3-8B-Instruct');
  assert.equal(modelNameOf('mmproj-F16.gguf'), 'mmproj');
});

test('a partial entry never throws and still says something', () => {
  for (const input of [{}, { repo: 'local/UD-Q4_K_XL' }, { name: 'Q4_K_M', files: [] }, { files: [{ name: 'Qwen3-8B-Q4_K_M.gguf' }] }]) {
    const id = libraryIdentity(input);
    assert.equal(typeof id.name, 'string');
    assert.equal(typeof id.secondary, 'string');
    assert.equal(typeof id.quant, 'string');
    assert.ok(Array.isArray(id.files));
  }
  assert.equal(libraryIdentity({}).name, '', 'nothing to name is said with an empty string, never a throw');
  assert.equal(libraryIdentity({ repo: 'local/UD-Q4_K_XL' }).name, 'UD-Q4_K_XL', 'the folder is the last resort');
  assert.equal(libraryIdentity({ files: [{ name: 'Qwen3-8B-Q4_K_M.gguf' }] }).name, 'Qwen3-8B');
});

test('only explicit model architectures identify OCR and image generation', () => {
  for (const gguf_arch of ['deepseekocr', ' DeepSeek-OCR ', 'dots_ocr', 'dotsocr', 'paddleocr_vl', 'paddleocr', 'glmocr']) {
    assert.equal(fileRoleKey({ kind: 'model', gguf_arch }), 'assets.file_role_ocr');
  }
  for (const gguf_arch of ['flux', 'sd1', 'sd2', 'sd3', 'SDXL', 'stable-diffusion', 'qwen_image', 'qwen-image', 'qwen_image21']) {
    assert.equal(fileRoleKey({ kind: 'model', gguf_arch }), 'assets.file_role_image');
  }
  for (const gguf_arch of [null, undefined, {}, '', 'future-ocr', 'flux-unknown', 'qwen3vl', 'llada', 'clip']) {
    assert.equal(fileRoleKey({ name: 'OCR-Flux.gguf', gguf_arch }), 'assets.file_role_model');
  }
});

test('shared model architectures do not establish OCR or image generation on their own', () => {
  // Upstream headers: DeepSeek-OCR and Unlimited-SVG (image-to-SVG) both use `deepseek2-ocr`;
  // dots.ocr uses `qwen2`; GLM-OCR uses `glm4`; an image GGUF can carry `lumina2` (also a text family).
  // These remain generic model files rather than being claimed as OCR or image generation.
  for (const gguf_arch of ['deepseek2-ocr', 'qwen2', 'glm4', 'lumina2', 'qwen_image_layered']) {
    assert.equal(fileRoleKey({ name: 'OCR-Flux.gguf', gguf_arch }), 'assets.file_role_model', gguf_arch);
  }
});

test('companion roles take priority over architecture', () => {
  for (const [kind, label] of [['mmproj', 'vision'], ['draft', 'draft'], ['ple', 'ple']]) {
    assert.equal(fileRoleKey({ kind, gguf_arch: 'flux' }), 'assets.file_role_' + label);
  }
});
