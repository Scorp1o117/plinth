// Issue #389 prepare-page qeng_unsupported structured-cause contract (offline synthetic frontend test).
//
// Mirrors the real `prepare_plan` plain serialization shape: `{ code:'qeng_unsupported', params:{engine,reason} }`
// plus the optional top-level `cause` preserving only the native-only Strata code with empty params. This is a
// synthetic contract test: the Rust serialization test source covers the backend side separately, and no real
// library, model, engine, GUI or network is involved. The four explicit native structured causes use the
// independent prepare-check key, while the shared lib_strata_refused key stays unchanged for its other caller.
//
// Run only this file: node --test tools/test-389-prepare-qeng-cause-contract.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, innerHTML: '', textContent: '',
  append() {}, remove() {}, animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
  focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
});
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: false });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = () => 1;
globalThis.cancelAnimationFrame = () => {};
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } }, hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: fakeEl, body: fakeEl(),
  getElementById: () => null,
};
globalThis.location = { hash: '#/prepare' };

const i18n = await import('../ui/js/i18n.js');
i18n.setCatalogs({ en, 'zh-CN': zh });
const { msgText, setLanguage, t, escHtml, parseCoded } = i18n;
const { errorBlock } = await import('../ui/js/util.js');
const { prepareQengError } = await import('../ui/js/prepare-guidance.js');
const { PLAN_ERROR_ACTIONS } = await import('../ui/js/screens/prepare.js');

const RAW_REASON = 'RAW_ENGINE_REFUSAL_MARKER: the Strata engine refused this native pack.';
const PREPARE_CHECK_CODES = [
  'strata_ple_missing',
  'strata_tokenizer_missing',
  'strata_shape_unsupported',
  'strata_sidecar_only',
];
const LEGACY_CAUSE_CODES = ['strata_sidecar_chosen'];
const NATIVE_CODES = [...PREPARE_CHECK_CODES, ...LEGACY_CAUSE_CODES];
const PREPARE_CHECK_CODE = 'strata_prepare_unconfirmed';
const serializedQeng = (causeCode, next = undefined, causeParams = {}) => {
  const obj = {
    code: 'qeng_unsupported',
    params: { engine: 'Strata', reason: RAW_REASON },
    ...(causeCode ? { cause: { code: causeCode, params: causeParams } } : {}),
    ...(next ? { next } : {}),
  };
  // Passing through the same parser the frontend uses for backend JSON strings checks the wire shape too.
  return parseCoded(JSON.stringify(obj));
};

