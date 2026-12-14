// The words a model card uses for a vision projector, without a window: the 0.1.5 model list said
// 缺投影文件 (no projector file) even when the repository publishes one, because the card read "the projector is
// not in this PC's files" as "the repository has none".
//
// ui/js/visionstate.js decides the state; it has no imports, so it is loaded here as a data URL the way
// tools/test-model-card-pack.mjs loads the card's pack fields. The real catalogs are loaded too, so a state
// whose words are missing from en.json or zh-CN.json fails here and not on screen.
// Run: node --test tools/test-vision-state.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const { visionState, visionTaskKey, visionBadgeHtml, projectorNote, projectorName, visionAutoKey, visionSummaryKey } = await load('js/visionstate.js');
const I = await load('js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });
const t = I.t;
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const ico = (n) => `<svg class="icon sm" data-icon="${n}"></svg>`;
const h = { t, ico, esc };

// The state a card carries for a repository whose files are not on this PC: `projector_present` is about this
// PC only, and the repository's own answer is `projector_fetchable`.
const repoProjector = (over = {}) => ({ understands_images: true, turned_off: false, projector_present: false, projector_fetchable: true, kind: 'projector', projector: null, ...over });

test('a repository that ships a projector is not "缺投影文件"', () => {
  // unsloth/Qwen3.8-27B-GGUF (mmproj-BF16.gguf, mmproj-F16.gguf), unsloth/gemma-4-26B-A4B-it-GGUF
  // (mmproj-F32/F16/BF16.gguf) and davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF (mmproj-BF16.gguf): all three are
  // vision models whose repository has the projector and whose files are not downloaded yet.
  for (const repo of ['unsloth/Qwen3.8-27B-GGUF', 'unsloth/gemma-4-26B-A4B-it-GGUF', 'davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF']) {
    const state = repoProjector();
    assert.equal(visionState(state), 'vision_projector_available', repo);
    assert.equal(visionTaskKey(state, 'text_vision'), 'task.vision_projector_available', repo);
    // the badge is information (mist), not a warning (sand), and it says what will happen
    for (const lang of ['zh-CN', 'en']) {
      I.setLanguage(lang);
      const html = visionBadgeHtml(state, h);
      assert.match(html, /class="badge mist plain"/, `${repo} ${lang}`);
      assert.doesNotMatch(html, /class="badge sand plain"/, `${repo} ${lang}`);
      assert.doesNotMatch(html, /缺投影文件/, `${repo} ${lang}`);
    }
    I.setLanguage('zh-CN');
    const zhHtml = visionBadgeHtml(state, h);
    assert.match(zhHtml, /看图模型 · 投影文件可下载/, repo);
    assert.match(zhHtml, /仓库里有投影文件/, repo);
    I.setLanguage('en');
    assert.match(visionBadgeHtml(state, h), /Vision model — projector available/, repo);
  }
});

test('only a repository with no projector at all warns', () => {
  const none = repoProjector({ projector_fetchable: false });
  assert.equal(visionState(none), 'vision_without_projector');
  assert.equal(visionTaskKey(none, 'text_vision'), 'task.vision_without_projector');
  for (const lang of ['zh-CN', 'en']) {
    I.setLanguage(lang);
    assert.match(visionBadgeHtml(none, h), /class="badge sand plain"/, lang);
  }
  I.setLanguage('zh-CN');
  assert.match(visionBadgeHtml(none, h), /看图模型 · 缺投影文件/);
  I.setLanguage('en');
  assert.match(visionBadgeHtml(none, h), /Vision model — no projector file/);
});

test('a projector that is here, a native pack and a text model keep their own words', () => {
  const here = repoProjector({ projector_present: true, projector_fetchable: false });
  assert.equal(visionState(here), 'text_vision');
  assert.equal(visionTaskKey(here, null), 'task.text_vision');
  assert.match(visionBadgeHtml(here, h), /class="chip".*data-icon="eye"/, 'a present projector is a capability, not a notice');
  // the user turned vision off: a choice, so no warning
  assert.equal(visionState(repoProjector({ turned_off: true })), 'text_vision');
  // a native pack reads pictures through the engine: a missing mmproj is never a problem
  const pack = { understands_images: true, turned_off: false, projector_present: false, projector_fetchable: false, kind: 'native_pack', projector: null };
  assert.equal(visionState(pack), 'native_pack');
  assert.equal(visionTaskKey(pack, null), 'task.text_vision');
  assert.match(visionBadgeHtml(pack, h), /class="chip"/);
  // a text model
  const text = { understands_images: false, turned_off: false, projector_present: false, projector_fetchable: false, kind: 'projector', projector: null };
  assert.equal(visionState(text), 'text');
  assert.equal(visionTaskKey(text, null), 'task.text');
  assert.match(visionBadgeHtml(text, h), /data-icon="eye-off"/);
  // no state at all (a card from an older backend): the card's task word stands
  assert.equal(visionState(null), 'text');
  assert.equal(visionTaskKey(null, 'text_vision'), 'task.text_vision');
});

test('the card says which projector file comes with the download', () => {
  const fmtGb = (n) => (n < 1 ? `${Math.round(n * 1024)} MB` : `${n.toFixed(1)} GB`);
  // a card carries the state under `multimodal` and the file the repository ships under `projector_file`
  const card = (state, over = {}) => ({ multimodal: state, ...over });
  // a live probe knows the file: name and size from the repository listing
  const probe = card(repoProjector(), { projector_file: 'mmproj-BF16.gguf', projector_bytes: 931146432 });
  assert.deepEqual(projectorNote(probe, fmtGb), { key: 'models.projector_comes_with_the_download', params: { name: 'mmproj-BF16.gguf', size: '953 MB' } });
  // the same card drawn from the catalog snapshot does not know the name yet
  assert.deepEqual(projectorNote(card(repoProjector()), fmtGb), { key: 'models.projector_in_the_repository_comes_with_the_download', params: {} });
  // nothing to say: the projector is here, the engine reads pictures itself, or there is none (the badge warns)
  assert.equal(projectorNote(card(repoProjector({ projector_present: true })), fmtGb), null);
  assert.equal(projectorNote(card(repoProjector({ kind: 'native_pack' })), fmtGb), null);
  assert.equal(projectorNote(card(repoProjector({ projector_fetchable: false })), fmtGb), null);
  assert.equal(projectorNote(card({ understands_images: false }), fmtGb), null);
  assert.equal(projectorNote(null, fmtGb), null);
  // the two keys exist in both catalogs with their parameters
  for (const cat of [en, zh]) {
    assert.ok(cat['models.projector_comes_with_the_download']?.includes('{name}'), 'name parameter');
    assert.ok(cat['models.projector_comes_with_the_download']?.includes('{size}'), 'size parameter');
    assert.ok(cat['models.projector_in_the_repository_comes_with_the_download'], 'the unnamed projector line');
  }
});

test('a row that cannot name its projector never shows the word null', () => {
  // issue #104 item 2: the vision setting printed "null (file not found)" because the row's id came from stripping the
  // library path off a file the launch resolved elsewhere. The id is fixed in the backend; this is the screen's own guard.
  assert.equal(projectorName('o/repo/main/mmproj-F16.gguf'), 'mmproj-F16.gguf');
  for (const missing of [null, undefined, '']) assert.equal(projectorName(missing), '', String(missing));
  // the two catalog sentences a missing chosen projector uses carry the file's name, and neither says null
  for (const cat of [en, zh]) {
    assert.ok(cat['hub.file_not_found']?.includes('{mmproj}'), 'the chosen entry names the file');
    assert.ok(cat['hub.chosen_projector_not_here']?.includes('{mmproj}'), 'the hint names the file');
    assert.doesNotMatch(cat['hub.chosen_projector_not_here'], /null/, 'no placeholder leaks the word null');
  }
});

test('a native pack never says its pictures come from the same folder, and no tower is not "off"', () => {
  // A pack's tower is a section inside the .basalt file (issue #282's own fact), never an mmproj-*.gguf beside it,
  // so the Automatic entry of the setting cannot borrow the GGUF row's "use the one in the same folder" sentence,
  // and the settings summary cannot call a pack that was built without a tower "turned off".
  const packTower = { understands_images: true, turned_off: false, projector_present: false, projector_fetchable: false, kind: 'native_pack', pack_vision: 'tower', projector: null };
  const packNoTower = { ...packTower, understands_images: false, pack_vision: 'no_tower' };
  const packOff = { ...packTower, understands_images: false, turned_off: true, pack_vision: 'tower' };
  const packUnknown = { ...packTower, understands_images: false, pack_vision: 'unknown' };
  const gguf = repoProjector();
  assert.equal(typeof visionAutoKey, 'function', 'the Automatic entry needs one decision for both routes');
  assert.equal(typeof visionSummaryKey, 'function', 'the summary needs one decision for no tower, unknown and off');
  // the GGUF row keeps the sentence it had
  assert.equal(visionAutoKey(gguf, 'model.gguf'), 'hub.automatic_use_the_one_in');
  // a pack's own tower, no tower, an unread pack and the person's off are four answers
  assert.equal(visionState(packTower), 'native_pack');
  assert.equal(visionAutoKey(packTower, 'qwen4.basalt'), 'hub.automatic_use_the_pack_s_own_vision');
  assert.equal(visionAutoKey(packNoTower, 'qwen4.basalt'), 'hub.automatic_use_the_pack_s_own_vision', 'no tower still reads the pack, not a folder');
  assert.equal(visionAutoKey(packOff, 'qwen4.basalt'), 'hub.automatic_use_the_pack_s_own_vision', 'off does not change where the tower would be');
  // a .strata pack reads a picture companion beside it; that row is #377's and keeps the word it had here
  assert.equal(visionAutoKey({ ...packTower }, 'model.strata'), 'hub.automatic_use_the_one_in', 'a Strata pack is not renamed here');
  for (const cat of [en, zh]) {
    assert.ok(cat['hub.automatic_use_the_pack_s_own_vision'], 'the pack sentence exists in both catalogs');
    assert.doesNotMatch(cat['hub.automatic_use_the_pack_s_own_vision'], /same folder|同一个文件夹/, 'a pack has no folder to share');
    assert.match(cat['hub.automatic_use_the_pack_s_own_vision'], /pack|包/, 'the sentence names the pack');
  }
  assert.equal(visionSummaryKey(packTower, { name: 'qwen4.basalt' }), 'hub.vision_on');
  assert.equal(visionSummaryKey(packNoTower, { name: 'qwen4.basalt' }), 'hub.vision_no_tower');
  assert.equal(visionSummaryKey(packUnknown, { name: 'qwen4.basalt' }), 'hub.vision_unknown');
  assert.equal(visionSummaryKey(packOff, { name: 'qwen4.basalt' }), 'hub.vision_off_2');
  // the Strata no-tower/off rows keep the words they had (no overlap with #377)
  assert.equal(visionSummaryKey(packNoTower, { name: 'model.strata' }), 'hub.vision_off_2');
  assert.equal(visionSummaryKey(packOff, { name: 'model.strata' }), 'hub.vision_off_2');
  for (const cat of [en, zh]) {
    assert.ok(cat['hub.vision_no_tower'], 'the no-tower word exists in both catalogs');
    assert.notEqual(cat['hub.vision_no_tower'], cat['hub.vision_off_2'], 'no tower is not the person turning pictures off');
    assert.doesNotMatch(cat['hub.vision_no_tower'], /off|已关/, 'no tower is a fact about the pack, not a switch');
  }
  // the GGUF row keeps its own summary: a projector here is on, the person's off is off
  assert.equal(visionSummaryKey(gguf, { name: 'model.gguf', vision: true, mmproj_source: 'folder' }), 'hub.vision_on');
  assert.equal(visionSummaryKey(repoProjector({ turned_off: true, understands_images: true }), { vision: false, mmproj_source: 'off' }), 'hub.vision_off_2');
  assert.equal(visionSummaryKey({ understands_images: false, kind: 'projector' }, { vision: false, mmproj_source: 'none' }), '');
});
