// Issue #282: a native Basalt pack carries its vision tower inside the pack, and the start used to say nothing about
// `vision`, so the engine answered text only while every screen still said the model could see.
//
// What is pinned here is the screen half of the fix, in both languages:
//  * a pack is never a vision pack because of its extension: the pack's own files say `tower`, `no_tower` or
//    `unknown`, and the user's own "off" is a fourth, different answer;
//  * the request and what the engine of a run says are two facts: a fake backend that answers `text`, one that
//    answers `text` + `image`, and one that answers nothing at all are three different lines, and "unknown" is never
//    worded as "on" or as "text only".
//
// ui/js/visionstate.js has no imports, so it is loaded as a data URL (the way tools/test-vision-state.mjs does);
// ui/js/screens/prepare.js is loaded with the DOM and Tauri stubs tools/test-prepare-plan.mjs uses.
// Run: node --test tools/test-vision-pack-282.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const el = {
  innerHTML: '', children: [], append() {}, matches: () => false, hidePopover() {}, showPopover() {},
  querySelectorAll: () => [], querySelector: () => null, setAttribute() {}, closest: () => null,
};
globalThis.window = { addEventListener() {}, matchMedia: () => ({ matches: false }), __TAURI__: { event: { listen: async () => () => {} }, core: { invoke: async () => ({}) } } };
globalThis.document = {
  addEventListener() {},
  createElement: () => ({ animate: () => ({ finished: Promise.resolve() }), remove() {}, classList: { add() {}, remove() {} } }),
  querySelector: () => el,
  querySelectorAll: () => [],
  documentElement: { dataset: {}, style: { setProperty() {} } },
};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.location = { hash: '' };

