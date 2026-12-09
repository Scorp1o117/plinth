// Which model family a card or library row belongs to, and the small monochrome mark for it (issue #69).
//
// One table, used by the model cards and the library rows alike. A card already knows its GGUF architecture
// (`arch`, from the file header or the bundled catalog) and its Hub repo; a library row knows its repo, name
// and file names. The mapper reads those - architecture first, then the repo and name words - and answers a
// family id. The marks are a bundled subset of LobeHub's lobe-icons (MIT, see ui/modelfamilies/NOTICE.txt):
// filled brand glyphs on a 24x24 canvas, drawn with `currentColor` so they sit quietly in either theme,
// unlike Plinth's own stroked icon sprite (design/icons). Nothing is fetched at runtime.
//
// Kept free of DOM and of imports so tools/test-model-family.mjs can pin the mapping without a webview.

/** Family id -> the lobe-icons source file it was bundled from ('' for Plinth's own neutral mark). */
export const FAMILY_SOURCE = {
  qwen: 'qwen',
  llama: 'meta',
  gemma: 'gemma',
  mistral: 'mistral',
  deepseek: 'deepseek',
  phi: 'microsoft',
  granite: 'ibm',
  'gpt-oss': 'openai',
  glm: 'zhipu',
  minimax: 'minimax',
  kimi: 'kimi',
  cohere: 'cohere',
  baichuan: 'baichuan',
  hunyuan: 'hunyuan',
  internlm: 'internlm',
  yi: 'yi',
  stepfun: 'stepfun',
  spark: 'spark',
  ai21: 'ai21',
  nvidia: 'nvidia',
  xai: 'xai',
  exaone: 'exa',
  arcee: 'arcee',
  dbrx: 'dbrx',
  rwkv: 'rwkv',
  jina: 'jina',
  moonshot: 'moonshot',
  unknown: '',
};

/** The mark every unrecognised family gets: Plinth's own neutral glyph (a rounded tile with a dot). */
export const FALLBACK_FAMILY = 'unknown';

/** The families with a bundled mark, `unknown` included (the fallback). */
export const FAMILIES = Object.keys(FAMILY_SOURCE);

/** GGUF `general.architecture` (and Hub `model_type`) prefixes -> family. Longest prefix wins, so `qwen3vlmoe`
 *  is Qwen before it is anything else, and `phi3`/`phimoe` are Phi without catching a stray `ph...` name.
 *  One entry per family the pinned llama.cpp build and the bundled catalog know; new architectures land here. */
const ARCH_PREFIXES = [
  ['deepseek', 'deepseek'],
  ['qwen', 'qwen'],
  ['arwkv', 'rwkv'],
  ['rwkv', 'rwkv'],
  ['granite', 'granite'],
  ['baichuan', 'baichuan'],
  ['internlm', 'internlm'],
  ['hunyuan', 'hunyuan'],
  ['hy_v', 'hunyuan'],
  ['exaone', 'exaone'],
  ['mistral', 'mistral'],
  ['minimax', 'minimax'],
  ['stepfun', 'stepfun'],
  ['step', 'stepfun'],
  ['arcee', 'arcee'],
  ['cohere', 'cohere'],
  ['command-r', 'cohere'],
  ['llama', 'llama'],
  ['gemma', 'gemma'],
  ['glm', 'glm'],
  ['chatglm', 'glm'],
  ['gpt-oss', 'gpt-oss'],
  ['gptoss', 'gpt-oss'],
  ['phi', 'phi'],
  ['spark', 'spark'],
  ['kimi', 'kimi'],
  ['nemo', 'nvidia'], // handled below by the fuller nemotron check; kept off the prefix path
  ['ai21', 'ai21'],
  ['jamba', 'ai21'],
  ['jina', 'jina'],
  ['dbrx', 'dbrx'],
  ['yi', 'yi'],
  ['xai', 'xai'],
  ['grok', 'xai'],
  ['grovemoe', 'xai'],
];
ARCH_PREFIXES.sort((a, b) => b[0].length - a[0].length);

/** Repo / model-name words -> family, for when the architecture is empty (a catalog card before a probe,
 *  a local folder, a native pack). Matched on word boundaries in the lowercased, separator-folded text, so
 *  `deepseek-r1-distill-qwen` reads as DeepSeek (its base) only when nothing more specific is present -
 *  checked in table order, most specific family words first. */
