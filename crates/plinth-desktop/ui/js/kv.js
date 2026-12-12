// The conversation-memory precision, shared by the two screens that can set it: the Parameters page
// (`screens/params.js`, one model's launch file) and the older Prepare-configured surface (`screens/tuning.js`, the
// options of a selection that has no library id yet). One mapping, one option list, one preview — so the two can never
// offer a different precision or draw a different command for the same choice.
//
// No DOM and no imports: the decisions are plain functions, so a test can check them without a window
// (the way `nativepack.js` and `visionstate.js` are tested).

/** The engine's own word for a precision the screen holds (`CacheType` in plinth-engines; `strata_word` on the Rust side). */
export const KV_WORD = { f16: 'fp16', q8_0: 'int8', q4_0: 'q4_0', nvfp4: 'nvfp4' };

/** What Basalt's config entry says when nothing was asked for: Plinth has always written `fp16` there. */
export const BASALT_DEFAULT_WORD = 'fp16';

/** The engine's word for a screen value; a word the screen does not know is passed through as it is (never dropped). */
export const kvWord = (v) => (v ? KV_WORD[v] || v : BASALT_DEFAULT_WORD);

/**
 * The choices when no catalog answered (an older management API): the adapter list of 0.1.9. Basalt reads the precision
 * from the model entry's `kv` key of the config Plinth generates, and offers `nvfp4` beside its default (issue #279);
 * PolyStrata keeps its own native `nvfp4`. Nothing here is a version or model-name list — the catalog's own options
 * win whenever the backend answers.
 */
export const KV_OPTIONS = { polystrata: ['f16', 'q8_0', 'q4_0', 'nvfp4'], basalt: ['nvfp4'] };
export const DEFAULT_KV_OPTIONS = ['f16', 'q8_0', 'q4_0'];

/** The precisions offered for `engine`: the catalog's own `tuning.cache_type` options when it answered, else the list above. */
export function kvOptions(catalog, engine) {
  const p = kvSpec(catalog);
  if (p && Array.isArray(p.options) && p.options.length) return p.options;
  return KV_OPTIONS[engine] || DEFAULT_KV_OPTIONS;
}

/**
 * The preview for Basalt. Basalt is started with a generated config file (`serve --config <run dir>\basalt_config.json`),
 * never with an argument line, so the preview shows the model entry Plinth writes — the precision in the engine's own
 * spelling — and says that it is the requested value (a running Basalt does not report the precision it uses).
 * `supported` is false when this engine has no such option: the entry then keeps the default word.
 */
export const basaltPreview = (kv, supported = true) =>
  `basalt.exe serve --config basalt_config.json  # models[0].kv = "${supported && kv ? kvWord(kv) : BASALT_DEFAULT_WORD}" (the requested value)`;

/** The reasons a catalog spec sends beside its control (`{ key, text }`), as the paragraphs both screens draw under it. */
export function notesHtml(spec, t, esc) {
  return (spec?.notes || []).map((n) => {
    const text = t(n.key);
    return `<p class="why" data-note="${esc(n.key)}">${esc(text === n.key ? n.text : text)}</p>`;
  }).join('');
}

/** The `tuning.cache_type` spec of a catalog, or undefined when the backend answered none. */
export const kvSpec = (catalog) => (catalog || []).find((x) => x && x.key === 'tuning.cache_type');
