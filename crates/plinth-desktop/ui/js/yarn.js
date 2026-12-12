// The explicit, on-demand YaRN extension of the context (issue #279): what the parameters screen shows before a start,
// from the same facts the engine will use. Nothing here is written on its own: an extension exists only when the person
// types a target, and every case that cannot be honoured is said with its reason instead of being guessed at.
//
// The rules mirror `plinth-engines`' `yarn_refusal` and `build_args`:
//   * the person's own extra arguments naming a rope flag decide the scaling, and Plinth writes none of its own;
//   * a file that already scales positions is never given a second scaling;
//   * a model that states no length is not given a guessed factor;
//   * a target that is not longer than the stated length is not an extension.

/** The rope flags llama.cpp takes; an extra argument naming any of them owns the scaling. */
export const ROPE_FLAGS = ['--rope-scaling', '--rope-scale', '--rope-freq-scale', '--yarn-orig-ctx', '--yarn-ext-factor', '--yarn-attn-factor'];

/** Whether the extra arguments already decide the rope scaling. */
export function namesRopeFlag(args) {
  return (args || []).some((a) => ROPE_FLAGS.some((f) => String(a) === f || String(a).startsWith(`${f}=`)));
}

/**
 * What an extension to `target` would be, for the model `probe` describes.
 *
 * `state` is one of:
 *   `off`      no target typed: the model's own context, no scaling at all;
 *   `raw`      the extra arguments decide the scaling; Plinth writes none of its own;
 *   `ok`       the extension can be written: `declared` is the stated length and `factor` the extension factor;
 *   `refused`  it cannot, with `reason`: `stacked`, `unknown` or `not_longer`.
 */
export function yarnPreview(probe, target, extraArgs = []) {
  const typed = Number(target);
  if (target == null || String(target).trim() === '' || !Number.isFinite(typed) || typed <= 0) return { state: 'off' };
  if (namesRopeFlag(extraArgs)) return { state: 'raw', target: Math.floor(typed) };
  if (probe?.ctx_rope_scaling) return { state: 'refused', reason: 'stacked', target: Math.floor(typed) };
  const declared = Math.floor(Number(probe?.ctx_train));
  if (!Number.isFinite(declared) || declared <= 0) return { state: 'refused', reason: 'unknown', target: Math.floor(typed) };
  const t = Math.floor(typed);
  if (t <= declared) return { state: 'refused', reason: 'not_longer', declared, target: t };
  return { state: 'ok', declared, target: t, factor: t / declared };
}
