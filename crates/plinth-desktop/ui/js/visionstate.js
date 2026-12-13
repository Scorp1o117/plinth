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
//   native_pack                 the pack's own files hold the tower: the engine reads pictures itself, and a missing mmproj is never a problem
//   native_pack_no_tower        the pack's own files were read and hold no tower: this pack runs text only
//   native_pack_unknown         the pack's own files could not be read: nothing is known, and nothing is assumed
//   native_pack_off             the user turned pictures off for this pack
//   text                        not a vision model
//   text_vision                 a vision model with its projector here (or the user turned images off)
//   vision_projector_available  a vision model whose repository ships one: the download brings it
//   vision_without_projector    a vision model whose repository has none: the only warning case
//
// Issue #282: a pack is never a vision pack because of its extension. `pack_vision` is what the pack's own files say
// (`tower`, `no_tower`, `unknown`); a state from an older backend that carries no `pack_vision` keeps the old answer
// as long as it says the model understands images.
//
// This module has no imports, so tools/test-vision-state.mjs loads it as a data URL.

export const VISION_STATES = ['native_pack', 'native_pack_no_tower', 'native_pack_unknown', 'native_pack_off', 'text', 'text_vision', 'vision_projector_available', 'vision_without_projector'];

/** The state of one multimodal state object, as one of [`VISION_STATES`]. */
export function visionState(state) {
  const s = state || {};
  if (s.kind === 'native_pack') {
    if (s.turned_off) return 'native_pack_off';
    // a start asks the engine for pictures: the pack's own tower, or a manual attempt by the person
    if (s.understands_images) return 'native_pack';
    if (s.pack_vision === 'no_tower') return 'native_pack_no_tower';
    return 'native_pack_unknown';
  }
  if (!s.understands_images) return 'text';
  // a choice, not a missing file: the model runs text-only on purpose, so it stays a vision model with no warning
  if (s.projector_present || s.turned_off) return 'text_vision';
  return s.projector_fetchable ? 'vision_projector_available' : 'vision_without_projector';
}

/**
 * The catalog key of the vision setting's Automatic entry. A native pack's tower is a section inside the .basalt
 * file, not an `mmproj-*.gguf` beside it, so only a GGUF row may say "use the one in the same folder". This names
 * Basalt's `.basalt` pack only (the confirmed 0.1.10 wording): a `.strata` pack reads a picture companion beside it,
 * whose own sentence is #377's to write, so that row keeps the word it had here.
 */
export function visionAutoKey(state, file = '') {
  const basaltPack = state?.kind === 'native_pack' && String(file).toLowerCase().endsWith('.basalt');
  return basaltPack ? 'hub.automatic_use_the_pack_s_own_vision' : 'hub.automatic_use_the_one_in';
}

/**
 * The catalog key of the one-word state in a model's settings summary (`hub.vision_on`, …), or `''` for a row with
 * nothing to say. For Basalt's `.basalt` pack, a pack whose own files hold no tower is not a pack the person turned
 * pictures off for: no tower is a fact about the file, off is a choice, and unknown is neither (issue #282). A
 * `.strata` pack's companion and switch stay #377's subject and keep the word they had here.
 */
export function visionSummaryKey(state, row = {}) {
  const s = visionState(state);
  const file = row.name || row.file || row.id || '';
  const basaltPack = state?.kind === 'native_pack' && String(file).toLowerCase().endsWith('.basalt');
  if (basaltPack) {
    if (s === 'native_pack') return 'hub.vision_on';
    if (s === 'native_pack_no_tower') return 'hub.vision_no_tower';
    if (s === 'native_pack_unknown') return 'hub.vision_unknown';
    if (s === 'native_pack_off') return 'hub.vision_off_2';
  }
  if (s === 'native_pack' || row.vision) return 'hub.vision_on';
  if (s === 'native_pack_unknown') return 'hub.vision_unknown';
  if (s === 'native_pack_no_tower' || s === 'native_pack_off' || row.mmproj_source === 'off') return 'hub.vision_off_2';
  return '';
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
  if (s === 'native_pack_no_tower' || s === 'native_pack_unknown' || s === 'native_pack_off') return 'task.' + s;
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
  // a pack with no tower, one nobody could read, and one the user turned off are three different facts, and none of
  // them is a missing projector file (issue #282)
  if (s === 'native_pack_no_tower') return `<span class="chip" title="${esc(t('hub.vision_state_native_pack_no_tower'))}">${ico('eye-off', true)}${t(key)}</span>`;
  if (s === 'native_pack_unknown') return `<span class="chip" title="${esc(t('hub.vision_state_native_pack_unknown'))}">${ico('eye-off', true)}${t(key)}</span>`;
  if (s === 'native_pack_off') return `<span class="chip" title="${esc(t('hub.vision_state_native_pack_off'))}">${ico('eye-off', true)}${t(key)}</span>`;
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
