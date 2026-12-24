// Portable in-memory regression for the persistent draft warning in the real BYOK dialog.
// Real byok.js/api.js/i18n.js modules + synthetic offline bridge only; fictional data,
// no real credentials, no disabled-button activation, no actual save/remove/send.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const ui = new URL('../ui/', import.meta.url);
const js = (name) => new URL('js/' + name, ui).href;
const en = JSON.parse(readFileSync(new URL('i18n/en.json', ui), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('i18n/zh-CN.json', ui), 'utf8'));

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = () => 1;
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
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {}, removeEventListener() {},
  querySelector: () => null, querySelectorAll: () => [],
  createElement: () => ({ style: {}, classList: { add() {}, remove() {} }, append() {}, remove() {} }),
  body: { append() {}, remove() {} },
  getElementById: () => null,
};

const calls = [];
const saveCalls = [];
const deleteCalls = [];
const sendAttempts = [];
let totalSaveAttempts = 0;
let totalDeleteAttempts = 0;
const syntheticProfile = { baseUrl: 'https://synthetic.invalid/v1', model: 'synthetic-model', keyRef: 'synthetic-ref-only' };
let currentProfile = null;
let getFailure = null;
let saveFailure = 'byok_url_prefix';
let deleteFailure = null;
function clone(x) { return x == null ? x : JSON.parse(JSON.stringify(x)); }

globalThis.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args && args.req ? clone(args.req) : null;
      calls.push({ cmd, req });
      if (cmd === 'byok_get') {
        if (getFailure) throw getFailure;
        return clone(currentProfile);
      }
      if (cmd === 'byok_save') {
        totalSaveAttempts++;
        saveCalls.push(req);
        throw saveFailure;
      }
      if (cmd === 'byok_delete') {
        totalDeleteAttempts++;
        deleteCalls.push(req);
        if (deleteFailure) throw deleteFailure;
        return null;
      }
      if (cmd === 'byok_prepare_turn' || cmd === 'byok_review_turn' || cmd === 'chat_send' || cmd.startsWith('chat_')) {
        sendAttempts.push(cmd);
        throw new Error('unexpected send command: ' + cmd);
      }
      throw new Error('unexpected bridge command: ' + cmd);
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
const { api } = await import(js('api.js'));
const { byokActions } = await import(js('screens/byok.js'));

function makeDialog(lang) {
  I.setLanguage(lang);
  const nodes = {};
  for (const id of ['base', 'model', 'key', 'remove', 'save', 'status']) {
    nodes['#byok-' + id] = {
      value: '', disabled: false, hidden: false, textContent: '',
      focus() { nodes.focused = id; },
    };
  }
  nodes['#byok-warning'] = { hidden: true, textContent: '', dataset: { i18n: 'byok.draft_warning' } };
  const fields = [nodes['#byok-base'], nodes['#byok-model'], nodes['#byok-key']];
  const buttons = [nodes['#byok-remove'], nodes['#byok-save']];
  const dlg = {
    dataset: {}, open: false,
    querySelectorAll(selector) { return selector === 'input' ? fields : [...fields, ...buttons]; },
  };
  const confirm = { value: false };
  const confirmCalls = [];
  const notices = [];
  const actions = byokActions({
    $: (id) => id === '#dlg-byok' ? dlg : (nodes[id] || null),
    api,
    t: I.t,
    openDlg: (d) => { d.open = true; },
    closeDlg: (d) => { d.open = false; d.onclose?.(); },
    confirmDialog: async (opts) => { confirmCalls.push(clone(opts)); return confirm.value; },
    toast: (m) => notices.push(m),
  });
  return { actions, dlg, nodes, confirm, confirmCalls, notices };
}

function visibleDialogText(d) {
  return [d.nodes['#byok-status'], d.nodes['#byok-warning']]
    .filter((n) => n && !n.hidden)
    .map((n) => n.textContent)
    .join('\n');
}

async function closeDialog(d) {
  d.dlg.open = false;
  d.dlg.onclose?.();
}

async function openConfigured(d, profile, lang) {
  currentProfile = clone(profile);
  getFailure = null;
  deleteFailure = null;
  calls.length = 0;
  saveCalls.length = 0;
  deleteCalls.length = 0;
  await d.actions['byok-open']();
  assert.equal(d.dlg.open, true, lang + ': dialog opens');
  assert.deepEqual(calls.map((c) => c.cmd), ['byok_get'], lang + ': open reads profile only');
}