const { visionState, visionBadgeHtml, visionTaskKey, VISION_STATES } = await load('js/visionstate.js');
// The real i18n module (the one prepare.js imports too), so the catalogs reach every screen module in this test.
const I = await import('../ui/js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });
const t = I.t;
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const ico = (n) => `<svg class="icon sm" data-icon="${n}"></svg>`;
const h = { t, ico, esc };

const prepare = await import('../ui/js/screens/prepare.js');

const LANGS = ['zh-CN', 'en'];
const forLang = (lang, fn) => { I.setLanguage(lang); return fn(); };

/** A native pack state as the backend sends it: `pack_vision` is what the pack's own files say. */
const pack = (packVision, over = {}) => ({ understands_images: packVision === 'tower', turned_off: false, projector_present: false, projector_fetchable: false, kind: 'native_pack', projector: null, pack_vision: packVision, ...over });

test('a pack is never a vision pack because of its extension: four different answers', () => {
  assert.deepEqual(VISION_STATES.slice(0, 4), ['native_pack', 'native_pack_no_tower', 'native_pack_unknown', 'native_pack_off']);
  assert.equal(visionState(pack('tower')), 'native_pack');
  assert.equal(visionState(pack('no_tower')), 'native_pack_no_tower');
  assert.equal(visionState(pack('unknown')), 'native_pack_unknown');
  // the user's own choice is on top of the pack's fact, and it wins
  assert.equal(visionState(pack('tower', { understands_images: false, turned_off: true })), 'native_pack_off');
  // a manual attempt asks for pictures whatever the pack says
  assert.equal(visionState(pack('unknown', { understands_images: true })), 'native_pack');
  // a state from an older backend keeps its old answer only while it says the model understands images
  assert.equal(visionState({ kind: 'native_pack', understands_images: true }), 'native_pack');
  assert.equal(visionState({ kind: 'native_pack', understands_images: false }), 'native_pack_unknown');
  // none of the four is ever a missing-projector warning
  for (const s of ['tower', 'no_tower', 'unknown']) {
    assert.doesNotMatch(visionBadgeHtml(pack(s), h), /class="badge sand plain"/, s);
  }
});

test('the four pack answers are worded apart in both languages', () => {
  const words = {
    native_pack: ['task.text_vision', 'hub.vision_state_native_pack'],
    native_pack_no_tower: ['task.native_pack_no_tower', 'hub.vision_state_native_pack_no_tower'],
    native_pack_unknown: ['task.native_pack_unknown', 'hub.vision_state_native_pack_unknown'],
    native_pack_off: ['task.native_pack_off', 'hub.vision_state_native_pack_off'],
  };
  for (const [state, keys] of Object.entries(words)) {
    for (const lang of LANGS) {
      forLang(lang, () => {
        for (const k of keys) assert.ok(t(k), `${lang} ${state} ${k}`);
        assert.match(visionBadgeHtml(pack(state === 'native_pack' ? 'tower' : state === 'native_pack_off' ? 'tower' : state.slice('native_pack_'.length), state === 'native_pack_off' ? { understands_images: false, turned_off: true } : {}), h), new RegExp(esc(t(keys[0])).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), `${lang} ${state}`);
      });
    }
  }
  // unknown is never worded as "text only", and no tower is never worded as a vision pack
  for (const lang of LANGS) {
    forLang(lang, () => {
      assert.notEqual(t('task.native_pack_unknown'), t('task.text_only'), lang);
      assert.notEqual(t('task.native_pack_no_tower'), t('task.text_vision'), lang);
      assert.notEqual(t('task.native_pack_unknown'), t('task.native_pack_no_tower'), lang);
      assert.notEqual(t('task.native_pack_off'), t('task.native_pack_no_tower'), lang);
    });
  }
});

test('a fake backend that answers text, image or nothing words the run line differently', () => {
  // The three `/v1/models` bodies a fake backend can answer, and the run they produce (`plinth_engines::modality`).
  const fakeBackends = [
    { name: 'text', body: { object: 'list', data: [{ id: 'alias', architecture: { input_modalities: ['text'] } }] }, engine: 'text' },
    { name: 'image', body: { object: 'list', data: [{ id: 'alias', architecture: { input_modalities: ['text', 'image'] } }] }, engine: 'text_and_images' },
    { name: 'unknown', body: { object: 'list', data: [{ id: 'alias', object: 'model' }] }, engine: 'unknown' },
  ];
  const seen = { 'zh-CN': new Set(), en: new Set() };
  for (const b of fakeBackends) {
    const plan = { multimodal: pack('tower'), run_vision: { requested: true, engine: b.engine } };
    for (const lang of LANGS) {
      forLang(lang, () => {
        const line = prepare.runVisionText(plan.run_vision);
        assert.ok(line && line.length > 0, `${lang} ${b.name}`);
        seen[lang].add(line);
        // the run's answer is its own line, and it is drawn beside the request, never instead of it
        const html = prepare.multimodalHtml(plan);
        assert.match(html, new RegExp(esc(line).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), `${lang} ${b.name}`);
        assert.match(html, new RegExp(esc(t('task.text_vision')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), `${lang} ${b.name}: the request is still shown`);
      });
    }
  }
  for (const lang of LANGS) {
    assert.equal(seen[lang].size, 3, `${lang}: the three answers are three different lines: ${[...seen[lang]].join(' | ')}`);
  }
  for (const lang of LANGS) {
    forLang(lang, () => {
      // unknown is never worded as "on" or as "text only"
      const unknown = prepare.runVisionText({ requested: true, engine: 'unknown' });
      assert.notEqual(unknown, prepare.runVisionText({ requested: true, engine: 'text' }), lang);
      assert.notEqual(unknown, prepare.runVisionText({ requested: true, engine: 'text_and_images' }), lang);
      assert.ok(en['prepare.run_vision_unknown'] && zh['prepare.run_vision_unknown'], lang);
    });
  }
});

test('a plan with no run of its own says the run is not known, in both languages', () => {
  for (const lang of LANGS) {
    forLang(lang, () => {
      const html = prepare.multimodalHtml({ multimodal: pack('tower'), run_vision: { requested: true, engine: 'unknown' } });
      assert.match(html, new RegExp(esc(t('prepare.run_vision_unknown')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), lang);
      // a pack nobody could read is not a text-only pack on the prepare page either
      const blind = prepare.multimodalHtml({ multimodal: pack('unknown') });
      assert.match(blind, new RegExp(esc(t('task.native_pack_unknown')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), lang);
      // and an explicit "off" keeps its own words
      const off = prepare.multimodalHtml({ multimodal: pack('tower', { understands_images: false, turned_off: true }) });
      assert.match(off, new RegExp(esc(t('task.native_pack_off')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), lang);
    });
  }
  assert.equal(visionTaskKey(pack('no_tower'), null), 'task.native_pack_no_tower');
  assert.equal(visionTaskKey(pack('unknown'), null), 'task.native_pack_unknown');
  assert.equal(visionTaskKey(pack('tower', { understands_images: false, turned_off: true }), null), 'task.native_pack_off');
});
