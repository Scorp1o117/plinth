// Targeted i18n delta check for the #530 follow-up help copy. Verifies ONLY the added/changed keys
// in both catalogs and the Help DOM delta, without running the legacy full check-i18n group (the
// pre-existing unrelated en "studio.stop_failed" curly-quote issue is reported separately).
// Run: node --test tools/test-byok-help-round-530-i18n-delta.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const ui = new URL('../ui/', import.meta.url);
const source = (path) => readFileSync(new URL(path, ui), 'utf8');
const enRaw = source('i18n/en.json');
const zhRaw = source('i18n/zh-CN.json');
const en = JSON.parse(enRaw);
const zh = JSON.parse(zhRaw);
const deltaKeys = ['help.byok.round_title', 'help.byok.round1', 'help.byok.round2', 'help.byok.round3'];
const CJK = /[\u3400-\u9fff\uf900-\ufaff\u3000-\u303f\uff00-\uffef]/;
const TAGS = new Set(['b', 'i', 'em', 'strong', 'code', 'kbd', 'small', 'u', 'mark', 'wbr', 'br', 'span', 'p', 'ul', 'ol', 'li', 'sub', 'sup', 'main', 'h1']);

test('i18n delta: round help keys are present in both catalogs and pass the catalog copy/tag rules', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort(), 'en/zh keys match');
  for (const k of deltaKeys) {
    assert.equal(typeof en[k], 'string', `en ${k}`);
    assert.equal(typeof zh[k], 'string', `zh ${k}`);
    assert.ok(en[k].trim() && zh[k].trim(), `${k} non-empty`);
    for (const [lang, v] of [['en', en[k]], ['zh', zh[k]]]) {
      assert.doesNotMatch(v, /\{[^}]*\}/, `${lang} ${k}: no placeholders`);
      for (const m of v.matchAll(/<\/?([a-zA-Z][a-zA-Z0-9]*)((?:\s+[^>]*)?)\/?>/g)) {
        assert.ok(TAGS.has(m[1].toLowerCase()), `${lang} ${k}: tag <${m[1]}> not allowed`);
        for (const a of m[2].matchAll(/([\w:-]+)\s*=/g)) assert.ok(['class', 'id'].includes(a[1]), `${lang} ${k}: attribute ${a[1]} not allowed`);
      }
    }
    assert.doesNotMatch(en[k], /[\u2018-\u201D]/, `en ${k}: curly quotes not allowed in UI font`);
    assert.doesNotMatch(en[k], CJK, `en ${k}: no CJK`);
  }
  // Changed key: glossary.byok.long keeps the original text prefix and only appends the round note.
  const enBase = 'BYOK stores one OpenAI-compatible base URL, model ID and API key in Windows Credential Manager.';
  const zhBase = 'BYOK 把一组兼容 OpenAI 的服务基址、模型 ID 和 API 密钥保存在 Windows 凭据管理器中。';
  assert.ok(en['glossary.byok.long'].startsWith(enBase));
  assert.ok(zh['glossary.byok.long'].startsWith(zhBase));
  assert.ok(en['glossary.byok.long'].includes('Include previous round in this preview'));
  assert.ok(zh['glossary.byok.long'].includes('在本次预览中选入上一轮问答'));
  assert.ok(en['glossary.byok.long'].length > enBase.length + 100);
  assert.ok(zh['glossary.byok.long'].length > zhBase.length + 40);
});

test('i18n delta: the existing legacy en studio.stop_failed is unrelated and untouched on this baseline', () => {
  // Baseline 4d02b861 already carries i18n punctuation fix #548 (straight apostrophe).
  // Keep #534's intent: the unrelated legacy key is not modified by this BYOK help change.
  const before = "Couldn't stop the model";
  assert.equal(en['studio.stop_failed'], before, 'legacy key is not modified by this change');
  assert.ok(zh['studio.stop_failed'].length > 0);
});