test('persistent draft warning survives missing-key, save failure, edit/retry and remove failure; empty/read-failure/language switch do not leak it', async () => {
  for (const lang of ['en', 'zh-CN']) {
    const otherLang = lang === 'en' ? 'zh-CN' : 'en';
    const cat = lang === 'en' ? en : zh;
    const otherCat = otherLang === 'en' ? en : zh;
    const warningProbe = lang === 'en'
      ? 'Saving or removing this profile may clear an unsent '
      : '保存或移除此配置可能清掉尚未发送的';
    const originalCredential = lang === 'en'
      ? 'Saved in Windows Credential Manager. Enter the key again to replace this profile.'
      : '已保存在 Windows 凭据管理器。更改配置时请重新输入密钥。';
    const localChatNote = lang === 'en' ? 'Your local chat draft stays here.' : '本地聊天草稿仍保留在本机。';
    const externalDraftTerm = lang === 'en' ? 'external preview draft' : '外发预览草稿';
    const d = makeDialog(lang);

    // 1. Open configured: warning already visible before any save/remove, original credential copy retained.
    await openConfigured(d, syntheticProfile, lang);
    let visible = visibleDialogText(d);
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.configured']);
    assert.ok(visible.includes(originalCredential), lang + ': original credential explanation is rendered');
    assert.ok(visible.includes(warningProbe), lang + ': draft warning is visible on open; visible=' + JSON.stringify(visible));
    assert.equal(d.nodes['#byok-save'].disabled, false);
    assert.equal(d.nodes['#byok-remove'].hidden, false);
    assert.equal(d.nodes['#byok-remove'].disabled, false);
    assert.equal(calls.some((c) => c.cmd !== 'byok_get'), false, lang + ': opening only reads profile');
    console.log('PERSISTENT_WARNING_OBS ' + JSON.stringify({ lang, phase: 'open', warningVisible: visible.includes(warningProbe), status: d.nodes['#byok-status'].textContent }));

    // 2. Frontend missing-key validation: error status replaces old status, warning must remain visible.
    d.nodes['#byok-key'].value = '';
    assert.equal(d.nodes['#byok-save'].disabled, false);
    const beforeMissing = calls.length;
    await d.actions['byok-save']();
    assert.equal(calls.length, beforeMissing, lang + ': missing-key validation makes no bridge call');
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.required']);
    visible = visibleDialogText(d);
    console.log('PERSISTENT_WARNING_OBS ' + JSON.stringify({ lang, phase: 'after_missing_key', warningVisible: visible.includes(warningProbe), status: d.nodes['#byok-status'].textContent }));
    assert.ok(visible.includes(cat['byok.required']), lang + ': missing-key error remains visible');
    assert.ok(visible.includes(warningProbe), lang + ': draft warning must remain visible after missing-key validation; visible=' + JSON.stringify(visible));
    const draftWarning = cat['byok.draft_warning'];
    assert.ok(draftWarning && visible.includes(draftWarning), lang + ': full configured draft warning remains visible');
    assert.ok(visible.includes(localChatNote), lang + ': warning does not imply local chat draft loss');

    // 3. Edit and fake-bridge save failure: warning stays and error remains visible; profile unchanged.
    d.nodes['#byok-base'].value = 'ftp://synthetic.invalid/v1';
    d.nodes['#byok-model'].value = 'synthetic-model-edit';
    d.nodes['#byok-key'].value = 'synthetic-key-only';
    const beforeSaveCalls = calls.length;
    assert.equal(d.nodes['#byok-save'].disabled, false, lang + ': save enabled before fake failure');
    await d.actions['byok-save']();
    assert.equal(calls.length, beforeSaveCalls + 1, lang + ': fake save attempted once');
    assert.equal(calls.at(-1).cmd, 'byok_save');
    assert.equal(saveCalls.length, 1);
    assert.equal(currentProfile.keyRef, syntheticProfile.keyRef, lang + ': fake failed save did not replace profile');
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.url_prefix']);
    visible = visibleDialogText(d);
    assert.ok(visible.includes(cat['byok.url_prefix']), lang + ': save error status is visible');
    assert.ok(visible.includes(draftWarning), lang + ': warning remains visible after fake save failure');
    assert.equal(d.nodes['#byok-save'].disabled, false);
    assert.equal(d.nodes['#byok-remove'].hidden, false);

    // 4. Edit before retry: warning and error remain visible, nothing else is called yet.
    const beforeRetryEdit = calls.length;
    d.nodes['#byok-base'].value = 'https://synthetic.invalid/v1';
    d.nodes['#byok-model'].value = 'synthetic-model-retry';
    d.nodes['#byok-key'].value = 'synthetic-key-retry';
    assert.equal(calls.length, beforeRetryEdit, lang + ': editing alone makes no bridge call');
    visible = visibleDialogText(d);
    assert.ok(visible.includes(cat['byok.url_prefix']), lang + ': save error still visible before retry');
    assert.ok(visible.includes(draftWarning), lang + ': warning still visible before retry');
    assert.ok(visible.includes(localChatNote), lang + ': local chat note still visible before retry');

    // 5. Remove confirmation shows warning + original confirmation semantics; cancel makes no delete call.
    d.confirm.value = false;
    assert.equal(d.nodes['#byok-remove'].hidden, false);
    assert.equal(d.nodes['#byok-remove'].disabled, false);
    const confirmBeforeCancel = d.confirmCalls.length;
    await d.actions['byok-remove']();
    assert.equal(d.confirmCalls.length, confirmBeforeCancel + 1);
    const cancelConfirm = d.confirmCalls.at(-1);
    assert.ok(cancelConfirm.body.includes(cat['byok.confirm']), lang + ': remove confirm keeps original meaning');
    assert.ok(cancelConfirm.body.includes(draftWarning), lang + ': remove confirm states draft risk');
    assert.ok(cancelConfirm.body.includes(localChatNote), lang + ': remove confirm says local chat draft stays');
    assert.equal(cancelConfirm.body.includes(externalDraftTerm), true);
    assert.equal(deleteCalls.length, 0, lang + ': cancelling remove makes no delete call');
    assert.equal(currentProfile.keyRef, syntheticProfile.keyRef, lang + ': cancel keeps profile');
    visible = visibleDialogText(d);
    assert.ok(visible.includes(draftWarning), lang + ': warning remains after cancelled remove');
    assert.ok(visible.includes(cat['byok.url_prefix']), lang + ': error remains after cancelled remove');
    assert.equal(calls.some((c) => c.cmd === 'byok_delete'), false);

    // 6. Fake removal failure: no actual removal, error visible, warning still visible.
    d.confirm.value = true;
    deleteFailure = 'byok_failed';
    assert.equal(d.nodes['#byok-remove'].disabled, false);
    await d.actions['byok-remove']();
    assert.equal(d.confirmCalls.length, confirmBeforeCancel + 2);
    const failureConfirm = d.confirmCalls.at(-1);
    assert.ok(failureConfirm.body.includes(cat['byok.confirm']));
    assert.ok(failureConfirm.body.includes(draftWarning));
    assert.equal(deleteCalls.length, 1, lang + ': fake remove failure attempted delete once');
    assert.equal(currentProfile.keyRef, syntheticProfile.keyRef, lang + ': fake failed remove did not delete profile');
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.failed']);
    visible = visibleDialogText(d);
    assert.ok(visible.includes(cat['byok.failed']), lang + ': remove failure error visible');
    assert.ok(visible.includes(draftWarning), lang + ': warning remains visible after remove failure');
    assert.equal(d.nodes['#byok-remove'].hidden, true);
    assert.equal(d.nodes['#byok-save'].disabled, true);

    // 7. Close, reopen empty: no stale warning or error; remove hidden.
    await closeDialog(d);
    assert.equal(d.nodes['#byok-warning'].hidden, true);
    assert.equal(d.nodes['#byok-warning'].textContent, '');
    currentProfile = null;
    getFailure = null;
    calls.length = 0;
    await d.actions['byok-open']();
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.empty']);
    assert.equal(d.nodes['#byok-warning'].hidden, true);
    assert.equal(d.nodes['#byok-warning'].textContent, '');
    visible = visibleDialogText(d);
    assert.ok(visible.includes(cat['byok.empty']));
    assert.equal(visible.includes(warningProbe), false, lang + ': empty profile shows no draft warning');
    assert.equal(visible.includes(cat['byok.failed']), false, lang + ': empty reopen shows no stale error');
    assert.equal(d.nodes['#byok-remove'].hidden, true);
    assert.deepEqual(calls.map((c) => c.cmd), ['byok_get']);

    // 8. Close, read failure: error visible, no stale warning; controls disabled.
    await closeDialog(d);
    getFailure = 'byok_unavailable';
    calls.length = 0;
    await d.actions['byok-open']();
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.unavailable']);
    assert.equal(d.nodes['#byok-warning'].hidden, true);
    assert.equal(d.nodes['#byok-warning'].textContent, '');
    visible = visibleDialogText(d);
    assert.ok(visible.includes(cat['byok.unavailable']));
    assert.equal(visible.includes(warningProbe), false, lang + ': read failure shows no stale draft warning');
    assert.equal(d.nodes['#byok-save'].disabled, true);
    assert.equal(d.nodes['#byok-remove'].hidden, true);
    assert.deepEqual(calls.map((c) => c.cmd), ['byok_get']);

    // 9. Close, reopen configured: warning returns with no stale read-failure text.
    await closeDialog(d);
    getFailure = null;
    currentProfile = clone(syntheticProfile);
    calls.length = 0;
    await d.actions['byok-open']();
    assert.equal(d.nodes['#byok-status'].textContent, cat['byok.configured']);
    assert.equal(d.nodes['#byok-warning'].hidden, false);
    visible = visibleDialogText(d);
    assert.ok(visible.includes(warningProbe));
    assert.equal(visible.includes(cat['byok.unavailable']), false, lang + ': configured reopen shows no stale error');
    assert.deepEqual(calls.map((c) => c.cmd), ['byok_get']);

    // 10. Switch language while open: warning updates to new language, old warning not retained.
    I.setLanguage(otherLang);
    I.applyStatic({ querySelectorAll: (selector) => selector === '[data-i18n]' ? [d.nodes['#byok-warning']] : [] });
    assert.equal(d.nodes['#byok-warning'].hidden, false);
    assert.equal(d.nodes['#byok-warning'].textContent, otherCat['byok.draft_warning']);
    visible = visibleDialogText(d);
    assert.ok(visible.includes(otherCat['byok.draft_warning']), lang + ': warning repaints in the new language');
    assert.equal(visible.includes(draftWarning), false, lang + ': old-language warning text is not retained');
    await closeDialog(d);
    assert.equal(d.nodes['#byok-warning'].hidden, true);
    assert.equal(d.nodes['#byok-warning'].textContent, '');
    assert.equal(d.nodes['#byok-warning'].textContent.includes(otherCat['byok.draft_warning']), false);
  }

  assert.deepEqual(sendAttempts, [], 'no prepare/review/chat_send command was ever attempted');
  assert.equal(totalSaveAttempts, 2, 'one fake failed save attempt per language');
  assert.equal(totalDeleteAttempts, 2, 'one fake failed remove attempt per language; no successful delete');
});

