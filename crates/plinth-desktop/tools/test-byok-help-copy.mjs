// BYOK help copy and navigation: bilingual setup/verification guide, concise Settings entry points,
// real UI labels/errors/platform limits, and Help search/navigation with no invented actions.
// Synthetic DOM only; no network, host, real profile, credential or service.
// Run: node --test tools/test-byok-help-copy.mjs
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
globalThis.location = { hash: '#/settings' };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, hidden: false,
    offsetParent: null,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
  return node;
}

const toasts = [];
const toastHost = fakeEl({ id: 'toasts', append: (el) => { toasts.push(el); } });
const settingsView = fakeEl({ id: 'settings-view' });
const helpView = fakeEl({ id: 'help-view' });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const helpInput = fakeEl({ id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0, setSelectionRange() {} });
const calls = [];

globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (sel) => {
    if (sel === '[data-view=settings]') return settingsView;
    if (sel === '[data-view=help]') return helpView;
    if (sel === '#toasts') return toastHost;
    if (sel === '#main') return main;
    if (sel === '#project-body') return projectBody;
    if (sel === '#settings-project') return project;
    if (sel === '#help-q') return helpInput;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => id === 'help-q' ? helpInput : null,
};
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      calls.push([cmd, args?.req]);
      if (cmd === 'cli_info' || cmd === 'audio_hosts_status') return null;
      if (cmd === 'settings_get') return { settings: {} };
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const util = await import(js('util.js'));
const routes = await import(js('routes.js'));
const store = await import(js('store.js'));
const settings = await import(js('screens/settings.js'));
const help = await import(js('screens/help.js'));
const glossary = await import(js('glossary.js'));
const { S } = store;

const esc = I.escHtml;
const byokCommands = () => calls.filter(([cmd]) => cmd.startsWith('byok_') || cmd === 'chat_send' || cmd === 'settings_set');
const helpKeys = ['title', 'intro', 'step1', 'step2', 'step3', 'step4', 'step5', 'step6'];
const newKeys = [...helpKeys.map((k) => 'help.byok.' + k), 'byok.next_step', 'byok.help_steps', 'byok.intro', 'glossary.byok.name', 'glossary.byok.short', 'glossary.byok.long'];

test('bilingual BYOK help copy covers the real flow, limits and actual labels without inventing actions', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort(), 'catalog keys match');
  for (const key of newKeys) {
    assert.equal(typeof en[key], 'string', `en ${key}`);
    assert.equal(typeof zh[key], 'string', `zh ${key}`);
    assert.ok(en[key].trim() && zh[key].trim(), key);
    assert.doesNotMatch(en[key], /[\u3400-\u9fff]/, `en ${key} has CJK`);
    assert.doesNotMatch(en[key], /[\u2018-\u201D]/, `en ${key} has curly quotes`);
  }

  // The Settings card stays concise; full steps live in Help.
  assert.ok(en['byok.next_step'].length <= 160, `en card hint length ${en['byok.next_step'].length}`);
  assert.ok(zh['byok.next_step'].length <= 70, `zh card hint length ${zh['byok.next_step'].length}`);
  assert.match(en['byok.next_step'], /open Chat/i);
  assert.match(en['byok.next_step'], /Preview BYOK target/);
  assert.match(en['byok.next_step'], /nothing is sent/i);
  assert.match(en['byok.next_step'], /confirm/i);
  assert.match(en['byok.next_step'], /never contacts/i);
  assert.match(zh['byok.next_step'], /打开聊天/);
  assert.match(zh['byok.next_step'], /预览自带 API 目标/);
  assert.match(zh['byok.next_step'], /不会发送任何内容/);
  assert.match(zh['byok.next_step'], /不会连接服务/);
  assert.equal(en['byok.help_steps'], 'Setup steps');
  assert.equal(zh['byok.help_steps'], '使用步骤');

  const joinEn = helpKeys.map((k) => en['help.byok.' + k]).join(' ');
  const joinZh = helpKeys.map((k) => zh['help.byok.' + k]).join(' ');
  for (const [label, text, patterns] of [
    ['en', joinEn, [
      /offline/i, /not a live connection/i, /model/i, /\/chat\/completions/, /sensitive/i,
      /native Windows dialog/i, /POST address/i, /60 seconds/i, /Send/, /quota/i, /provider charges/i,
      /only when a valid assistant reply/i, /Reply for this turn only/i, /cancel or stop cannot recall/i,
      /provider'?s usage or request records/i, /no automatic retry/i, /Windows desktop app/i,
      /unavailable or not sent/i, /HTTPS/, /no redirect, retry, fallback or streaming/i,
    ]],
    ['zh', joinZh, [
      /不联网/, /不是实时连接/, /模型/, /\/chat\/completions/, /敏感/,
      /Windows 原生确认框/, /POST 地址/, /60 秒/, /发送/, /额度/, /服务商费用/,
      /有效的助手回复/, /仅本次的回复/, /取消或停止都无法撤回/, /服务商的使用或请求记录/,
      /不会自动重试/, /Windows 桌面版/, /不可用或未发送/, /HTTPS/, /不重定向、不重试、不回退、不流式/,
    ]],
  ]) {
    for (const re of patterns) assert.match(text, re, `${label} guide missing ${re}`);
  }

  // The guide uses real labels from the app, not invented buttons/promises.
  assert.ok(en['help.byok.step1'].includes(en['byok.manage']));
  assert.ok(en['help.byok.step2'].includes(en['byok.open_chat']));
  assert.ok(en['help.byok.step2'].includes(en['chat.target_preview']));
  assert.ok(en['help.byok.step2'].includes(en['chat.target_retry']));
  assert.ok(en['help.byok.step4'].includes(en['chat.turn_review']));
  assert.ok(en['help.byok.step5'].includes(en['chat.turn_reply']));
  assert.ok(zh['help.byok.step1'].includes(zh['byok.manage']));
  assert.ok(zh['help.byok.step2'].includes(zh['byok.open_chat']));
  assert.ok(zh['help.byok.step2'].includes(zh['chat.target_preview']));
  assert.ok(zh['help.byok.step2'].includes(zh['chat.target_retry']));
  assert.ok(zh['help.byok.step4'].includes(zh['chat.turn_review']));
  assert.ok(zh['help.byok.step5'].includes(zh['chat.turn_reply']));

  for (const [label, text] of [['en', joinEn], ['zh', joinZh]]) {
    assert.doesNotMatch(text, /Test connection|测试连接|Connect now|立即连接|connected successfully|连接成功/, label);
    assert.doesNotMatch(text, /<button|data-action=/, label);
  }
  assert.match(en['glossary.byok.long'], /offline/i);
  assert.match(en['glossary.byok.long'], /cost money|may use quota/i);
  assert.match(zh['glossary.byok.long'], /不联网/);
  assert.match(zh['glossary.byok.long'], /费用|额度/);
  assert.ok(glossary.TERMS.some((t) => t.id === 'byok'), 'Help glossary has a BYOK entry');
  assert.equal(glossary.TERMS.find((t) => t.id === 'byok').name, en['glossary.byok.name']);
});

