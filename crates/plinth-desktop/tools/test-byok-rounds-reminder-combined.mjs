// Targeted synthetic Node test for the merged 530 two-round BYOK UI + 554 scoped
// prior-uncertain cancellation reminder. It uses the real frontend modules copied to a
// disposable directory and an in-memory synthetic Tauri bridge with controlled Promises.
// No WebView, real IPC, network, credentials, settings, models, engines or user data.
import assert from 'node:assert/strict';
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} },
  dataset: {}, children: [], offsetWidth: 0, hidden: false,
  append() {}, remove() {}, replaceChildren() {},
  animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => fakeEl(), body: fakeEl(),
};

const calls = [];
const listeners = {};
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-byok-rounds-reminder-'));
process.on('exit', () => { try { rmSync(dir, { recursive: true, force: true }); } catch {} });
for (const file of ['motion.js', 'util.js', 'routes.js', 'i18n.js', 'api.js', 'store.js', 'downloadreg.js', 'libroot.js', 'chat-context.js', 'attachments.js', 'service-discovery.mjs', 'compose.js']) {
  writeFileSync(path.join(dir, file), readFileSync(path.join(js, file)));
}
cpSync(path.join(js, 'screens'), path.join(dir, 'screens'), { recursive: true });
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const store = await import(pathToFileURL(path.join(dir, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(dir, 'screens/chat.js')).href);
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')).href);
const api = await import(pathToFileURL(path.join(dir, 'api.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();
rmSync(dir, { recursive: true, force: true });

const REMINDER_KEY = 'chat.byok_cancelled_after_uncertain';
const ROUND_KEYS = [
  'chat.round_default_no_history',
  'chat.round_previous_available',
  'chat.round_include_previous',
  'chat.round_preview',
];
const flush = async (n = 6) => { for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r)); };
const profileA = { keyRef: 'ref-merged-round-a', baseUrl: 'https://a.invalid/v1', model: 'Model-A' };
const profileB = { keyRef: 'ref-merged-round-b', baseUrl: 'https://b.invalid/v1', model: 'Model-B' };
const localHistory = { role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let checkbox = null;
  let previewButton = null;
  let previewNode = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-use-previous"')) {
        const self = new EventTarget();
        self.checked = html.includes('id="byok-use-previous" checked');
        checkbox = self;
      } else checkbox = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      previewNode = html.includes('id="byok-round-preview-text"')
        ? { remove() { html = html.replace(/<pre[^>]*id="byok-round-preview-text"[\s\S]*?<\/pre>/, ''); } }
        : null;
    },
  });
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-use-previous': checkbox,
    '#byok-round-preview': previewButton,
    '#byok-round-preview-text': previewNode,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get checkbox() { return checkbox; },
    get previewButton() { return previewButton; },
  };
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  S.chat = {
    messages: [{ ...localHistory }],
    busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null,
  };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });
}

async function openPreview(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function typeInBox(active, value) {
  active.box.value = value;
  active.box.dispatchEvent(new Event('input'));
}

function togglePrevious(active, checked) {
  assert.ok(active.checkbox, 'previous-round checkbox should be rendered after a completed same-target round');
  active.checkbox.checked = checked;
  active.checkbox.dispatchEvent(new Event('change'));
}

function previewText(active) {
  const match = active.html.match(/id="byok-round-preview-text"[^>]*>([\s\S]*?)<\/pre>/);
  return match ? decodeHtml(match[1]) : null;
}

function createRoundHandler(initialProfile) {
  const usedVersions = new Set();
  let versionSeq = 0;
  let lastVersion = null;
  const state = {
    current: initialProfile,
    nextTicket: 0,
    versions: [],
    prepared: [],
    reviews: [],
    cancels: [],
    releases: {},
    reviewImpl: null,
    cancelImpl: null,
  };
  state.handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_get_turn_version') {
      assert.equal(req, undefined, 'version read carries no request fields');
      versionSeq += 1;
      lastVersion = `opaque-version-${versionSeq}`;
      state.versions.push(lastVersion);
      return lastVersion;
    }
    if (cmd === 'byok_prepare_turn') {
      assert.deepEqual(Object.keys(req).sort(), ['expectedVersion', 'keyRef', 'text'], 'prepare request carries exact keyRef, text, expectedVersion fields');
      assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding per-transaction version');
      assert.equal(usedVersions.has(req.expectedVersion), false, 'opaque version is single-use per transaction');
      usedVersions.add(req.expectedVersion);
      state.nextTicket += 1;
      const ticket = `ticket-${state.nextTicket}`;
      state.prepared.push({ ticket, keyRef: req.keyRef, text: req.text, expectedVersion: req.expectedVersion });
      return ticket;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (state.reviewImpl) return state.reviewImpl(req.id, state);
      return 'reply';
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (state.cancelImpl) return state.cancelImpl(req.id, state);
      return false;
    }
    if (cmd === 'settings_get') return {};
    throw new Error(`unexpected bridge call ${cmd}`);
  };
  return state;
}

