// Issue #69: the family mapper in js/modelfamily.js. The mapper is the one place that decides which mark a
// card or a library row shows, from the architecture the app already knows, falling back to the repo and
// name words, and finally to the neutral mark. These cases pin that order (architecture wins, the longest
// prefix wins, a distill keeps its base), every bundled family's own architecture, and the sprite contract:
// every family the mapper can answer has a symbol in ui/modelfamilies/sprite.svg, and the sprite holds
// nothing else. No webview: the module is imported as a data URL, the way test-update-card.mjs does it.
// Run: node --test tools/test-model-family.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/modelfamily.js'), 'utf8');
const { modelFamily, familyIcon, cardFamilyIcon, libraryFamilyIcon, FAMILIES, FAMILY_SOURCE, FALLBACK_FAMILY } =
  await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const fam = (input) => modelFamily(input);

test('the GGUF architecture decides: every family the build knows maps to its own mark', () => {
  const cases = {
    qwen: ['qwen', 'qwen2', 'qwen2moe', 'qwen2vl', 'qwen3', 'qwen35', 'qwen35moe', 'qwen3moe', 'qwen3next', 'qwen3tts', 'qwen3vl', 'qwen3vlmoe', 'qwen4exp'],
    llama: ['llama', 'llama-embed', 'llama4'],
    gemma: ['gemma', 'gemma2', 'gemma3', 'gemma3n', 'gemma4', 'gemma4-assistant', 'gemma-embedding', 'gemma-embedding2'],
    mistral: ['mistral3', 'mistral-large4'],
    deepseek: ['deepseek', 'deepseek2', 'deepseek2-ocr', 'deepseek32', 'deepseek4', 'deepseek41'],
    phi: ['phi2', 'phi3', 'phimoe'],
    granite: ['granite', 'granite_swa', 'granitehybrid', 'granitemoe', 'graniteswitch'],
    'gpt-oss': ['gpt-oss'],
    glm: ['glm4', 'glm4moe', 'glm-dsa', 'glm5-next', 'chatglm'],
    minimax: ['minimax-01', 'minimax-m2', 'minimax-m3'],
    kimi: ['kimi-k3', 'kimi-k31', 'kimi-linear'],
    cohere: ['cohere2', 'cohere2moe', 'command-r'],
    baichuan: ['baichuan'],
    hunyuan: ['hunyuan-dense', 'hunyuan-moe', 'hunyuan_vl', 'hy_v3', 'hy_v4', 'hy_v4_flash'],
    internlm: ['internlm2'],
    yi: ['yi'],
    stepfun: ['step35'],
    spark: ['spark2_5'],
    ai21: ['jamba'],
    nvidia: ['nemotron', 'nemotron_h', 'nemotron_h_moe'],
    xai: ['grok', 'grovemoe'],
    exaone: ['exaone', 'exaone4', 'exaone-moe'],
    arcee: ['arcee'],
    dbrx: ['dbrx'],
    rwkv: ['rwkv6', 'rwkv6qwen2', 'rwkv7', 'arwkv7'],
    jina: ['jina-bert-v2'],
  };
  // kimi-k3 is the Kimi series (Moonshot's line); it maps to kimi, not to the rarely-seen `moonshot` arch name.
  for (const [family, archs] of Object.entries(cases)) {
    for (const arch of archs) assert.equal(fam({ arch }), family, `${arch} -> ${family}`);
  }
  // The longest-prefix cases that a naive first-match would get wrong.
  assert.equal(fam({ arch: 'qwen3vlmoe' }), 'qwen');
  assert.equal(fam({ arch: 'rwkv6qwen2' }), 'rwkv', 'a qwen2-recurrent hybrid is still the RWKV family');
  assert.equal(fam({ arch: 'Qwen3Moe' }), 'qwen', 'case folds');
  assert.equal(fam({ arch: ' qwen35 ' }), 'qwen', 'stray spaces fold');
});

test('an architecture that names no family falls through to the name words, then to the neutral mark', () => {
  assert.equal(fam({ arch: 'exoticarch', repo: 'demo/ExoticArch-8B-GGUF' }), 'unknown');
  assert.equal(fam({ arch: '', repo: 'Qwen/Qwen3-8B-GGUF' }), 'qwen');
  assert.equal(fam({ arch: '(unknown)', repo: 'unsloth/gemma-3-4b-it-GGUF' }), 'gemma');
  assert.equal(fam({}), 'unknown');
  assert.equal(fam(), 'unknown');
  assert.equal(fam({ arch: null, repo: null }), 'unknown');
});

