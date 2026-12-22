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

/** PolyStrata's own word for a precision (`CacheType::poly_word` on the Rust side): its engine keeps `q8_0` apart from
 * the Gemma 4 words `int8`/`int8k`, so the preview must not show Strata's `int8` for the same choice. */
export const POLY_KV_WORD = { f16: 'fp16', q8_0: 'q8_0', q4_0: 'q4_0', nvfp4: 'nvfp4' };
/** KVMem's reviewed --kv-type takes f16 and q8_0 only (the package's other words are not offered here). */
export const KVMEM_KV_WORD = { f16: 'f16', q8_0: 'q8_0' };
export const polyKvWord = (v) => (v ? POLY_KV_WORD[v] || v : 'fp16');

/** The engine's own `--kv` word for a screen value (`CacheType::engine_word`): PolyStrata has its own spelling. */
export const engineKvWord = (engine, v) => (engine === 'polystrata' ? polyKvWord(v) : engine === 'kvmem' ? (v ? KVMEM_KV_WORD[v] || v : 'f16') : kvWord(v));

/**
 * The choices when no catalog answered (an older management API): the adapter list of 0.1.9. Basalt reads the precision
 * from the model entry's `kv` key of the config Plinth generates, and offers `nvfp4` beside its default (issue #279);
 * PolyStrata keeps its own native `nvfp4`. Nothing here is a version or model-name list — the catalog's own options
 * win whenever the backend answers.
 */
export const KV_OPTIONS = {
  llama_cpp: ['f32', 'f16', 'bf16', 'f8_e4m3', 'q8_0', 'q4_0', 'q4_1', 'iq4_nl', 'q5_0', 'q5_1'],
  strata: ['f16', 'q8_0', 'q4_0'],
  polystrata: ['f16', 'q8_0', 'q4_0', 'nvfp4'],
  basalt: ['nvfp4'],
  kvmem: ['f16', 'q8_0'],
};
export const DEFAULT_KV_OPTIONS = ['f16', 'q8_0', 'q4_0'];

/**
 * The words each engine's own parser takes (`plinth-engines`' `CacheType::check_for`). This is not the catalog's list: the
 * control offers fewer words for Basalt (`fp16` is its default, `q8_0`/`q4_0` are its own int8/q4_0), and llama.cpp's seven
 * extra words are refused on every other engine. A saved word outside this list is what a start refuses, with a sentence;
 * the screens use it to say so beside the control instead of replacing the value.
 */
export const KV_ACCEPTED = {
  llama_cpp: KV_OPTIONS.llama_cpp,
  strata: KV_OPTIONS.strata,
  polystrata: KV_OPTIONS.polystrata,
  basalt: ['f16', 'q8_0', 'q4_0', 'nvfp4'],
  kvmem: ['f16', 'q8_0'],
};
export const kvAcceptedOptions = (engine) => KV_ACCEPTED[engine] || DEFAULT_KV_OPTIONS;
/** An empty word is "Plinth's default", never an incompatibility. */
export const kvAccepted = (engine, word) => !word || kvAcceptedOptions(engine).includes(word);

/**
 * Bytes per cached element for a word the estimate can size, or null when Plinth has no figure. Kept beside the word list
 * so the two screens and the preview cannot drift from each other (the backend's `CacheType::bytes_per_element`).
 */
export const KV_BYTES = { f32: 4, f16: 2, bf16: 2, f8_e4m3: 1, q8_0: 1.0625, q4_0: 0.5625, q4_1: 0.625, iq4_nl: 0.5625, q5_0: 0.6875, q5_1: 0.75, nvfp4: 0.5625 };
export const kvBytes = (word) => (word && Object.prototype.hasOwnProperty.call(KV_BYTES, word) ? KV_BYTES[word] : null);

/**
 * The conversation-cache words the person wrote in their extra arguments: the last spelling of each flag wins, `=` is
 * accepted, and a flag with no value is the empty word (the engine would refuse it; the estimate treats it as unknown).
 * `k`/`v` are llama.cpp's `-ctk`/`-ctv`; `kv` is the Strata family's `--kv`.
 */
export function rawKv(args = []) {
  const last = (flags) => {
    let out = null;
    const list = (args || []).map(String);
    for (let i = 0; i < list.length; i++) {
      const a = list[i];
      const f = flags.find((x) => a === x || a.startsWith(`${x}=`));
      if (!f) continue;
      if (a === f) {
        const next = list[i + 1];
        out = next != null && !next.startsWith('-') ? next : '';
      } else out = a.slice(f.length + 1);
    }
    return out;
  };
  return { k: last(['-ctk', '--cache-type-k']), v: last(['-ctv', '--cache-type-v']), kv: last(['--kv']) };
}