function noSendOrSettings() {
  assert.equal(calls.some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings'), false,
    'no local chat_send or settings write');
}

test('merged catalogs keep both the 554 reminder key and 530 round keys in both languages', () => {
  for (const [lang, catalog] of [['en', en], ['zh-CN', zh]]) {
    assert.equal(typeof catalog[REMINDER_KEY], 'string', `${lang}: 554 dedicated reminder key exists`);
    for (const key of ROUND_KEYS) assert.equal(typeof catalog[key], 'string', `${lang}: 530 key ${key} exists`);
    assert.equal(catalog['chat.turn_cancelled'], lang === 'en' ? 'Cancelled before handoff. Nothing was sent.' : '已在交接前取消，未发送。',
      `${lang}: old first-cancel copy remains unchanged`);
    assert.match(catalog['chat.turn_not_sent'], lang === 'en' ? /^This attempt was not sent\./ : /^本次尝试未发送。/,
      `${lang}: explicit not-sent copy remains unchanged`);
  }
});

test('select previous round -> uncertain -> edit or clear selection -> reconfirm cancel shows dedicated reminder with fresh ticket and draft', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    for (const mode of ['edit', 'clear', 'stop']) {
      resetFixture();
      const state = createRoundHandler(profileA);
      let reviewSeq = 0;
      state.reviewImpl = async (id, s) => {
        reviewSeq += 1;
        if (reviewSeq === 1) return 'First answer';
        if (reviewSeq === 2) throw 'byok_after_handoff';
        if (reviewSeq === 3) {
          if (mode === 'stop') {
            return new Promise((resolve, reject) => { s.releases.secondReview = { resolve, reject }; });
          }
          throw 'byok_cancelled';
        }
        throw new Error(`unexpected review ${reviewSeq}`);
      };
      state.cancelImpl = async () => false;
      const active = await openPreview(lang, state.handler);
      assert.ok(active.box, `${lang}/${mode}: BYOK textarea rendered`);

      // Complete round 1 on target A so the next preview can explicitly select previous round.
      typeInBox(active, 'Round 1 draft');
      active.button.click();
      await flush();
      assert.equal(state.prepared.length, 1, `${lang}/${mode}: round 1 prepare once`);
      assert.equal(state.prepared[0].text, 'Round 1 draft', `${lang}/${mode}: default first round has no history`);
      assert.deepEqual(state.versions, ['opaque-version-1'], `${lang}/${mode}: round 1 reads one opaque version`);
      assert.equal(state.prepared[0].expectedVersion, 'opaque-version-1');
      assert.equal(active.html.includes('First answer'), true, `${lang}/${mode}: round 1 answer rendered`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: no reminder after successful round`);
      assert.ok(active.checkbox, `${lang}/${mode}: previous-round checkbox offered on same target`);

      // Round 2: explicitly select previous round, preview it, then get an uncertain first outcome.
      typeInBox(active, 'Round 2 draft');
      togglePrevious(active, true);
      const selectedPreview = previewText(active);
      assert.ok(selectedPreview, `${lang}/${mode}: selecting previous round renders its preview`);
      for (const text of ['Previous round (selected Q&A)', 'Round 1 draft', 'First answer', 'Round 2 draft']) {
        assert.equal(selectedPreview.includes(text), true, `${lang}/${mode}: selected preview contains ${text}`);
      }
      assert.equal(selectedPreview.includes('LOCAL-'), false, `${lang}/${mode}: selected preview excludes local history/draft`);
      const beforeUncertain = state.prepared.length;
      active.button.click();
      await flush();
      const uncertainPrepare = state.prepared.at(-1);
      assert.equal(state.prepared.length, beforeUncertain + 1, `${lang}/${mode}: uncertain attempt prepares once`);
      assert.equal(uncertainPrepare.text, selectedPreview, `${lang}/${mode}: uncertain attempt sends the shown preview text`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${lang}/${mode}: uncertain attempt reads a fresh opaque version`);
      assert.equal(uncertainPrepare.expectedVersion, 'opaque-version-2');
      assert.equal(state.reviews.at(-1), uncertainPrepare.ticket, `${lang}/${mode}: uncertain attempt reviews its fresh ticket`);
      const oldTicket = uncertainPrepare.ticket;
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}/${mode}: ordinary uncertain warning shown`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${mode}: dedicated reminder not shown before reconfirmation cancel`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: not cancelled after first uncertain outcome`);
      assert.equal(active.box.value, 'Round 2 draft', `${lang}/${mode}: draft kept after uncertain outcome`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${mode}: local draft untouched`);
      assert.deepEqual(S.chat.messages, [localHistory], `${lang}/${mode}: local history untouched`);

      if (mode === 'edit') {
        typeInBox(active, 'Round 2 edited');
        assert.equal(active.box.value, 'Round 2 edited', `${lang}/${mode}: edit kept in box`);
        assert.equal(active.html.includes('id="byok-round-preview-text"'), false, `${lang}/${mode}: edit invalidates shown preview`);
        const beforeStale = calls.length;
        active.button.click();
        await flush();
        assert.equal(calls.length, beforeStale, `${lang}/${mode}: edited selected preview needs explicit fresh preview before send`);
        active.previewButton.click();
        const freshPreview = previewText(active);
        assert.ok(freshPreview, `${lang}/${mode}: explicit preview re-renders after edit`);
        for (const text of ['Previous round (selected Q&A)', 'Round 1 draft', 'First answer', 'Round 2 edited']) {
          assert.equal(freshPreview.includes(text), true, `${lang}/${mode}: edited preview contains ${text}`);
        }
        active.button.click();
        await flush();
        const reconfirm = state.prepared.at(-1);
        assert.equal(state.prepared.length, beforeUncertain + 2, `${lang}/${mode}: edited reconfirmation prepares once`);
        assert.equal(reconfirm.text, freshPreview, `${lang}/${mode}: edited reconfirmation sends fresh preview text`);
      } else if (mode === 'clear') {
        togglePrevious(active, false);
        assert.equal(active.checkbox.checked, false, `${lang}/${mode}: previous selection cleared`);
        assert.equal(active.html.includes('id="byok-round-preview-text"'), false, `${lang}/${mode}: clearing selection invalidates preview`);
        active.button.click();
        await flush();
        const reconfirm = state.prepared.at(-1);
        assert.equal(state.prepared.length, beforeUncertain + 2, `${lang}/${mode}: cleared-selection reconfirmation prepares once`);
        assert.equal(reconfirm.text, 'Round 2 draft', `${lang}/${mode}: cleared selection sends no-history draft only`);
        assert.equal(reconfirm.text.includes('Previous round'), false, `${lang}/${mode}: cleared selection excludes previous round`);
        assert.equal(reconfirm.text.includes('First answer'), false, `${lang}/${mode}: cleared selection excludes previous answer`);
      } else {
        typeInBox(active, 'Round 2 stopped');
        active.previewButton.click();
        const freshPreview = previewText(active);
        assert.ok(freshPreview, `${lang}/${mode}: explicit preview re-renders after edit before stop`);
        assert.equal(freshPreview.includes('Round 2 stopped'), true, `${lang}/${mode}: stop preview shows edited draft`);
        active.button.click();
        await flush();
        assert.equal(typeof state.releases.secondReview?.reject, 'function', `${lang}/${mode}: second confirmation waits on host`);
        assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${mode}: waiting copy shown`);
        active.button.click(); // stop button while review is pending; cancel says not handed off
        await flush();
        assert.equal(state.cancels.includes(state.prepared.at(-1).ticket), true, `${lang}/${mode}: stop cancels fresh ticket once`);
      }

      const reconfirm = state.prepared.at(-1);
      assert.notEqual(reconfirm.ticket, oldTicket, `${lang}/${mode}: old ticket is never reused`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${lang}/${mode}: reconfirmation reads one fresh opaque version`);
      assert.equal(reconfirm.expectedVersion, 'opaque-version-3');
      assert.equal(state.reviews.filter((id) => id === reconfirm.ticket).length, 1, `${lang}/${mode}: reconfirm ticket reviewed once`);
      const expectedDraft = mode === 'edit' ? 'Round 2 edited' : mode === 'clear' ? 'Round 2 draft' : 'Round 2 stopped';
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}/${mode}: dedicated prior-uncertain reminder shown`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${mode}: ordinary first-cancel copy not shown`);
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${mode}: old uncertain warning replaced`);
      assert.equal(active.html.includes(catalog['chat.turn_not_sent']), false, `${lang}/${mode}: explicit not-sent copy not shown`);
      assert.equal(active.box.value, expectedDraft, `${lang}/${mode}: edited draft kept after cancelled reconfirmation`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${mode}: local draft untouched after cancelled reconfirmation`);
      assert.deepEqual(S.chat.messages, [localHistory], `${lang}/${mode}: local history untouched after cancelled reconfirmation`);
      assert.equal(new Set(state.prepared.map((p) => p.ticket)).size, state.prepared.length, `${lang}/${mode}: every prepared ticket is distinct`);
      noSendOrSettings();
      const after = calls.length;
      await flush();
      assert.equal(calls.length, after, `${lang}/${mode}: no automatic retry after cancelled reconfirmation`);
      assert.equal(state.prepared.length, 3, `${lang}/${mode}: exactly round1, uncertain attempt and one reconfirmation prepare`);
      if (mode === 'stop') {
        state.releases.secondReview.reject('byok_cancelled');
        await flush();
        assert.equal(active.html.includes(catalog[REMINDER_KEY]), true, `${lang}/${mode}: late second review result keeps reminder`);
        assert.equal(active.box.value, expectedDraft, `${lang}/${mode}: late second review result keeps draft`);
      }
    }
  }
});