test('actual index.html keeps one hidden BYOK warning bound to its catalog key between status and actions', () => {
  const index = readFileSync(new URL('index.html', ui), 'utf8');
  const warningTags = [...index.matchAll(/<p\b[^>]*\bid="byok-warning"[^>]*>/g)];
  assert.equal(warningTags.length, 1, 'one #byok-warning element in the real index.html');
  assert.equal((index.match(/\bid="byok-warning"/g) || []).length, 1, 'warning id occurs exactly once');
  const tag = warningTags[0][0];
  assert.match(tag, /\bclass="[^"]*\bt-meta\b/, 'warning uses the existing t-meta style');
  assert.match(tag, /\bdata-i18n="byok\.draft_warning"/, 'warning binds the expected catalog key');
  assert.match(tag, /\bhidden(?:\s|>)/, 'warning starts hidden');
  assert.ok(en['byok.draft_warning'] && zh['byok.draft_warning'], 'both catalogs define the bound warning key');
  const anchors = ['id="byok-status"', 'id="byok-warning"', 'id="byok-remove"', 'id="byok-save"'];
  const positions = anchors.map((needle) => index.indexOf(needle));
  assert.ok(positions.every((pos) => pos >= 0), 'status, warning, remove and save anchors exist in the real index.html');
  assert.ok(positions[0] < positions[1] && positions[1] < positions[2] && positions[1] < positions[3],
    'warning sits after the status line and before the remove/save buttons');
});