test('the name fallback reads repo and model words, in table order', () => {
  assert.equal(fam({ repo: 'Qwen/Qwen2.5-0.5B-Instruct-GGUF' }), 'qwen');
  assert.equal(fam({ repo: 'bartowski/Llama-3.2-3B-Instruct-GGUF' }), 'llama');
  assert.equal(fam({ repo: 'unsloth/gemma-3-4b-it-GGUF' }), 'gemma');
  assert.equal(fam({ repo: 'bartowski/Mistral-Small-3.2-24B-Instruct-2506-GGUF' }), 'mistral');
  assert.equal(fam({ repo: 'microsoft/Phi-3-mini-4k-instruct-gguf' }), 'phi');
  assert.equal(fam({ repo: 'ibm-granite/granite-4.0-h-micro-GGUF' }), 'granite');
  assert.equal(fam({ repo: 'ggml-org/gpt-oss-20b-GGUF' }), 'gpt-oss');
  assert.equal(fam({ repo: 'zai-org/GLM-4.7-Flash-GGUF' }), 'glm');
  assert.equal(fam({ repo: 'MiniMaxAI/MiniMax-M2.1-GGUF' }), 'minimax');
  assert.equal(fam({ repo: 'moonshotai/Kimi-K2-Instruct-GGUF' }), 'kimi');
  assert.equal(fam({ repo: 'CohereForAI/c4ai-command-r-plus-GGUF' }), 'cohere');
  assert.equal(fam({ repo: 'local/Qwen3 8B' }), 'qwen', 'a local folder name still resolves');
  assert.equal(fam({ name: 'Ornith-1.5-9B' }), 'unknown', 'a fine-tune under its own name gets the neutral mark');
  // A distill keeps the family its name declares first.
  assert.equal(fam({ repo: 'bartowski/DeepSeek-R1-Distill-Qwen-7B-GGUF' }), 'deepseek');
  assert.equal(fam({ repo: 'bartowski/DeepSeek-R1-Distill-Llama-8B-GGUF' }), 'deepseek');
  // Library rows carry no arch: repo, name and file names are all it has.
  assert.equal(
    fam({ repo: 'local/Qwen3-8B', name: 'Qwen3-8B', files: ['Qwen3-8B-Q4_K_M.gguf'] }),
    'qwen',
  );
  assert.equal(fam({ files: ['gemma-3-4b-it-Q4_K_M.gguf'] }), 'gemma');
  assert.equal(fam({ files: ['model.gguf'] }), 'unknown');
});

test('the arch table covers the architectures in the bundled catalog and the pinned llama.cpp list', () => {
  const llamaArchs = JSON.parse(readFileSync(path.join(here, '..', '..', '..', 'crates/plinth-hub/data/llama-archs.json'), 'utf8')).archs;
  const catalog = JSON.parse(readFileSync(path.join(here, '..', '..', '..', 'crates/plinth-hub/data/catalog.json'), 'utf8'));
  const known = new Set([...llamaArchs, ...catalog.entries.map((e) => e.architecture)]);
  // Every architecture the app can meet today either maps to a family with a mark, or is deliberately
  // neutral (an encoder, an embedding table, audio, a draft head). The neutral set is named here so a
  // new architecture landing in llama.cpp shows up as a failure to decide, not as a silent unknown.
  const neutral = new Set([
    '(unknown)', 'bert', 'modern-bert', 'nomic-bert', 'neo-bert', 'eurobert', 'clip', 't5', 't5encoder',
    'bailingmoe', 'bailingmoe2', 'bailingmoe3', 'apertus', 'beam', 'bitnet', 'bloom', 'chameleon', 'clef', 'clef-omni',
    'clover_moe', 'codeshell', 'cogvlm', 'deci', 'dflash', 'domynedge', 'dots1', 'dots3note', 'dream', 'eagle3', 'ergo',
    'ernie4_5', 'ernie4_5-moe', 'falcon', 'falcon-h1', 'flint', 'hrm_text', 'inkling2', 'inkling2_loop', 'jais', 'jais2',
    'kokoro', 'kolibri1', 'laguna', 'lfm2', 'lfm2moe', 'lfm3', 'limite', 'llada', 'llada-moe', 'maincoder', 'maion-coder',
    'mamba', 'mamba2', 'mellum', 'metis16', 'mimo2', 'minicpm', 'minicpm3', 'minicpm5_moe', 'mpt', 'muse-glimmer',
    'muse-spark', 'nanbeige', 'olmo', 'olmoe', 'openelm', 'orion', 'paddleocr', 'plamo', 'plamo2', 'plamo3', 'plm',
    'pockettts', 'raon1', 'refact', 'ricursive', 'rnd1', 'seed_oss', 'sensenova_u1', 'smallthinker', 'smollm3',
    'stablelm', 'starcoder', 'starcoder2', 'talkie', 'tiny-voca', 'vllm-decision2', 'wavtokenizer-dec', 'xing4_0',
    'arctic', 'gpt2', 'gptj', 'gptneox', 'k2-horizon', 'maple', 'moshi', 'nomic-bert-moe',
    'olmo', 'olmo2', 'pangu-embedded',
    'xverse', 'yue2', 'zaya1', 'zonos3', 'afmoe', 'domynedge', 'ernie4_5-moe',
  ]);
  // `jina-bert-v2` is in the families table above via its arch prefix `jina`; keep the sets disjoint by
  // letting the family answer win: an arch is uncovered only when it maps to the fallback AND is not named neutral.
  const uncovered = [...known].filter((a) => fam({ arch: a }) === FALLBACK_FAMILY && !neutral.has(a) && !a.startsWith('jina'));
  assert.deepEqual(uncovered.sort(), [], 'architectures with no family decision (add one to js/modelfamily.js or name it neutral above)');
  // And the ones named neutral really are neutral (no stale entries after a table change).
  const stale = [...neutral].filter((a) => known.has(a) && fam({ arch: a }) !== FALLBACK_FAMILY);
  assert.deepEqual(stale.sort(), [], 'neutral list names an architecture that now has a family');
});

