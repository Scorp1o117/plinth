// The words a model's pictures need, from the multimodal state the backend sends (issue #73, and the model list report of 0.1.5).
//
// The state has three facts: whether the model understands images (`understands_images`), whether a projector
// is in the files on this PC (`projector_present`), and whether the model's repository ships one that can be
// fetched (`projector_fetchable`). The earlier cards read the second only, so a repository that publishes
// `mmproj-F16.gguf` — unsloth/Qwen3.8-27B-GGUF, unsloth/gemma-4-26B-A4B-it-GGUF,
// davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF — was labelled 缺投影文件 like a repository that has none.
//
// The cases, in the order they are decided here (the same order `plinth_engines::vision::MultimodalState::label`
// uses, so the screen and the backend cannot disagree):
//
//   native_pack                 the engine reads pictures itself; a missing mmproj is never a problem
//   text                        not a vision model
//   text_vision                 a vision model with its projector here (or the user turned images off)
//   vision_projector_available  a vision model whose repository ships one: the download brings it
//   vision_without_projector    a vision model whose repository has none: the only warning case
//
// This module has no imports, so tools/test-vision-state.mjs loads it as a data URL.

export const VISION_STATES = ['native_pack', 'text', 'text_vision', 'vision_projector_available', 'vision_without_projector'];

/** The state of one multimodal state object, as one of [`VISION_STATES`]. */
export function visionState(state) {
  const s = state || {};
  if (s.kind === 'native_pack') return 'native_pack';
  if (!s.understands_images) return 'text';
  // a choice, not a missing file: the model runs text-only on purpose, so it stays a vision model with no warning
  if (s.projector_present || s.turned_off) return 'text_vision';
  return s.projector_fetchable ? 'vision_projector_available' : 'vision_without_projector';
}

/** Whether the state is one of the two the card words as a missing projector (in different words). */
export function projectorMissing(state) {
  const s = visionState(state);
  return s === 'vision_without_projector' || s === 'vision_projector_available';
}

/**
 * The file name a library id ends with — the words a screen puts next to a projector. `null` and `undefined`
 * give an empty name, never the string "null": a row that cannot name its projector shows no name at all
 * (issue #104 item 2: the vision setting drew `null (file not found)`).
 */
export function projectorName(id) {
  return id ? String(id).split('/').pop() : '';
}

/**
 * The `task.<name>` key of the card's label line: the two missing-projector cases have their own words, and
 * everything else keeps the catalog word for what the model does (`task`, when the card carries one).
 */
export function visionTaskKey(state, task) {
  const s = visionState(state);
  if (s === 'vision_without_projector' || s === 'vision_projector_available') return 'task.' + s;
  return 'task.' + (task || (state?.understands_images ? 'text_vision' : 'text'));
}

/**
 * The badge of a card, a library row or a plan (issues #73 and the 0.1.5 report). `h` is what the screen renders with:
 * `t`, `ico`, `esc`, so this module stays free of imports. Colour: mist is information about what the model
 * can do, sand is a warning (design/brand/BRAND.md).
 */
export function visionBadgeHtml(state, { t, ico, esc, task = null }) {
  const s = visionState(state);
  const key = visionTaskKey(state, task);
  if (s === 'native_pack') return `<span class="chip" title="${esc(t('hub.vision_state_native_pack'))}">${ico('eye', true)}${t('task.text_vision')}</span>`;
  if (s === 'vision_without_projector') return `<span class="badge sand plain" title="${esc(t('hub.vision_state_projector_missing'))}">${ico('warning', true)}${t(key)}</span>`;
  if (s === 'vision_projector_available') return `<span class="badge mist plain" title="${esc(t('hub.vision_state_projector_available'))}">${ico('download', true)}${t(key)}</span>`;
  return `<span class="chip">${ico(key === 'task.text_vision' ? 'eye' : 'eye-off', true)}${t(key)}</span>`;
}

/**
 * The line a card and its file picker show about the repository's projector: what it is called and its size
 * when the card knows the file (a live probe does), or that the repository ships one (a catalog card learns
 * the name when the plan probes the repository). `null` when there is nothing to say — the projector is here
 * already, the engine supplies pictures itself, or there is no projector anywhere (the badge warns then).
 * `fmtGb` is the screen's own formatter, so this module keeps no formatting of its own.
 */
export function projectorNote(card, fmtGb) {
  const s = card?.multimodal || {};
  if (s.kind === 'native_pack' || !s.understands_images || s.projector_present || !s.projector_fetchable) return null;
  const name = String(card?.projector_file || '');
  const bytes = Number(card?.projector_bytes) || 0;
  return name
    ? { key: 'models.projector_comes_with_the_download', params: { name, size: fmtGb(bytes / 1e9) } }
    : { key: 'models.projector_in_the_repository_comes_with_the_download', params: {} };
}
