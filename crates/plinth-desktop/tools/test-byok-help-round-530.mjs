// #530 follow-up: bilingual BYOK help for optional previous-round selection, plus the targeted
// i18n delta checks for the added/changed keys. Synthetic DOM only; no network, host, real
// profile, credential, environment variable or service is read.
// Run: node --test tools/test-byok-help-round-530.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const ui = new URL('../ui/', import.meta.url);
const source = (path) => readFileSync(new URL(path, ui), 'utf8');
const en = JSON.parse(source('i18n/en.json'));
const zh = JSON.parse(source('i18n/zh-CN.json'));
const js = (name) => new URL('js/' + name, ui).href;

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s) };
globalThis.location = { hash: '#/help' };

function fakeEl(extra = {}) {
  return {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, hidden: false,
    offsetParent: null,
    append() {}, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
}

const helpView = fakeEl({ id: 'help-view' });
const helpInput = fakeEl({ id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0, setSelectionRange() {} });
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '[data-view=help]') return helpView;
    if (sel === '#help-q') return helpInput;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => id === 'help-q' ? helpInput : null,
};
globalThis.window.__TAURI__ = {
  core: { invoke: async () => ({ settings: {} }) },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
await import(js('util.js'));
await import(js('routes.js'));
const store = await import(js('store.js'));
const help = await import(js('screens/help.js'));
store.S.settings = { onboarding: { done: true, step: 0, choices: {} }, chat: {}, update_mode: 'auto' };

const roundKeys = ['help.byok.round_title', 'help.byok.round1', 'help.byok.round2', 'help.byok.round3'];
const deltaKeys = [...roundKeys, 'glossary.byok.long'];
// Actual #530 UI labels (from the 530 d86efa84 UI copy), checked as literals because 530 is not merged here.
const labelEnInclude = 'Include previous round in this preview';
const labelEnPreview = 'Preview this round';
const labelZhInclude = '在本次预览中选入上一轮问答';
const labelZhPreview = '预览本轮内容';

test('i18n delta: new and changed bilingual BYOK help keys exist, match, and pass catalog copy rules', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort(), 'catalog keys match');
  const CJK = /[\u3400-\u9fff\uf900-\ufaff\u3000-\u303f\uff00-\uffef]/;
  for (const key of deltaKeys) {
    assert.equal(typeof en[key], 'string', `en ${key}`);
    assert.equal(typeof zh[key], 'string', `zh ${key}`);
    assert.ok(en[key].trim(), `en ${key} non-empty`);
    assert.ok(zh[key].trim(), `zh ${key} non-empty`);
    assert.doesNotMatch(en[key], CJK, `en ${key} has CJK`);
    assert.doesNotMatch(en[key], /[\u2018-\u201D]/, `en ${key} has curly quotes`);
    assert.doesNotMatch(en[key], /<\/?(?:button|input|select|textarea|script|style)\b/i, `en ${key} has a control tag`);
    assert.doesNotMatch(zh[key], /<\/?(?:button|input|select|textarea|script|style)\b/i, `zh ${key} has a control tag`);
    assert.doesNotMatch(en[key], /\{[^}]*\}/, `en ${key} has an unexpected template placeholder`);
    assert.doesNotMatch(zh[key], /\{[^}]*\}/, `zh ${key} has an unexpected template placeholder`);
  }
  // The pre-existing glossary entry keeps its original setup/limit wording and gains only the round note.
  for (const re of [/offline/i, /Windows Credential Manager/, /quota/i, /cost money/i, /provider's records/i]) {
    assert.match(en['glossary.byok.long'], re);
  }
  for (const re of [/不联网/, /Windows 凭据管理器/, /额度/, /费用/, /服务商记录/]) {
    assert.match(zh['glossary.byok.long'], re);
  }
  assert.ok(en['glossary.byok.long'].includes(labelEnInclude));
  assert.ok(zh['glossary.byok.long'].includes(labelZhInclude));
  // Original setup guide keys remain present with the same real flow labels.
  assert.ok(en['help.byok.step1'].includes(en['byok.manage']));
  assert.ok(en['help.byok.step2'].includes(en['chat.target_preview']));
  assert.ok(en['help.byok.step4'].includes(en['chat.turn_review']));
  assert.ok(zh['help.byok.step1'].includes(zh['byok.manage']));
  assert.ok(zh['help.byok.step2'].includes(zh['chat.target_preview']));
  assert.ok(zh['help.byok.step4'].includes(zh['chat.turn_review']));
});