test('every family the mapper can answer has exactly one symbol in the bundled sprite, and vice versa', () => {
  const sprite = readFileSync(path.join(ui, 'modelfamilies/sprite.svg'), 'utf8');
  const symbols = [...sprite.matchAll(/<symbol id="fam-([^"]+)"/g)].map((m) => m[1]).sort();
  assert.deepEqual(symbols, [...FAMILIES].sort());
  for (const f of FAMILIES) {
    const [open, close] = [sprite.indexOf(`id="fam-${f}"`), sprite.indexOf('</symbol>', sprite.indexOf(`id="fam-${f}"`))];
    assert.ok(open >= 0 && close > open, `${f} has a symbol body`);
    const body = sprite.slice(open, close);
    assert.ok(body.includes('<path') || body.includes('<rect'), `${f} draws something`);
    assert.ok(!/fill="(?!none)/.test(body), `${f} sets no solid fill of its own (the page colours it)`);
    assert.ok(!body.includes('http://') && !body.includes('https://'), `${f} references nothing external`);
  }
  // The tiny-sprite budget: the whole subset stays a few dozen KB.
  assert.ok(Buffer.byteLength(sprite) < 60 * 1024, `sprite is ${Buffer.byteLength(sprite)} bytes`);
  assert.equal(FALLBACK_FAMILY, 'unknown');
  assert.equal(FAMILY_SOURCE.unknown, '');
});

test('the icon helpers point at the bundled sprite and never at a network address', () => {
  assert.equal(
    familyIcon('qwen'),
    '<svg class="icon fam" aria-hidden="true" focusable="false"><use href="modelfamilies/sprite.svg#fam-qwen"/></svg>',
  );
  assert.ok(familyIcon('qwen', true).includes('class="icon fam sm"'));
  assert.ok(familyIcon('no-such-family').includes('#fam-unknown'));
  assert.ok(familyIcon('').includes('#fam-unknown'));
  assert.ok(cardFamilyIcon({ arch: 'llama', repo: 'bartowski/Llama-3.2-3B-Instruct-GGUF' }).includes('#fam-llama'));
  assert.ok(cardFamilyIcon({ arch: 'qwen35', repo: 'unsloth/Qwen3.8-27B-GGUF' }).includes('#fam-qwen'));
  assert.ok(libraryFamilyIcon({ repo: 'local/Qwen3 8B', name: 'Qwen3 8B', files: [{ name: 'Qwen3-8B-Q4_K_M.gguf' }] }).includes('#fam-qwen'));
  assert.ok(libraryFamilyIcon(null).includes('#fam-unknown'));
  assert.ok(libraryFamilyIcon({}).includes('#fam-unknown'));
});
