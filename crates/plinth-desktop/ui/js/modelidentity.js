// What a model row is (issue #84): the model's own name first, the file or folder it is stored
// under second, and the quantization as a tag. A folder that is named only after its quantization
// (`UD-Q4_K_XL`) is not a model name: the files inside it name the model.
//
// Kept free of DOM and of imports so tools/test-model-identity.mjs can pin the naming without a
// webview. The rules mirror `plinth_hub::repo::quant_label` and the card's `-GGUF` trimming.

// One quantization token: Q4_K_XL, IQ3_XXS, Q8_0, BF16, MXFP4, NVFP4, TQ2_0 ...
const QUANT = /^(?:BF16|BF32|F16|F32|FP16|FP32|MXFP4[A-Z0-9_]*|NVFP4[A-Z0-9_]*|TQ[0-9][A-Z0-9_]*|(?:IQ|Q)[0-9][A-Z0-9_]*)$/i;
const MODEL_EXT = /\.(?:gguf|safetensors|basalt|strata|ninfer)$/i;
const SHARD = /-[0-9]{5}-of-[0-9]{5}$/i;
const SEPARATORS = /^[-.\s]+$/;

const lastPart = (s) => String(s ?? '').replace(/\\/g, '/').split('/').filter(Boolean).pop() || '';
const stemOf = (s) => lastPart(s).replace(MODEL_EXT, '');
const tokensOf = (s) => stemOf(s).split(/[-.\s]+/).filter(Boolean);
const isQuant = (s) => QUANT.test(String(s ?? '').trim());

/** `UD-Q4_K_XL`, `Q8_0`, `BF16`: the last quantization token in a file, folder or repository name. */
export function quantOf(name) {
  const toks = tokensOf(name);
  for (let i = toks.length - 1; i >= 0; i--) {
    if (!isQuant(toks[i])) continue;
    const ud = i > 0 && toks[i - 1].toLowerCase() === 'ud';
    return ud ? `UD-${toks[i]}` : toks[i];
  }
  return '';
}

/** A name that carries nothing but a quantization (and its `UD-` vendor prefix). */
export function isQuantOnly(name) {
  const toks = tokensOf(name);
  return toks.length > 0 && toks.every((x) => isQuant(x) || x.toLowerCase() === 'ud');
}

/** Remove the quantization (and its `UD-` prefix) from a name, keeping the separators of what stays. */
function stripQuant(stem) {
  const parts = stem.split(/([-.\s]+)/);
  const tokens = [];
  for (let i = 0; i < parts.length; i += 2) if (parts[i]) tokens.push(i);
  let at = -1;
  for (let k = tokens.length - 1; k >= 0; k--) {
    if (isQuant(parts[tokens[k]])) { at = k; break; }
  }
  if (at < 0) return stem;
  let start = tokens[at];
  if (at > 0 && parts[tokens[at - 1]].toLowerCase() === 'ud') {
    start = tokens[at - 1];
    if (start > 0 && SEPARATORS.test(parts[start - 1])) start -= 1;
  }
  const before = parts.slice(0, start).join('').replace(/[-.\s]+$/, '');
  const after = parts.slice(tokens[at] + 1).join('').replace(/^[-.\s]+/, '');
  return [before, after].filter(Boolean).join('-');
}

/** The model's own name from one file, folder or repository name: its shard suffix, quantization
 *  and a trailing `-GGUF` removed. '' when the string is only a quantization. */
export function modelNameOf(name) {
  const stem = stemOf(name).replace(SHARD, '');
  if (!stem || isQuantOnly(stem)) return '';
  const base = stripQuant(stem) || stem;
  const clean = base.replace(/(?:^|[-_.\s])gguf$/i, '').replace(/^[-_.\s]+|[-_.\s]+$/g, '');
  return clean || base;
}

/**
 * The row label of a library entry: `name` is the string a model card would use, `secondary` the
 * file or folder the model is stored under, `quant` its quantization tag, and `files` the same
 * three fields per weight file. `cardName` is what the card already says, when the screen has one.
 * Never throws on a partial entry.
 */
export function libraryIdentity(row = {}, cardName = '') {
  // Only the model's own files name it: a projector (mmproj) and a draft layer (MTP) are companions (issue #163).
  const files = (Array.isArray(row.files) ? row.files : []).filter((f) => f && f.name && (!f.kind || f.kind === 'model'));
  const fileNames = files.map((f) => f.name);
  const repoName = lastPart(row.repo);
  const folder = String(row.name || repoName || '').trim();
  const quant = fileNames.map(quantOf).find(Boolean) || quantOf(folder) || quantOf(repoName) || '';

  let name = '';
  for (const candidate of [cardName, folder, repoName, ...fileNames]) {
    const n = modelNameOf(candidate);
    if (n) { name = n; break; }
  }
  if (!name) name = folder || repoName || fileNames[0] || '';

  // The folder name when it says more than the model name; otherwise the file name, which does.
  let secondary = '';
  for (const candidate of [folder, repoName, ...fileNames]) {
    if (!candidate || candidate === name) continue;
    if (isQuantOnly(candidate) && fileNames.length) continue;
    secondary = candidate;
    break;
  }
  if (!secondary) secondary = fileNames[0] || folder || repoName || '';

  const sizeGb = Number.isFinite(row.size_gb) && row.size_gb > 0
    ? row.size_gb
    : files.reduce((sum, f) => sum + (Number(f.size_gb) || 0), 0);
  return {
    name,
    secondary,
    quant,
    sizeGb,
    files: files.map((f) => ({
      name: f.name,
      quant: quantOf(f.name) || quant,
      sizeGb: Number(f.size_gb) || 0,
    })),
  };
}

/** Display only. A model's name and the presence of a vision projector do not establish its task. */
export function fileRoleKey(file) {
  const kind = file?.kind || 'model';
  if (kind !== 'model') {
    return kind === 'draft' ? 'assets.file_role_draft' : kind === 'ple' ? 'assets.file_role_ple' : 'assets.file_role_vision';
  }
  const arch = typeof file?.gguf_arch === 'string' ? file.gguf_arch.trim().toLowerCase() : '';
  switch (arch) {
    // `paddleocr` is the main architecture of PaddleOCR-VL GGUFs (llama.cpp `paddleocr`). The other names are
    // explicit aliases from the earlier list; a projector type alone does not prove a main architecture.
    // `deepseek2-ocr`, `glm4` and `qwen2` are shared with other tasks (for example Unlimited-SVG, GLM and Qwen),
    // so those architecture names do not establish OCR on their own.
    case 'deepseekocr': case 'deepseek-ocr': case 'dots_ocr': case 'dotsocr': case 'paddleocr_vl': case 'paddleocr': case 'glmocr':
      return 'assets.file_role_ocr';
    // `qwen_image21` is the architecture carried by Qwen-Image 2.1 GGUFs; `qwen_image` is used by the earlier family.
    case 'flux': case 'sd1': case 'sd2': case 'sd3': case 'sdxl': case 'stable-diffusion': case 'qwen_image': case 'qwen-image': case 'qwen_image21':
      return 'assets.file_role_image';
    default:
      return 'assets.file_role_model';
  }
}