test('serialized native cause is displayed with neutral bilingual wording, raw error kept, no extra paths or companion claims', () => {
  for (const causeCode of NATIVE_CODES) {
    // Even if a synthetic cause carried path/companion params, the display copy must not forward them.
    const withLeakedParams = { package: 'C:/secret/path/pack.strata', PLE: 'Qwen4-35B-A3B-PLE-Q4.gguf', tokenizer: 'tokenizer/tokenizer.json' };
    const err = serializedQeng(causeCode, undefined, withLeakedParams);
    const before = JSON.stringify(err);
    for (const lang of ['en', 'zh-CN']) {
      setLanguage(lang);
      const out = prepareQengError(err);
      assert.notEqual(out, err, `${lang} ${causeCode}: display copy produced`);
      assert.equal(JSON.stringify(err), before, `${lang} ${causeCode}: input not mutated`);
      assert.equal(out.code, 'qeng_unsupported');
      assert.deepEqual(out.params, { engine: 'Strata', reason: RAW_REASON });
      const expectedCauseCode = PREPARE_CHECK_CODES.includes(causeCode) ? PREPARE_CHECK_CODE : 'lib_strata_refused';
      assert.deepEqual(out.cause, { code: expectedCauseCode, params: {} });
      assert.ok(!('next' in out), `${lang} ${causeCode}: real plain serialization has no next and none is invented`);
      const html = errorBlock(out, PLAN_ERROR_ACTIONS);
      assert.ok(html.includes(escHtml(t('msg.qeng_unsupported.what', { engine: 'Strata' }))), `${lang}: wrapper heading kept`);
      assert.ok(html.includes(escHtml(RAW_REASON)), `${lang}: raw original error stays visible`);
      assert.ok(html.includes(escHtml(msgText({ code: expectedCauseCode, params: {} }))), `${lang}: ${expectedCauseCode} cause shown`);
      if (expectedCauseCode === PREPARE_CHECK_CODE) {
        assert.ok(!html.includes(escHtml(msgText({ code: 'lib_strata_refused', params: {} }))), `${lang}: shared wording not substituted for native prepare causes`);
      } else {
        assert.ok(html.includes(escHtml(msgText({ code: 'lib_strata_refused', params: {} }))), `${lang}: legacy compatibility mapping kept`);
      }
      assert.doesNotMatch(html, /Switch to llama\.cpp|换用 llama\.cpp/, `${lang}: no llama.cpp action invented`);
      assert.ok(!html.includes('data-action="choose-file"'), `${lang}: no choose-file action without next`);
      assert.ok(!html.includes('C:/secret/path/pack.strata'), `${lang}: cause path parameter not exposed`);
      assert.ok(!html.includes('Qwen4-35B-A3B-PLE-Q4.gguf'), `${lang}: guessed Qwen4 companion not shown as confirmed`);
      assert.ok(!html.includes('strata_ple_missing'), `${lang}: raw cause code is not rendered as UI text`);
      assert.doesNotMatch(html, /per-layer token table|Qwen4 companion|Qwen4 所需的配套文件|逐层 token 表/i, `${lang}: no guessed Qwen4 companion requirement presented as fact`);
      assert.doesNotMatch(html, /Inkling 2 native pack|已识别为 Inkling 2|preview only|仅预览/i, `${lang}: no filename-based family guess`);
    }
  }
  setLanguage('en');
  const newEn = en['msg.strata_prepare_unconfirmed'];
  const newZh = zh['msg.strata_prepare_unconfirmed'];
  assert.ok(typeof newEn === 'string' && typeof newZh === 'string', 'independent bilingual prepare-check key exists');
  assert.match(newEn, /preparation check did not pass/i);
  assert.match(newEn, /did not verify the model family or companion relationship/i);
  assert.match(newEn, /model publisher's companion requirements/i);
  assert.match(newZh, /准备检查未通过/);
  assert.match(newZh, /未核实模型族群与配套关系/);
  assert.match(newZh, /模型发布方.*配套要求/);
  assert.doesNotMatch(newEn, /Qwen4|download|does not accept/i);
  assert.doesNotMatch(newZh, /Qwen4|下载|不接受/);
  assert.match(en['msg.lib_strata_refused'], /may not be the verified Qwen4-35B-A3B/i);
  assert.match(zh['msg.lib_strata_refused'], /可能不是已验证的 Qwen4-35B-A3B/);
});

test('prepare check wording keeps the raw error and concrete missing-file evidence', () => {
  const rawMissing = 'The PLE table (Qwen4-35B-A3B-PLE-Q4.gguf or Qwen4-35B-A3B-PLE-Q8_0.gguf) is missing: Plinth looked at C:/synthetic/fixture/model.strata.';
  const err = parseCoded(JSON.stringify({
    code: 'qeng_unsupported',
    params: { engine: 'Strata', reason: rawMissing },
    cause: { code: 'strata_ple_missing', params: {} },
  }));
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const out = prepareQengError(err);
    assert.deepEqual(out.cause, { code: PREPARE_CHECK_CODE, params: {} });
    assert.equal(out.params.reason, rawMissing, `${lang}: raw original error unchanged`);
    const html = errorBlock(out, PLAN_ERROR_ACTIONS);
    assert.ok(html.includes(escHtml(rawMissing)), `${lang}: concrete missing-file evidence stays visible`);
    assert.ok(html.includes(escHtml(msgText({ code: PREPARE_CHECK_CODE, params: {} }))), `${lang}: independent prepare-check wording shown`);
    assert.ok(!html.includes(escHtml(msgText({ code: 'lib_strata_refused', params: {} }))), `${lang}: shared wording is not substituted for the four native causes`);
  }
  setLanguage('en');
});

test('structured native cause replaces only the inapplicable llama.cpp action and preserves other valid actions in place', () => {
  const err = serializedQeng('strata_shape_unsupported', [
    { key: 'act.switch_llamacpp', action: 'choose_file' },
    { key: 'act.open_logs', action: 'open_logs' },
    { key: 'act.open_model_folder', action: 'open_model_folder' },
  ]);
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const out = prepareQengError(err);
    assert.deepEqual(out.next, [
      { key: 'act.choose_other_model', action: 'choose_file' },
      { key: 'act.open_logs', action: 'open_logs' },
      { key: 'act.open_model_folder', action: 'open_model_folder' },
    ]);
    assert.deepEqual(err.next.map((n) => n.key), ['act.switch_llamacpp', 'act.open_logs', 'act.open_model_folder'], `${lang}: input action list unchanged`);
    const html = errorBlock(out, PLAN_ERROR_ACTIONS);
    assert.doesNotMatch(html, /Switch to llama\.cpp|换用 llama\.cpp/, `${lang}: llama.cpp action replaced`);
    assert.match(html, /data-action="choose-file"/, `${lang}: choose another model action offered`);
    assert.ok(html.includes(escHtml(t('act.choose_other_model'))), `${lang}: choose-other-model label localized`);
    assert.equal((html.match(/data-action="open-logs"/g) || []).length, 1, `${lang}: open-logs preserved once`);
    assert.equal((html.match(/data-action="prep-open-folder"/g) || []).length, 1, `${lang}: open model folder preserved once`);
    assert.ok(html.includes(escHtml(RAW_REASON)), `${lang}: raw error still visible`);
  }
  // If choose-other-model is already present, replacing the switch does not duplicate it.
  const already = serializedQeng('strata_sidecar_only', [
    { key: 'act.switch_llamacpp', action: 'choose_file' },
    { key: 'act.choose_other_model', action: 'choose_file' },
  ]);
  const deduped = prepareQengError(already);
  assert.deepEqual(deduped.next, [{ key: 'act.choose_other_model', action: 'choose_file' }]);
  setLanguage('en');
});

