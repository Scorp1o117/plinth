// Prepare-page plan error guidance for structured native Strata refusals (issue #389 local contract candidate).
//
// The real prepare_plan chain can preserve an optional top-level coded `cause` with only the native-refusal code
// from `qwen4::native_requirement` (no parameters). This helper consumes only structured fields:
//   - `code === 'qeng_unsupported'`, `params.engine === 'Strata'`
//   - `cause.code` is one of the native-only Strata codes
// It replaces the raw cause view with the existing neutral bilingual `lib_strata_refused` wording (no paths or
// companion-file params, no confirmation of a guessed Qwen4 companion set), keeps `params.reason` and the rest of
// the original error visible/unchanged, and replaces only the inapplicable `act.switch_llamacpp` action with the
// existing `choose another model` action while keeping other valid actions. It never reads `params.reason` text,
// filenames or file paths to decide anything; without a structured native cause the original error is returned as-is.

const NATIVE_STRATA_CAUSE_CODES = new Set([
  'strata_ple_missing',
  'strata_tokenizer_missing',
  'strata_shape_unsupported',
  'strata_sidecar_only',
  'strata_sidecar_chosen',
]);
const SWITCH_LLAMACPP_KEY = 'act.switch_llamacpp';
const CHOOSE_OTHER_MODEL = Object.freeze({ key: 'act.choose_other_model', action: 'choose_file' });
const NEUTRAL_NATIVE_CAUSE_CODE = 'lib_strata_refused';

/** Return a display copy of a structured native Strata plan error, or the original object unchanged. */
export function prepareQengError(err) {
  if (!err || err.code !== 'qeng_unsupported' || err.params?.engine !== 'Strata') return err;
  const causeCode = err.cause?.code;
  if (typeof causeCode !== 'string' || !NATIVE_STRATA_CAUSE_CODES.has(causeCode)) return err;
  const nextRaw = Array.isArray(err.next) ? err.next : null;
  let next = nextRaw;
  if (nextRaw && nextRaw.some((n) => n?.key === SWITCH_LLAMACPP_KEY)) {
    const hasChoose = nextRaw.some((n) => n?.key === CHOOSE_OTHER_MODEL.key && n?.action === CHOOSE_OTHER_MODEL.action);
    const out = [];
    let replaced = false;
    for (const n of nextRaw) {
      if (n?.key === SWITCH_LLAMACPP_KEY) {
        if (!replaced && !hasChoose) {
          out.push({ ...CHOOSE_OTHER_MODEL });
          replaced = true;
        }
        continue;
      }
      out.push(n);
    }
    next = out;
  }
  const out = { ...err, cause: { code: NEUTRAL_NATIVE_CAUSE_CODE, params: {} } };
  if (next !== nextRaw) out.next = next;
  return out;
}