test('target switch while a selected-previous reconfirmation is pending keeps B clean from A late cancel/review result', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const catalog = lang === 'en' ? en : zh;
    for (const lateKind of ['reject-cancel', 'resolve-reply']) {
      resetFixture();
      const state = createRoundHandler(profileA);
      let reviewSeq = 0;
      state.reviewImpl = async (id, s) => {
        reviewSeq += 1;
        if (reviewSeq === 1) return 'First answer';
        if (reviewSeq === 2) throw 'byok_after_handoff';
        if (reviewSeq === 3) return new Promise((resolve, reject) => { s.releases.aReview = { resolve, reject }; });
        if (reviewSeq === 4) return new Promise((resolve, reject) => { s.releases.bReview = { resolve, reject }; });
        throw 'byok_cancelled';
      };
      state.cancelImpl = async (id, s) => {
        if (id === state.prepared.find((p) => p.text.includes('Round 2 pending across target'))?.ticket) {
          return new Promise((resolve) => { s.releases.aCancel = resolve; });
        }
        return false;
      };
      const active = await openPreview(lang, state.handler);

      // Seed round 1 on A, then select previous round and get the first uncertain outcome.
      typeInBox(active, 'Round 1 draft');
      active.button.click();
      await flush();
      assert.deepEqual(state.versions, ['opaque-version-1'], `${lang}/${lateKind}: A round 1 reads one opaque version`);
      assert.equal(state.prepared[0].expectedVersion, 'opaque-version-1');
      typeInBox(active, 'Round 2 draft');
      togglePrevious(active, true);
      const selectedPreview = previewText(active);
      assert.ok(selectedPreview, `${lang}/${lateKind}: selected previous preview shown`);
      active.button.click();
      await flush();
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2'], `${lang}/${lateKind}: A uncertain attempt reads a fresh opaque version`);
      assert.equal(state.prepared[1].expectedVersion, 'opaque-version-2');
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), true, `${lang}/${lateKind}: A first attempted selected round uncertain`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: A reminder not yet shown`);

      // Edit and explicitly preview again, then start a reconfirmation that remains pending.
      typeInBox(active, 'Round 2 pending across target');
      active.previewButton.click();
      const freshPreview = previewText(active);
      assert.ok(freshPreview, `${lang}/${lateKind}: fresh selected preview shown after edit`);
      active.button.click();
      await flush();
      assert.equal(typeof state.releases.aReview?.reject, 'function', `${lang}/${lateKind}: A reconfirmation waits on host`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3'], `${lang}/${lateKind}: A reconfirmation reads a fresh opaque version`);
      assert.equal(state.prepared[2].expectedVersion, 'opaque-version-3');
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${lateKind}: A waiting copy shown`);
      const aPendingTicket = state.prepared.at(-1).ticket;
      const beforeSwitch = calls.length;

      // Switch saved target to B while A's review/cancel promises are still pending.
      state.current = profileB;
      api.byokChanges.dispatchEvent(new Event('change'));
      await flush();
      assert.equal(state.cancels.filter((id) => id === aPendingTicket).length, 1, `${lang}/${lateKind}: target switch retires A ticket once`);
      assert.equal(typeof state.releases.aCancel, 'function', `${lang}/${lateKind}: A cancel result is still pending`);
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /b\.invalid\/v1/, `${lang}/${lateKind}: target B verified`);
      assert.equal(active.box.value, '', `${lang}/${lateKind}: B starts with no A draft`);
      assert.equal(active.html.includes('Round 2 pending across target'), false, `${lang}/${lateKind}: A draft not visible on B`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: A reminder not carried to B`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), false, `${lang}/${lateKind}: A waiting status not shown on B`);
      assert.equal(active.html.includes(catalog['chat.turn_discarded']), false, `${lang}/${lateKind}: A uncertain warning not shown on B`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${lateKind}: no cancelled status on B`);

      // B has its own pending confirmation; A's late results arrive while B waits.
      typeInBox(active, 'B draft');
      const beforeB = calls.length;
      active.button.click();
      await flush();
      assert.equal(typeof state.releases.bReview?.resolve, 'function', `${lang}/${lateKind}: B review pending`);
      assert.equal(state.prepared.at(-1).text, 'B draft', `${lang}/${lateKind}: B prepare has only B draft`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3', 'opaque-version-4'], `${lang}/${lateKind}: B preparation reads a fresh opaque version`);
      assert.equal(state.prepared[3].expectedVersion, 'opaque-version-4');
      const bTicket = state.prepared.at(-1).ticket;
      assert.notEqual(bTicket, aPendingTicket, `${lang}/${lateKind}: B uses its own fresh ticket`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${lateKind}: B waiting copy shown`);
      assert.equal(calls.slice(beforeB).some(([cmd]) => cmd === 'chat_send' || cmd === 'set_settings'), false, `${lang}/${lateKind}: B preparation sends no local chat/settings`);
      const beforeLateA = calls.length;
      if (lateKind === 'reject-cancel') state.releases.aReview.reject('byok_cancelled');
      else state.releases.aReview.resolve('A LATE REPLY MUST NOT LEAK');
      state.releases.aCancel(false);
      await flush();
      assert.equal(calls.length, beforeLateA, `${lang}/${lateKind}: late A results trigger no extra bridge call`);
      assert.match(active.html, /b\.invalid\/v1/, `${lang}/${lateKind}: B target remains after late A results`);
      assert.equal(active.html.includes(catalog['chat.turn_wait']), true, `${lang}/${lateKind}: B waiting copy remains after late A results`);
      assert.equal(active.box.value, 'B draft', `${lang}/${lateKind}: B draft remains after late A results`);
      assert.equal(active.html.includes('Round 2 pending across target'), false, `${lang}/${lateKind}: A draft does not leak into B`);
      assert.equal(active.html.includes('A LATE REPLY MUST NOT LEAK'), false, `${lang}/${lateKind}: late A review reply does not leak into B`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: A reminder does not leak into B`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${lateKind}: late A cancelled copy does not leak into B`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${lateKind}: local draft untouched by late A results`);

      // B's own first cancellation uses ordinary copy; returning A starts clean and rebuilt A does not inherit reminder.
      state.releases.bReview.reject('byok_cancelled');
      await flush();
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${lateKind}: B first cancel keeps ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: B does not inherit A reminder`);
      assert.equal(active.box.value, 'B draft', `${lang}/${lateKind}: B draft kept after B cancel`);
      state.current = profileA;
      api.byokChanges.dispatchEvent(new Event('change'));
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /a\.invalid\/v1/, `${lang}/${lateKind}: returning A verifies target A`);
      assert.equal(active.box.value, '', `${lang}/${lateKind}: returning A starts with no resurrected draft`);
      assert.equal(active.html.includes('Round 2 pending across target'), false, `${lang}/${lateKind}: old A draft text absent on return`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: old reminder absent on returned A`);
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), false, `${lang}/${lateKind}: stale cancelled copy absent on returned A`);
      typeInBox(active, 'A rebuilt draft');
      active.button.click();
      await flush();
      assert.equal(state.prepared.at(-1).text, 'A rebuilt draft', `${lang}/${lateKind}: rebuilt A sends its own draft`);
      assert.deepEqual(state.versions, ['opaque-version-1', 'opaque-version-2', 'opaque-version-3', 'opaque-version-4', 'opaque-version-5'], `${lang}/${lateKind}: rebuilt A reads a fresh opaque version`);
      assert.equal(state.prepared[4].expectedVersion, 'opaque-version-5');
      assert.equal(active.html.includes(catalog['chat.turn_cancelled']), true, `${lang}/${lateKind}: rebuilt A first cancel uses ordinary copy`);
      assert.equal(active.html.includes(catalog[REMINDER_KEY]), false, `${lang}/${lateKind}: rebuilt A does not inherit old reminder`);
      assert.equal(active.box.value, 'A rebuilt draft', `${lang}/${lateKind}: rebuilt A draft kept`);
      assert.equal(chat.draftText(), localDraft, `${lang}/${lateKind}: local draft untouched after return`);
      noSendOrSettings();
    }
  }
});