/** The precisions offered for `engine`: the catalog's own `tuning.cache_type` options when it answered, else the list above. */
export function kvOptions(catalog, engine) {
  const p = kvSpec(catalog);
  if (p && Array.isArray(p.options) && p.options.length) return p.options;
  return KV_OPTIONS[engine] || DEFAULT_KV_OPTIONS;
}

/**
 * The preview for Basalt. Basalt is started with a generated config file (`serve --config <run dir>\basalt_config.json`),
 * never with an argument line, so the preview shows the model entry Plinth writes — the precision in the engine's own
 * spelling — and the `engine.max-context` the same config carries, which is the value the page holds (the adapter's own
 * default for the preset when nothing was set). `supported` is false when this engine has no such option: the entry then
 * keeps the default word.
 */
export const basaltPreview = (kv, supported = true, ctx = null, maxRunning = null) => {
  const word = supported && kv ? kvWord(kv) : BASALT_DEFAULT_WORD;
  const context = ctx == null || ctx === '' ? '' : `; engine.max-context = ${ctx}`;
  // `max-running` is written only when the person set it (one instance's request slots); the engine's own default by build
  // applies otherwise, and the preview shows nothing it would not write.
  const slots = maxRunning == null || maxRunning === '' ? '' : `; engine.max-running = ${maxRunning}`;
  return `basalt.exe serve --config basalt_config.json  # models[0].kv = "${word}" (the requested value)${context}${slots}`;
};

/** The reasons a catalog spec sends beside its control (`{ key, text }`), as the paragraphs both screens draw under it. */
export function notesHtml(spec, t, esc) {
  return (spec?.notes || []).map((n) => {
    const text = t(n.key);
    return `<p class="why" data-note="${esc(n.key)}">${esc(text === n.key ? n.text : text)}</p>`;
  }).join('');
}

/** The `tuning.cache_type` spec of a catalog, or undefined when the backend answered none. */
export const kvSpec = (catalog) => (catalog || []).find((x) => x && x.key === 'tuning.cache_type');

/**
 * The reviewed KVMem launcher preview: packaged Python + tools/polystrata/server.py, one GPU,
 * per-run state under the run folder, and no invented offline CLI switch. Kept beside the KV
 * word mapping so both parameter screens show the same command shape.
 */
export function kvmemPreview(name, v = {}, extra = [], quote = (x) => String(x)) {
  const ctxRaw = Number(v.ctx);
  const ctx = Number.isFinite(ctxRaw) && ctxRaw > 0 ? ctxRaw : 65536;
  const block = 32;
  const align = (n) => n - (n % block);
  const reserve = Math.max(block, Math.min(2048, align(Math.floor(ctx / 4))));
  const budget = Math.max(2 * block, Math.min(32768, align(ctx - reserve)));
  const preRaw = Number(v.prefill);
  const prefill = Number.isFinite(preRaw) && preRaw > 0 ? preRaw : Math.min(1024, reserve);
  const kv = v.kv && ['f16', 'q8_0'].includes(v.kv) ? v.kv : 'f16';
  const alias = String(v.alias || '').trim() || String(name).replace(/\.gguf$/i, '').replace(/-\d{5}-of-\d{5}$/i, '');
  const a = [
    'runtime\\python\\python.exe', 'tools\\polystrata\\server.py',
    '--source', 'backends\\polystrata', '--worker', 'workers\\polystrata\\strata-poly.exe',
    '--model', quote(name), '--backend', '<cuda|hip>', '--gpu', '<GPU UUID or HIP ordinal>',
    '--model-alias', quote(alias), '--host', '127.0.0.1', '--port', 18082,
    '--log', '<run folder>\\native.log', '--context', String(ctx),
    '--kvmem-block-tokens', String(block), '--budget', String(budget), '--reserve', String(reserve),
    '--prefill', String(prefill), '--host-mib', '12288', '--kv-type', kv,
    '--draft-method', 'none', '--mtp-drafts', '0', '--retained-sessions', '1', '--no-history-reuse',
  ];
  if (String(v.vram_reserve_mib ?? '').trim() !== '' && Number.isFinite(Number(v.vram_reserve_mib))) {
    a.push('--vram-reserve-mib', String(v.vram_reserve_mib));
  }
  if (extra.length) { a.push('--'); for (const x of extra) a.push(quote(x)); }
  return a.join(' ');
}