test('counterexamples: no structured cause keeps original behavior even when English reason text or params look Strata/Inkling/Qwen4/.strata', () => {
  const traps = [
    serializedQeng(null, [{ key: 'act.switch_llamacpp', action: 'choose_file' }]),
    parseCoded(JSON.stringify({
      code: 'qeng_unsupported',
      params: { engine: 'Strata', reason: `${RAW_REASON} Inkling 2 Qwen4-35B-A3B-PLE-Q4.gguf tokenizer/tokenizer.json`, file: 'C:/synthetic/Inkling/model.strata', format: 'strata' },
      next: [{ key: 'act.switch_llamacpp', action: 'choose_file' }],
    })),
    serializedQeng('unsupported', [{ key: 'act.switch_llamacpp', action: 'choose_file' }]),
    serializedQeng('strata_no_ple_source', [{ key: 'act.switch_llamacpp', action: 'choose_file' }]),
  ];
  for (const err of traps) {
    for (const lang of ['en', 'zh-CN']) {
      setLanguage(lang);
      assert.equal(prepareQengError(err), err, `${lang}: no structured native cause means no substring/filename gate`);
      const html = errorBlock(prepareQengError(err), PLAN_ERROR_ACTIONS);
      assert.ok(html.includes(escHtml(err.params.reason)), `${lang}: raw original error remains visible`);
      assert.match(html, lang === 'en' ? /Switch to llama\.cpp/ : /换用 llama\.cpp/, `${lang}: existing valid action preserved unchanged`);
      assert.ok(!html.includes(escHtml(msgText({ code: 'lib_strata_refused' }))), `${lang}: neutral native cause is not injected`);
      assert.ok(!html.includes(escHtml(msgText({ code: PREPARE_CHECK_CODE, params: {} }))), `${lang}: independent prepare-check cause is not injected`);
    }
  }
  const otherEngine = parseCoded(JSON.stringify({
    code: 'qeng_unsupported',
    params: { engine: 'Basalt', reason: RAW_REASON },
    cause: { code: 'strata_ple_missing', params: {} },
    next: [{ key: 'act.switch_llamacpp', action: 'choose_file' }],
  }));
  assert.equal(prepareQengError(otherEngine), otherEngine, 'other engines are never rewritten');
  setLanguage('en');
});

test('native cause without a llama.cpp action keeps the supplied actions and does not invent buttons', () => {
  const supplied = [
    { key: 'act.open_logs', action: 'open_logs' },
    { key: 'act.choose_ple', action: 'choose_ple' },
  ];
  const err = serializedQeng('strata_ple_missing', supplied);
  const out = prepareQengError(err);
  assert.equal(out.next, err.next, 'no switch action means the next list is preserved by identity and no action is added');
  assert.deepEqual(out.next, supplied);
  const html = errorBlock(out, PLAN_ERROR_ACTIONS);
  assert.ok(html.includes('data-action="open-logs"'));
  assert.ok(html.includes('data-action="prep-choose-ple"'));
  assert.equal(html.includes('data-action="choose-file"'), false);
  assert.ok(html.includes(escHtml(msgText({ code: PREPARE_CHECK_CODE, params: {} }))));
  assert.ok(!html.includes(escHtml(msgText({ code: 'lib_strata_refused', params: {} }))));
});

test('ApiError receives the real plain serialization shape and prepare.js displays the neutral cause', async () => {
  const { ApiError } = await import('../ui/js/api.js');
  const raw = JSON.stringify({
    code: 'qeng_unsupported',
    params: { engine: 'Strata', reason: RAW_REASON },
    cause: { code: 'strata_ple_missing', params: {} },
  });
  const error = new ApiError(raw);
  const obj = error.coded;
  assert.deepEqual(obj, {
    code: 'qeng_unsupported',
    params: { engine: 'Strata', reason: RAW_REASON },
    cause: { code: 'strata_ple_missing', params: {} },
    next: [],
  });
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    const out = prepareQengError(obj);
    assert.deepEqual(out.cause, { code: PREPARE_CHECK_CODE, params: {} });
    const html = errorBlock(out, PLAN_ERROR_ACTIONS);
    assert.ok(html.includes(escHtml(RAW_REASON)), `${lang}: real ApiError raw reason stays visible`);
    assert.ok(html.includes(escHtml(msgText({ code: PREPARE_CHECK_CODE, params: {} }))), `${lang}: independent prepare-check cause shown`);
    assert.ok(!html.includes(escHtml(msgText({ code: 'lib_strata_refused', params: {} }))), `${lang}: shared wording not used for this native cause`);
    assert.match(html, /data-action="report-issue"/, `${lang}: report action remains`);
    assert.doesNotMatch(html, /Switch to llama\.cpp|换用 llama\.cpp/, `${lang}: real plain shape has no next and no llama.cpp action`);
    assert.doesNotMatch(html, /Qwen4-35B-A3B-PLE-Q4\.gguf|tokenizer\/tokenizer\.json/, `${lang}: no guessed companion files shown`);
  }
  setLanguage('en');
});