test('Settings shows concise BYOK entries and the Help link uses existing navigation', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    S.settings = { onboarding: { done: true, step: 0, choices: {} }, chat: {}, update_mode: 'auto' };
    location.hash = '#/settings';
    calls.length = 0;
    toasts.length = 0;
    settings.render();
    const html = settingsView.innerHTML;
    assert.ok(html.includes(I.t('byok.intro')), `${lang}: intro`);
    assert.ok(html.includes(I.t('byok.next_step')), `${lang}: concise hint`);
    assert.ok(html.includes(I.t('byok.manage')), `${lang}: manage`);
    assert.ok(html.includes(I.t('byok.open_chat')), `${lang}: open chat`);
    assert.ok(html.includes(I.t('byok.help_steps')), `${lang}: help`);
    assert.match(html, /data-action="byok-open"/);
    assert.match(html, /data-action="goto" data-to="chat"/);
    assert.match(html, /data-action="goto" data-to="help"/);
    assert.equal(html.includes(I.t('help.byok.step1')), false, 'long steps are not in the Settings card');
    assert.deepEqual(byokCommands(), [], `${lang}: Settings render touches no BYOK/network/send command`);
    util.go('help');
    assert.equal(location.hash, '#/help');
    assert.equal(routes.parse(location.hash).view, 'help');
    assert.equal(routes.parse(location.hash).panel, 'help');
    util.go('chat');
    assert.equal(location.hash, '#/chat');
    assert.equal(routes.parse(location.hash).view, 'chat');
    assert.deepEqual(byokCommands(), []);
    assert.match(source('js/main.js'), /goto\(el\) \{ go\(el\.dataset\.to\); \}/, 'buttons reuse the existing goto action');
  }
  I.setLanguage('en');
});

test('Help renders the bilingual BYOK card and glossary entry without invented controls, and search finds BYOK', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    S.settings = { onboarding: { done: true, step: 0, choices: {} }, chat: {}, update_mode: 'auto' };
    location.hash = '#/help';
    helpInput.value = '';
    help.onInput({ target: { id: 'help-q', value: '', selectionStart: 0, selectionEnd: 0 } });
    const html = helpView.innerHTML;
    const start = html.indexOf('id="help-byok"');
    assert.ok(start >= 0, `${lang}: BYOK guide card exists`);
    assert.ok(start < html.indexOf('id="h-gl"'), 'guide is before the glossary');
    const end = html.indexOf('</section>', start);
    const section = html.slice(html.lastIndexOf('<section', start), end + '</section>'.length);
    assert.ok(section.includes(esc(I.t('help.byok.title'))), `${lang}: title`);
    assert.ok(section.includes(esc(I.t('help.byok.intro'))), `${lang}: intro`);
    for (let n = 1; n <= 6; n++) {
      assert.ok(section.includes(esc(I.t(`help.byok.step${n}`))), `${lang}: step${n}`);
    }
    assert.doesNotMatch(section, /<button|data-action=/, `${lang}: guide adds no invented button/action`);
    assert.ok(html.includes('id="term-byok"'), `${lang}: glossary BYOK entry`);
    assert.ok(html.includes(esc(I.t('glossary.byok.name'))), `${lang}: glossary name`);
    assert.ok(html.includes(esc(I.t('glossary.byok.short'))), `${lang}: glossary short`);
    assert.ok(html.includes(esc(I.t('glossary.byok.long'))), `${lang}: glossary long`);
  }
  // Help search finds BYOK and hides unrelated terms.
  I.setLanguage('en');
  helpInput.value = 'byok';
  help.onInput({ target: { id: 'help-q', value: 'byok', selectionStart: 4, selectionEnd: 4 } });
  const filtered = helpView.innerHTML;
  assert.ok(filtered.includes('id="term-byok"'));
  assert.equal(filtered.includes('id="term-vram"'), false);
  assert.equal(filtered.includes('id="term-api"'), false);
});
