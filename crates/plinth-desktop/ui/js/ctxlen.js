// The context length, as one number with two controls (issue #53). The setting was a bare slider, so an exact value a
// model was trained for (32768, 262144) took a lucky drag and there was no readout to type into; a listener on the
// Bilibili post asked for a field above the slider, both bound to the same value. This module is the one place that
// decides what the number may be, so a typed value is judged exactly like a dragged one: a whole number of slider steps
// from CTX_MIN, never above what the model itself states. The screen (js/screens/tuning.js, js/screens/params.js) keeps
// the field and the slider in step; tests: tools/test-context-input.mjs.
//
// Issue #279: when nothing states how long a model's context is, Plinth used to fall back to 32768 tokens, which read
// as if the model stopped there (a native `.basalt` pack has no GGUF header, so a Hub row answered 0 and the slider
// stopped at 32768). An unknown length is now unknown: the only bound left is Plinth's own launch-file rule, and the
// screen says so instead of showing a number that is not the model's.
export const CTX_MIN = 2048;
export const CTX_STEP = 1024;
/** Plinth's own rule for a launch file (`launchfile.rs`: 256 to 4194304 tokens). It is a file rule, not a claim about any model. */
export const CTX_MAX_FILE = 4194304;

/**
 * What the probe says about this model's context: the length the model's own metadata states, whether anything stated
 * it, and where the answer came from (`gguf_header`, `native_pack_header`, `hub_config` or `unknown`).
 */
export function ctxFacts(probe) {
  const declared = Math.floor(Number(probe?.ctx_train));
  const known = Number.isFinite(declared) && declared > 0;
  return { declared: known ? Math.max(CTX_MIN, declared) : null, known, source: String(probe?.ctx_source || (known ? 'model' : 'unknown')) };
}

/**
 * The most the two controls may hold. A model that states a length is believed over any saved number: that length is
 * the limit. A model that states none is not given one: the bound is Plinth's own launch-file rule, and a value the
 * field already holds (`keep`) is never cut down.
 */
export function ctxMax(probe, keep) {
  const f = ctxFacts(probe);
  if (f.known) return f.declared;
  return Math.max(CTX_MIN, CTX_MAX_FILE, Number(keep) || 0);
}

/** The highest value both controls can hold: the largest step at or below `max` (a stated length need not be a step). */
function top(max, floor = CTX_MIN) {
  const n = Math.floor(Number(max));
  const hi = Math.max(floor, Number.isFinite(n) && n > 0 ? n : CTX_MAX_FILE);
  return floor + Math.floor((hi - floor) / CTX_STEP) * CTX_STEP;
}

/**
 * `value` as the slider can show it: a whole number of steps from `floor` (Plinth's own 2,048, or Basalt's 1,024 on
 * its Low video memory preset, which is the value its adapter writes), inside `floor`..top(max), the nearest step when
 * the number falls between two of them. `null` when the input is not a number at all (empty, text, NaN, Infinity); the
 * caller then keeps the number it already had.
 */
export function ctxClamp(value, max, floor = CTX_MIN) {
  if (value == null || (typeof value === 'string' && value.trim() === '')) return null;
  const n = Number(value);
  if (!Number.isFinite(n)) return null;
  const last = top(max, floor);
  const steps = Math.round((Math.min(last, Math.max(floor, n)) - floor) / CTX_STEP);
  return floor + steps * CTX_STEP;
}

/**
 * What the field settles on when it is left (blur, Enter): the typed number clamped to what this model supports, or the
 * value the field had when the text is not a number. Groups of digits with spaces or commas are read as one number, so a
 * pasted "262,144" is not thrown away.
 */
export function ctxCommit(text, max, current, floor = CTX_MIN) {
  const typed = ctxClamp(String(text ?? '').replace(/[\s,]/g, ''), max, floor);
  return typed ?? ctxClamp(current, max, floor) ?? floor;
}

/**
 * `value` as the number field holds it: a whole number of tokens inside CTX_MIN..max, with no step of the slider's grid
 * applied. The field is where an exact length is written — the 100000 another tool saved, the length a model was
 * trained for — and the slider's steps are the slider's own, so a value nobody moved is never rewritten into a step
 * (issue #279 review). `null` when the input is not a number at all, like [`ctxClamp`].
 */
export function ctxExact(value, max, floor = CTX_MIN) {
  if (value == null || (typeof value === 'string' && value.trim() === '')) return null;
  const n = Number(value);
  if (!Number.isFinite(n)) return null;
  const m = Math.floor(Number(max));
  const hi = Math.max(floor, Number.isFinite(m) && m > 0 ? m : CTX_MAX_FILE);
  return Math.min(hi, Math.max(floor, Math.floor(n)));
}

/** [`ctxCommit`] for an exact value: bounded like [`ctxExact`], never stepped to the slider's grid. */
export function ctxCommitExact(text, max, current, floor = CTX_MIN) {
  const typed = ctxExact(String(text ?? '').replace(/[\s,]/g, ''), max, floor);
  return typed ?? ctxExact(current, max, floor) ?? floor;
}
