// Which weight file of a library model to load (issue #163): a folder can hold several (an import of
// two quants, or a base model and its MTP draft layer), and "use" must not silently take the first one.
//
// Kept free of DOM, api and store, so tools/test-model-choice.mjs pins the rules without a webview.

import { quantOf } from './modelidentity.js';

/** The files of a library entry a launch may name: not the vision projector (`mmproj`), not a pack companion
 *  (`sidecar`, `Vision.strata`), and not a GGUF MTP draft layer (`draft`, issue #163). */
export function weightFiles(l) {
  return (Array.isArray(l?.files) ? l.files : []).filter(
    (f) => f && f.name && f.kind !== 'mmproj' && f.kind !== 'sidecar' && f.kind !== 'draft',
  );
}

/** The file "use" takes when there is nothing to ask about: the entry's first weight file (what the button always did),
 *  else its first file at all (a folder that holds only companions stays visible, and its plan says what is missing). */
export function defaultFile(l) {
  return weightFiles(l)[0] || (Array.isArray(l?.files) ? l.files[0] : null) || null;
}

/**
 * How much of the model a quantization keeps: F16/BF16/F32 > Q8 > Q6 > Q5 > Q4 > Q3 > Q2 > Q1, with the K-quants a
 * little ahead of the plain ones and the i-quants a little behind. 0 for a name that says nothing.
 */
export function quantRank(quant) {
  const s = String(quant || '').trim();
  if (!s) return 0;
  if (/^(?:BF|F|FP)?(?:16|32)$/i.test(s)) return 160;
  if (/^(?:MXFP4|NVFP4)/i.test(s)) return 45;
  const m = /^(?:UD-)?(?:IQ|Q|TQ)(\d+)/i.exec(s);
  if (!m) return 0;
  let r = Number(m[1]) * 10;
  if (/_K/i.test(s)) r += 1;
  if (/^(?:IQ|TQ)/i.test(s)) r -= 1;
  return r;
}

/**
 * Whether this file fits the PC at all, by the same rough rule a local card uses: the weights plus 1.5 GB within the
 * video memory, else within the video memory plus 80% of the system memory. Unknown hardware counts as "fits": the
 * chooser never hides a file on a guess.
 */
export function fitsHere(sizeGb, hw) {
  const vram = Number(hw?.gpus?.[0]?.vram_gb);
  if (!Number.isFinite(vram) || vram <= 0) return true;
  const ram = Number(hw?.ram?.total_gb);
  const size = Number(sizeGb) || 0;
  return size + 1.5 <= vram + (Number.isFinite(ram) ? ram : 0) * 0.8;
}

/** The better of two files: the quantization that keeps more wins; of two equal ones the smaller file wins. */
function better(a, b) {
  const ra = quantRank(quantOf(a.name));
  const rb = quantRank(quantOf(b.name));
  if (ra !== rb) return ra > rb;
  return (Number(a.size_gb) || 0) < (Number(b.size_gb) || 0);
}

/**
 * The file to recommend among several: the best quantization that fits this PC; when none fits, the smallest file
 * (the one with the best chance of running at all). `null` for an entry with no weight file.
 */
export function recommendFile(l, hw) {
  const files = weightFiles(l);
  if (!files.length) return null;
  const fitting = files.filter((f) => fitsHere(f.size_gb, hw));
  if (!fitting.length) {
    // Nothing fits: the smallest file is the one with the best chance of running at all.
    return files.reduce((smallest, f) => ((Number(f.size_gb) || 0) < (Number(smallest.size_gb) || 0) ? f : smallest), files[0]);
  }
  return fitting.reduce((best, f) => (better(f, best) ? f : best), fitting[0]);
}

/** The file a person chose for this entry before (desktop-ui.json `model_files`), when it is still one of its files. */
export function rememberedFile(l, settings) {
  const name = settings?.model_files?.[l?.id];
  if (!name) return null;
  return (Array.isArray(l?.files) ? l.files : []).find((f) => f.name === name) || null;
}

/**
 * The rows the chooser shows for one library entry, one per weight file:
 * `{ name, quant, size_gb, recommended, remembered, fallback }`. `fallback` is the file a single click would take
 * (the entry's own default, marked so the chooser always says what the old button meant).
 */
export function fileChoices(l, hw, settings) {
  const files = weightFiles(l);
  const rec = recommendFile(l, hw);
  const rem = rememberedFile(l, settings);
  const def = defaultFile(l);
  return files.map((f) => ({
    name: f.name,
    quant: quantOf(f.name),
    size_gb: Number(f.size_gb) || 0,
    recommended: !!rec && rec.name === f.name,
    remembered: !!rem && rem.name === f.name,
    fallback: !!def && def.name === f.name,
  }));
}

/** The row the chooser starts on: the remembered file, else the recommended one, else the default. */
export function firstChoice(l, hw, settings) {
  const rows = fileChoices(l, hw, settings);
  return (rows.find((r) => r.remembered) || rows.find((r) => r.recommended) || rows.find((r) => r.fallback) || rows[0] || null)?.name || '';
}
