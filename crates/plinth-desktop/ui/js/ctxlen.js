// The context length, as one number with two controls (issue #53). The setting was a bare slider, so an exact value a
// model was trained for (32768, 262144) took a lucky drag and there was no readout to type into; a listener on the
// Bilibili post asked for a field above the slider, both bound to the same value. This module is the one place that
// decides what the number may be, so a typed value is judged exactly like a dragged one: a whole number of slider steps
// from CTX_MIN, never above what the loaded model was trained for. The screen (js/screens/tuning.js) keeps the field and
// the slider in step; tests: tools/test-context-input.mjs.
export const CTX_MIN = 2048;
export const CTX_STEP = 1024;
/** The ceiling when the model's trained length is unknown: the fixed maximum the slider had before issue #53. */
export const CTX_MAX_UNKNOWN = 32768;

/**
 * The largest context this model was trained for, or the fallback when the header gave no answer. Never below CTX_MIN.
 * `keep` is the number the field already holds: a probe that failed says nothing about this model, so a larger saved value
 * is not cut down to the fallback and lost.
 */
export function ctxMax(probe, keep) {
  const train = Math.floor(Number(probe?.ctx_train));
  if (Number.isFinite(train) && train > 0) return Math.max(CTX_MIN, train);
  return Math.max(CTX_MAX_UNKNOWN, Number(keep) || 0);
}

/** The highest value both controls can hold: the largest step at or below `max` (a trained length need not be a step). */
function top(max) {
  const n = Math.floor(Number(max));
  const hi = Math.max(CTX_MIN, Number.isFinite(n) && n > 0 ? n : CTX_MAX_UNKNOWN);
  return CTX_MIN + Math.floor((hi - CTX_MIN) / CTX_STEP) * CTX_STEP;
}

/**
 * `value` as the slider can show it: a whole number of steps from CTX_MIN, inside CTX_MIN..top(max), the nearest step
 * when the number falls between two of them. `null` when the input is not a number at all (empty, text, NaN, Infinity);
 * the caller then keeps the number it already had.
 */
export function ctxClamp(value, max) {
  if (value == null || (typeof value === 'string' && value.trim() === '')) return null;
  const n = Number(value);
  if (!Number.isFinite(n)) return null;
  const last = top(max);
  const steps = Math.round((Math.min(last, Math.max(CTX_MIN, n)) - CTX_MIN) / CTX_STEP);
  return CTX_MIN + steps * CTX_STEP;
}

/**
 * What the field settles on when it is left (blur, Enter): the typed number clamped to what this model supports, or the
 * value the field had when the text is not a number. Groups of digits with spaces or commas are read as one number, so a
 * pasted "262,144" is not thrown away.
 */
export function ctxCommit(text, max, current) {
  const typed = ctxClamp(String(text ?? '').replace(/[\s,]/g, ''), max);
  return typed ?? ctxClamp(current, max) ?? CTX_MIN;
}