const NAME_WORDS = [
  [/^deepseek/, 'deepseek'],
  [/^qwen/, 'qwen'],
  [/^llama/, 'llama'],
  [/^gemma/, 'gemma'],
  [/^mistral/, 'mistral'],
  [/^phi$/, 'phi'],
  [/^phi[-_]?[23]/, 'phi'],
  [/^phimoe/, 'phi'],
  [/^granite/, 'granite'],
  [/^gpt[-_]?oss/, 'gpt-oss'],
  [/^gpt$/, 'gpt-oss'],
  [/^glm/, 'glm'],
  [/^chatglm/, 'glm'],
  [/^minimax/, 'minimax'],
  [/^kimi/, 'kimi'],
  [/^moonshot/, 'moonshot'],
  [/^k2[-_ ]/i, 'kimi'],
  [/^command[-_ ]?r/, 'cohere'],
  [/^cohere/, 'cohere'],
  [/^baichuan/, 'baichuan'],
  [/^hunyuan/, 'hunyuan'],
  [/^internlm/, 'internlm'],
  [/^yi[-_ ]/, 'yi'],
  [/^stepfun|^step[-_ ]?3/, 'stepfun'],
  [/^spark/, 'spark'],
  [/^jamba/, 'ai21'],
  [/^jurassic/, 'ai21'],
  [/^nemotron/, 'nvidia'],
  [/^grok/, 'xai'],
  [/^exaone/, 'exaone'],
  [/^arcee/, 'arcee'],
  [/^dbrx/, 'dbrx'],
  [/^rwkv/, 'rwkv'],
  [/^jina/, 'jina'],
  [/^incite/, 'ai21'],
];

/** Normalise an architecture string: lowercase, separators folded, `-moe`/`-vl`/`-tts` style suffixes dropped
 *  by the prefix match itself. `(unknown)` and empty are "no architecture". */
function normArch(arch) {
  const a = String(arch ?? '').trim().toLowerCase();
  return a === '(unknown)' ? '' : a;
}

/** Split a repo id or model name into words for the name fallback: separators and case folds away, digits stay
 *  attached to their word (`qwen3`, `llama-3.2` -> `llama`, `3`, `2`). */
function wordsOf(text) {
  return String(text ?? '')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

/**
 * The family of a model, from whatever the app already knows about it.
 * `input` may carry: `arch` (GGUF architecture / Hub model_type), `repo` (`owner/name`), `name`, and
 * `files` (file names, for a library row with no card). Architecture wins; then the repo/name words;
 * then nothing matches and the neutral fallback is returned. Never throws on missing fields.
 */
export function modelFamily(input = {}) {
  const arch = normArch(input.arch);
  if (arch) {
    if (arch.startsWith('nemotron')) return 'nvidia';
    for (const [prefix, family] of ARCH_PREFIXES) {
      if (family === 'nvidia') continue; // nemotron handled above; no other arch starts with `nemo`
      if (arch === prefix || arch.startsWith(prefix)) return family;
    }
  }
  const texts = [];
  if (input.repo) texts.push(String(input.repo));
  if (input.name) texts.push(String(input.name));
  if (Array.isArray(input.files)) texts.push(input.files.join(' '));
  for (const text of texts) {
    // A distill of another family keeps the base family's mark only when the text itself names it first;
    // scan words left to right per table row so `deepseek-r1-distill-qwen-7b` is DeepSeek and
    // `something-qwen` still resolves to Qwen from its own word.
    const words = wordsOf(text);
    for (const [re, family] of NAME_WORDS) {
      if (words.some((w) => re.test(w))) return family;
    }
  }
  return FALLBACK_FAMILY;
}

/** The SVG for a family: a `<use>` into the bundled family sprite, drawn filled with `currentColor`.
 *  `sm` is the 20px card size; without it the mark is 24px (the library thumb). Decorative - the family
 *  name sits beside it as text everywhere, so the glyph never carries meaning alone. */
export function familyIcon(family, sm = false) {
  const f = FAMILIES.includes(family) ? family : FALLBACK_FAMILY;
  return `<svg class="icon fam${sm ? ' sm' : ''}" aria-hidden="true" focusable="false"><use href="modelfamilies/sprite.svg#fam-${f}"/></svg>`;
}

/** A card's family mark, from the card itself (`arch` + `repo`/`name`). */
export const cardFamilyIcon = (card, sm = true) => familyIcon(modelFamily(card), sm);

/** A library row's family mark, from its repo, name and file names (the row carries no architecture). */
export const libraryFamilyIcon = (row, sm = false) =>
  familyIcon(modelFamily({ repo: row?.repo, name: row?.name, files: (row?.files || []).map((f) => f?.name) }), sm);