test('round help copy states explicit-only previous Q&A, one combined user message, this-preview-only clearing, and no service-memory assumption', () => {
  const enJoin = roundKeys.map((k) => en[k]).join(' ');
  const zhJoin = roundKeys.map((k) => zh[k]).join(' ');

  // Actual 530 UI labels are quoted accurately.
  assert.ok(enJoin.includes(`"${labelEnInclude}"`));
  assert.ok(enJoin.includes(`"${labelEnPreview}"`));
  assert.ok(zhJoin.includes(`“${labelZhInclude}”`));
  assert.ok(zhJoin.includes(`“${labelZhPreview}”`));

  // Explicit selection only; default has no previous round.
  assert.match(enJoin, /Nothing from earlier rounds is added by default/i);
  assert.match(enJoin, /only when you actively tick that box/i);
  assert.match(zhJoin, /默认不夹带任何上一轮内容/);
  assert.match(zhJoin, /只有你主动勾选/);
  // Previous question + its complete reply + current text become one user message; not separate messages.
  assert.match(enJoin, /previous question and its complete reply/i);
  assert.match(enJoin, /current text/i);
  assert.match(enJoin, /one single user message/i);
  assert.match(enJoin, /not sent as separate messages/i);
  assert.match(enJoin, /one HTTPS POST carries only the text shown for this round/i);
  assert.match(zhJoin, /上一轮的问题和完整回答/);
  assert.match(zhJoin, /拼成一条用户消息/);
  assert.match(zhJoin, /不会作为多条消息发送/);
  assert.match(zhJoin, /只包含本轮预览和确认框里显示的那一条文本/);
  // Editing invalidates the preview; a fresh preview is needed before review while still selected.
  assert.match(enJoin, /invalidates the preview/i);
  assert.match(enJoin, /click "Preview this round" again before "Review before sending"/i);
  assert.match(zhJoin, /让当前预览失效/);
  assert.match(zhJoin, /请重新点“预览本轮内容”再点“核对后发送”/);
  // Clearing applies only to the next preview; no remembered choice; no assumed service memory.
  assert.match(enJoin, /Clearing the selection .* applies to this preview only/i);
  assert.match(enJoin, /next attempt starts again from your current text alone/i);
  assert.match(enJoin, /does not remember an earlier choice/i);
  assert.match(enJoin, /does not assume the service remembers/i);
  assert.match(enJoin, /does not attach earlier rounds to later requests/i);
  assert.match(zhJoin, /清除选择（取消勾选）只影响本次预览/);
  assert.match(zhJoin, /不会记住之前的选择/);
  assert.match(zhJoin, /不假设服务端会记住它们/);
  assert.match(zhJoin, /Plinth 不会把之前几轮附加到后续请求/);
  // Local history never becomes BYOK context through this option; saving and preview stay offline.
  assert.match(enJoin, /Local chat history, attachments, system messages and local drafts are never included/i);
  assert.match(enJoin, /Saving and preview remain offline/i);
  assert.match(zhJoin, /本地日常聊天记录、附件、系统消息和本地草稿不会进入 BYOK 预览/);
  assert.match(zhJoin, /保存和预览仍不联网/);
  // No invented controls or connection promises.
  for (const text of [enJoin, zhJoin]) {
    assert.doesNotMatch(text, /<button|data-action=/);
  }
  for (const text of [enJoin]) {
    assert.doesNotMatch(text, /Test connection|Connect now|connected successfully|service will remember/i);
  }
  for (const text of [zhJoin]) {
    assert.doesNotMatch(text, /测试连接|立即连接|连接成功|服务会记住/);
  }
});

test('Help renders the bilingual round section inside the existing BYOK card without new buttons', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    helpInput.value = '';
    location.hash = '#/help';
    help.onInput({ target: { id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0 } });
    const html = helpView.innerHTML;
    const start = html.indexOf('id="help-byok"');
    assert.ok(start >= 0, `${lang}: BYOK guide card exists`);
    const end = html.indexOf('</section>', start);
    const section = html.slice(html.lastIndexOf('<section', start), end + '</section>'.length);
    assert.ok(section.includes(I.escHtml(I.t('help.byok.round_title'))), `${lang}: round title`);
    for (let n = 1; n <= 3; n++) {
      assert.ok(section.includes(I.escHtml(I.t('help.byok.round' + n))), `${lang}: round${n}`);
    }
    assert.doesNotMatch(section, /<button|data-action=/, `${lang}: no invented button/action in the BYOK guide`);
    // The original six setup steps are still rendered before the optional round section.
    const roundAt = section.indexOf(I.escHtml(I.t('help.byok.round_title')));
    const step6At = section.indexOf(I.escHtml(I.t('help.byok.step6')));
    assert.ok(step6At >= 0 && step6At < roundAt, `${lang}: optional round section follows setup steps`);
  }
  I.setLanguage('en');
});
