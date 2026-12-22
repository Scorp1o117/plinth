// Local interface font setting: synthetic, isolated UI checks for local preview, explicit apply/cancel/reset,
// saved-value reload, save-failure retry, special characters and unchanged fallback/monospace behavior.
// Run: node --test tools/test-settings-local-font.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
const js = (name) => new URL('../ui/js/' + name, import.meta.url).href;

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

function trackingStyle() {
  const props = new Map();
  return {
    fontFamily: '',
    setProperty(name, value) { props.set(name, String(value)); },
    removeProperty(name) { const old = props.get(name) || ''; props.delete(name); return old; },
    getPropertyValue(name) { return props.get(name) || ''; },
    keys() { return [...props.keys()]; },
  };
}

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: trackingStyle(), dataset: {}, children: [], offsetWidth: 0, open: false, isConnected: true,
    append(child) { node.children.push(child); }, remove() {},
    animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute(name, value) { (node._attrs ||= {})[name] = String(value); },
    getAttribute(name) { return node._attrs?.[name] ?? null; }, removeAttribute(name) { if (node._attrs) delete node._attrs[name]; },
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() {}, close() {},
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '',
    ...extra,
  };
  return node;
}

const toasts = [];
const toastHost = fakeEl({ append: (el) => { toasts.push(el); } });
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const settingsView = fakeEl({ id: 'settings-view' });
const fontInput = fakeEl({ id: 's-ui-font', tagName: 'INPUT', type: 'text', value: '' });
const fontPreview = fakeEl({ id: 'ui-font-preview', tagName: 'DIV' });
const fontStatus = fakeEl({ id: 'ui-font-status', tagName: 'SPAN' });
const fontButtons = {
  'ui-font-apply': fakeEl({ id: 'ui-font-apply', tagName: 'BUTTON', disabled: false }),
  'ui-font-cancel': fakeEl({ id: 'ui-font-cancel', tagName: 'BUTTON', disabled: false }),
  'ui-font-reset': fakeEl({ id: 'ui-font-reset', tagName: 'BUTTON', disabled: false }),
};
settingsView.contains = (node) => [fontInput, fontPreview, fontStatus, ...Object.values(fontButtons), settingsView].includes(node);
Object.defineProperty(settingsView, 'innerHTML', {
  get() { return this._html || ''; },
  set(v) { this._html = v; },
});

const ids = { 's-ui-font': fontInput, 'ui-font-preview': fontPreview, 'ui-font-status': fontStatus };
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: trackingStyle() },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=settings]') return settingsView;
    if (s === '#toasts') return toastHost;
    if (s === '#main') return main;
    if (s === '#project-body') return projectBody;
    if (s === '#settings-project') return project;
    const action = /^\[data-action="(ui-font-(?:apply|cancel|reset))"\]$/.exec(s);
    if (action) return fontButtons[action[1]];
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => ids[id] || null,
};

const clone = (v) => structuredClone(v);
let disk = { ui_font: '' };
let failSet = null;
let failGet = null;
let readback = null;
let gateArm = null;
const calls = [];
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, clone(req)]);
      if (cmd === 'settings_get') {
        if (failGet) throw failGet;
        return clone(readback ?? disk);
      }
      if (cmd === 'settings_set') {
        const patch = clone(req.patch || {});
        if (gateArm) {
          const g = gateArm;
          gateArm = null;
          g.request = patch;
          g.markStarted();
          await g.promise;
          if (g.fail) throw JSON.stringify({ code: 'settings_not_saved', params: { detail: g.detail || 'delayed failure' } });
          disk = { ...disk, ...patch };
          return clone(disk);
        }
        if (failSet) throw JSON.stringify({ code: 'settings_not_saved', params: { detail: failSet } });
        disk = { ...disk, ...patch };
        return clone(disk);
      }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const store = await import(js('store.js'));
const font = await import(js('font.js'));
const settings = await import(js('screens/settings.js'));
const { S } = store;

const toastText = () => toasts.map((el) => String(el.innerHTML || '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim());
const setCalls = () => calls.filter(([cmd]) => cmd === 'settings_set');
const defaultText = '"Resource Han Rounded", "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", system-ui, sans-serif';
const defaultDisplay = '"Resource Han Rounded", "Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI", system-ui, sans-serif';

function holdNextSet() {
  let markStarted;
  let release;
  const gate = {
    request: null, fail: false, detail: '',
    started: new Promise((r) => { markStarted = r; }),
    promise: new Promise((r) => { release = r; }),
    markStarted: () => markStarted(),
    release: () => release(),
  };
  gateArm = gate;
  return gate;
}

function reset(uiFont = '') {
  settings.actions['ui-font-cancel']();
  disk = { ui_font: uiFont };
  S.settings = clone(disk);
  S.legacy = null;
  calls.length = 0;
  toasts.length = 0;
  failSet = null;
  failGet = null;
  readback = null;
  gateArm = null;
  document.documentElement.style = trackingStyle();
  fontInput.value = '';
  fontInput.disabled = false;
  for (const b of Object.values(fontButtons)) b.disabled = false;
  fontPreview.style.fontFamily = '';
  fontStatus.textContent = '';
  settings.render();
  // Simulate a fresh boot reading the saved preference before the settings card is shown.
  font.applyUiFont(disk.ui_font);
  calls.length = 0;
  toasts.length = 0;
}
const inputAndPreview = (value) => {
  fontInput.value = value;
  settings.onInput({ target: fontInput });
};

test('the setting has bilingual accessible controls, a marked preview and unchanged defaults', () => {
  for (const key of ['settings.ui_font', 'settings.ui_font_hint', 'settings.ui_font_placeholder', 'settings.ui_font_apply', 'settings.ui_font_cancel', 'settings.ui_font_reset', 'settings.ui_font_preview', 'settings.ui_font_preview_text', 'settings.ui_font_invalid', 'settings.ui_font_not_saved']) {
    assert.equal(typeof en[key], 'string', `en ${key}`);
    assert.equal(typeof zh[key], 'string', `zh ${key}`);
  }
  assert.doesNotMatch(en['settings.ui_font_not_saved'], /\{detail\}|not saved|unchanged|restart|remain/i);
  assert.match(en['settings.ui_font_not_saved'], /confirm/i);
  assert.match(en['settings.ui_font_not_saved'], /check.*try again/i);
  assert.doesNotMatch(zh['settings.ui_font_not_saved'], /\{detail\}|未保存|保持原样|重启|保留/);
  assert.match(zh['settings.ui_font_not_saved'], /确认/);
  assert.match(zh['settings.ui_font_not_saved'], /检查.*重试/);
  assert.equal(font.DEFAULT_TEXT_STACK, defaultText);
  assert.equal(font.DEFAULT_DISPLAY_STACK, defaultDisplay);
  const tokens = readFileSync(new URL('../../../design/tokens/tokens.css', import.meta.url), 'utf8');
  assert.ok(tokens.includes(`--font-text: ${defaultText};`), 'default text stack matches generated tokens');
  assert.ok(tokens.includes(`--font-display: ${defaultDisplay};`), 'default display stack matches generated tokens');
  assert.ok(tokens.includes('--font-mono: "SF Mono", "Cascadia Mono", Consolas, "Microsoft YaHei UI", ui-monospace, monospace;'));
  const mainSrc = readFileSync(new URL('../ui/js/main.js', import.meta.url), 'utf8');
  assert.match(mainSrc, /applyUiFont\(S\.settings\?\.ui_font\)/, 'boot applies the saved preference');
  reset('');
  assert.ok(settingsView.innerHTML.includes('for="s-ui-font"'), 'label points to the input');
  assert.ok(settingsView.innerHTML.includes('id="s-ui-font"'), 'font input exists');
  assert.ok(settingsView.innerHTML.includes('aria-describedby="ui-font-hint ui-font-status"'));
  for (const action of ['ui-font-apply', 'ui-font-cancel', 'ui-font-reset']) assert.ok(settingsView.innerHTML.includes(`data-action="${action}"`), action);
  assert.ok(settingsView.innerHTML.includes('id="ui-font-preview"'));
  assert.ok(settingsView.innerHTML.includes('class="mono"'), 'monospace sample stays marked');
  assert.equal(fontInput.value, '');
  assert.equal(fontPreview.style.fontFamily, defaultText);
  assert.equal(fontStatus.textContent, '');
  assert.deepEqual(document.documentElement.style.keys(), [], 'default appearance adds no inline font override');
  assert.equal(setCalls().length, 0, 'rendering never saves');
});

test('typing previews locally without saving or touching the applied font; cancel restores the saved draft', async () => {
  reset('Saved Family');
  assert.equal(fontInput.value, 'Saved Family');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Family", ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-display'), `"Saved Family", ${defaultDisplay}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-mono'), '');

  inputAndPreview('Draft Family');
  assert.equal(fontPreview.style.fontFamily, `"Draft Family", ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Family", ${defaultText}`, 'preview is local only');
  assert.equal(document.documentElement.style.getPropertyValue('--font-display'), `"Saved Family", ${defaultDisplay}`);
  assert.deepEqual(disk, { ui_font: 'Saved Family' });
  assert.equal(setCalls().length, 0, 'typing does not save');

  // An unrelated redraw preserves the unsaved draft and preview.
  settings.render();
  font.applyUiFont(S.settings.ui_font);
  assert.equal(fontInput.value, 'Draft Family');
  assert.equal(fontPreview.style.fontFamily, `"Draft Family", ${defaultText}`);

  settings.actions['ui-font-cancel']();
  assert.equal(fontInput.value, 'Saved Family');
  assert.equal(fontPreview.style.fontFamily, `"Saved Family", ${defaultText}`);
  assert.equal(setCalls().length, 0, 'cancel does not save');
  assert.deepEqual(disk, { ui_font: 'Saved Family' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Family", ${defaultText}`);

  // Keyboard Escape cancels a draft, while Enter explicitly applies the input.
  inputAndPreview('Keyboard draft');
  let prevented = false;
  settings.onKey({ key: 'Escape', target: fontInput, preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(fontInput.value, 'Saved Family');
  assert.equal(fontPreview.style.fontFamily, `"Saved Family", ${defaultText}`);
  inputAndPreview('Keyboard Family');
  await settings.onKey({ key: 'Enter', target: fontInput, preventDefault() { prevented = true; } });
  assert.deepEqual(disk, { ui_font: 'Keyboard Family' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Keyboard Family", ${defaultText}`);
  settings.actions['ui-font-cancel']();
});

test('explicit apply saves one trimmed family safely, survives special characters, reloads and resets to default', async () => {
  reset('');
  const raw = '  Fam "one" \\ two, url(https://example.invalid/font); </code> 中文  ';
  const expected = 'Fam "one" \\ two, url(https://example.invalid/font); </code> 中文';
  const expectedFamily = '"Fam \\"one\\" \\\\ two, url(https://example.invalid/font); </code> 中文"';
  inputAndPreview(raw);
  assert.equal(setCalls().length, 0, 'no save before apply');
  assert.equal(fontPreview.style.fontFamily, `${expectedFamily}, ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), '', 'global font still default before apply');

  await settings.actions['ui-font-apply']({});
  assert.equal(setCalls().length, 1);
  assert.deepEqual(setCalls()[0][1], { patch: { ui_font: expected } }, 'only the single ui_font string is saved');
  assert.deepEqual(disk, { ui_font: expected });
  assert.equal(fontInput.value, expected);
  assert.equal(fontStatus.textContent, '');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `${expectedFamily}, ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-display'), `${expectedFamily}, ${defaultDisplay}`);
  assert.deepEqual(document.documentElement.style.keys().sort(), ['--font-display', '--font-text'], 'only text/display font names change');
  assert.equal(document.documentElement.style.getPropertyValue('--font-mono'), '', 'monospace stays on the bundled default stack');
  assert.equal(document.documentElement.dataset.theme, undefined, 'theme is untouched');
  assert.ok(toastText().length > 0, 'successful apply is acknowledged');

  // Simulate a fresh page reload: the saved value is applied and shown in the input.
  document.documentElement.style = trackingStyle();
  fontInput.value = '';
  fontPreview.style.fontFamily = '';
  font.applyUiFont(disk.ui_font);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `${expectedFamily}, ${defaultText}`);
  settings.render();
  assert.equal(fontInput.value, expected);
  assert.equal(fontPreview.style.fontFamily, `${expectedFamily}, ${defaultText}`);
  assert.ok(settingsView.innerHTML.includes('&lt;/code&gt; 中文'), 'the saved value is HTML-escaped in the input');
  assert.equal(settingsView.innerHTML.includes('Fam "one"'), false, 'quotes in the input are escaped');

  // Reset explicitly saves empty and removes both overrides; no other preference is touched.
  calls.length = 0;
  toasts.length = 0;
  await settings.actions['ui-font-reset']({});
  assert.equal(setCalls().length, 1);
  assert.deepEqual(setCalls()[0][1], { patch: { ui_font: '' } });
  assert.deepEqual(disk, { ui_font: '' });
  assert.equal(fontInput.value, '');
  assert.equal(fontPreview.style.fontFamily, defaultText);
  assert.deepEqual(document.documentElement.style.keys(), [], 'reset returns to the default appearance');
  assert.equal(document.documentElement.style.getPropertyValue('--font-mono'), '', 'monospace stays default');
});

test('invalid and stored arbitrary values stay safe, reject saving and never form a CSS list or URL', async () => {
  reset('');
  for (const invalid of ['Bad\nFont', 'Bad\tFont', 'x'.repeat(201), 'Bad\u0000Font', 42, null, {}]) {
    document.documentElement.style = trackingStyle();
    font.applyUiFont(invalid);
    assert.deepEqual(document.documentElement.style.keys(), [], 'invalid stored value falls back without inline CSS');
    assert.equal(fontPreview.style.fontFamily, defaultText);
  }
  reset('Bad\nStored');
  assert.equal(fontInput.value, '', 'invalid stored value is shown as default');
  assert.deepEqual(document.documentElement.style.keys(), []);

  for (const candidate of ['A, B', 'url(https://example.invalid/a.woff2)', 'system-ui', 'Fam </span> "quoted"']) {
    document.documentElement.style = trackingStyle();
    font.applyUiFont(candidate);
    assert.deepEqual(document.documentElement.style.keys().sort(), ['--font-display', '--font-text']);
    const text = document.documentElement.style.getPropertyValue('--font-text');
    assert.equal(text, `${font.cssFontFamily(candidate)}, ${defaultText}`, 'the whole input is one quoted family, never parsed as a list or URL');
    assert.equal(document.documentElement.style.getPropertyValue('--font-mono'), '');
  }

  reset('Saved');
  inputAndPreview('Bad\nDraft');
  assert.equal(fontStatus.textContent, en['settings.ui_font_invalid']);
  assert.equal(fontPreview.style.fontFamily, defaultText, 'invalid draft previews the safe default');
  assert.equal(fontInput.getAttribute('aria-invalid'), 'true');
  calls.length = 0;
  await settings.actions['ui-font-apply']({});
  assert.equal(setCalls().length, 0, 'invalid input is not saved');
  assert.deepEqual(disk, { ui_font: 'Saved' });
  assert.equal(fontInput.value, 'Bad\nDraft', 'invalid input remains for correction');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved", ${defaultText}`, 'applied font is unchanged');
});

test('composition Enter/Escape and keyCode 229 are left to the IME; normal keys still apply and cancel afterwards', async () => {
  reset('Saved Family');
  inputAndPreview('Unfinished Family');
  for (const ev of [
    { key: 'Enter', isComposing: true, keyCode: 13 },
    { key: 'Escape', isComposing: true, keyCode: 27 },
    { key: 'Enter', isComposing: false, keyCode: 229 },
    { key: 'Escape', isComposing: false, keyCode: 229 },
  ]) {
    let prevented = false;
    const out = settings.onKey({ ...ev, target: fontInput, preventDefault() { prevented = true; } });
    if (out?.then) await out;
    assert.equal(prevented, false, `${ev.key} (isComposing=${ev.isComposing}, keyCode=${ev.keyCode}) is not intercepted`);
  }
  assert.equal(setCalls().length, 0, 'composition keys never save');
  assert.deepEqual(disk, { ui_font: 'Saved Family' });
  assert.equal(fontInput.value, 'Unfinished Family', 'composition does not discard the draft');
  assert.equal(fontPreview.style.fontFamily, `"Unfinished Family", ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Family", ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-display'), `"Saved Family", ${defaultDisplay}`);

  // After composition ends, normal Enter still applies explicitly.
  let prevented = false;
  await settings.onKey({ key: 'Enter', isComposing: false, keyCode: 13, target: fontInput, preventDefault() { prevented = true; } });
  assert.equal(prevented, true, 'normal Enter is handled');
  assert.equal(setCalls().length, 1);
  assert.deepEqual(disk, { ui_font: 'Unfinished Family' });
  assert.equal(fontInput.value, 'Unfinished Family');

  // After composition ends, normal Escape still cancels a fresh draft.
  inputAndPreview('Another Draft');
  prevented = false;
  settings.onKey({ key: 'Escape', isComposing: false, keyCode: 27, target: fontInput, preventDefault() { prevented = true; } });
  assert.equal(prevented, true, 'normal Escape is handled');
  assert.equal(fontInput.value, 'Unfinished Family');
  assert.equal(fontPreview.style.fontFamily, `"Unfinished Family", ${defaultText}`);
});

test('save failure keeps the fixed message, never echoes raw errors, retains input and succeeds on retry', async () => {
  reset('Saved');
  const raw = 'Retry "font" \\ 中文';
  const expected = 'Retry "font" \\ 中文';
  inputAndPreview(raw);
  failSet = 'C:/private/raw-save-path.txt: disk full';
  const fixedError = en['settings.ui_font_not_saved'];
  const before = document.documentElement.style.getPropertyValue('--font-text');
  await settings.actions['ui-font-apply']({});
  assert.equal(setCalls().length, 1);
  assert.deepEqual(disk, { ui_font: 'Saved' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), before, 'failed save does not apply the draft globally');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved", ${defaultText}`);
  assert.equal(fontInput.value, raw, 'failed input is preserved for retry');
  assert.equal(fontStatus.textContent, fixedError, 'inline error uses the fixed safe copy');
  assert.ok(toastText().some((m) => m.includes(fixedError)), 'error toast uses the fixed safe copy');
  assert.ok(!toastText().some((m) => /Settings saved/i.test(m)), 'failure never claims success');
  assert.ok([fontStatus.textContent, ...toastText()].every((m) => !m.includes('disk full') && !m.includes('C:/private')), 'raw errors and paths are not echoed');
  assert.equal(fontPreview.style.fontFamily, `"Retry \\"font\\" \\\\ 中文", ${defaultText}`, 'preview keeps the pending draft');
  settings.render();
  assert.equal(fontInput.value, raw, 'a redraw keeps the retryable failed input');
  assert.equal(fontStatus.textContent, fixedError, 'the inline error survives a redraw');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), before, 'redraw still leaves the applied font unchanged');

  calls.length = 0;
  toasts.length = 0;
  failSet = null;
  await settings.actions['ui-font-apply']({});
  assert.equal(setCalls().length, 1);
  assert.deepEqual(disk, { ui_font: expected });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Retry \\"font\\" \\\\ 中文", ${defaultText}`);
  assert.equal(fontInput.value, expected);
  assert.equal(fontStatus.textContent, '');
  assert.ok(toastText().some((m) => /Settings saved/i.test(m)));

  // A reset save failure likewise leaves the saved font applied and allows retrying.
  calls.length = 0;
  failSet = 'C:/private/read-only-preference-with-secret.txt';
  await settings.actions['ui-font-reset']({});
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Retry \\"font\\" \\\\ 中文", ${defaultText}`);
  assert.deepEqual(disk, { ui_font: expected });
  assert.equal(fontInput.value, '');
  assert.equal(fontStatus.textContent, fixedError);
  assert.ok(!fontStatus.textContent.includes('read-only-preference'));
  calls.length = 0;
  toasts.length = 0;
  failSet = null;
  await settings.actions['ui-font-reset']({});
  assert.deepEqual(disk, { ui_font: '' });
  assert.deepEqual(document.documentElement.style.keys(), []);
  assert.equal(fontInput.value, '');
});

test('save failure with changed readback applies the readback value, keeps the failed draft and hides raw errors', async () => {
  reset('Initial');
  readback = { ui_font: 'Readback Changed' };
  failSet = 'C:/private/secret-permission-denied.txt';
  inputAndPreview('Draft To Retry');
  await settings.actions['ui-font-apply']({});
  assert.equal(setCalls().length, 1);
  assert.deepEqual(disk, { ui_font: 'Initial' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Readback Changed", ${defaultText}`);
  assert.equal(document.documentElement.style.getPropertyValue('--font-display'), `"Readback Changed", ${defaultDisplay}`);
  assert.equal(S.settings.ui_font, 'Readback Changed');
  assert.equal(fontInput.value, 'Draft To Retry');
  const fixed = en['settings.ui_font_not_saved'];
  assert.equal(fontStatus.textContent, fixed);
  assert.ok(toastText().some((m) => m.includes(fixed)));
  for (const message of [fontStatus.textContent, ...toastText()]) {
    assert.ok(!/secret-permission|permission-denied|C:\/private|not saved|unchanged|restart/i.test(message), message);
  }
  assert.equal(fontInput.disabled, false);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [false, false, false]);
  readback = null; failSet = null; calls.length = 0; toasts.length = 0;
  await settings.actions['ui-font-apply']({});
  assert.deepEqual(disk, { ui_font: 'Draft To Retry' });
  assert.equal(fontInput.value, 'Draft To Retry');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Draft To Retry", ${defaultText}`);
});

test('save failure with failing readback keeps the previous font, fixed message, draft and retry', async () => {
  reset('Saved Previous');
  failSet = 'C:/private/save-error.txt';
  failGet = 'C:/private/readback-error.txt';
  inputAndPreview('Retry After Failed Readback');
  const fixed = en['settings.ui_font_not_saved'];
  await settings.actions['ui-font-apply']({});
  assert.deepEqual(disk, { ui_font: 'Saved Previous' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Previous", ${defaultText}`);
  assert.equal(fontInput.value, 'Retry After Failed Readback');
  assert.equal(fontStatus.textContent, fixed);
  assert.ok(toastText().some((m) => m.includes(fixed)));
  assert.ok([fontStatus.textContent, ...toastText()].every((m) => !m.includes('C:/private') && !m.includes('save-error') && !m.includes('readback-error')));
  assert.equal(fontInput.disabled, false);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [false, false, false]);
  settings.render();
  assert.equal(fontInput.value, 'Retry After Failed Readback');
  assert.equal(fontStatus.textContent, fixed);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved Previous", ${defaultText}`);
  failSet = null; failGet = null; calls.length = 0; toasts.length = 0;
  await settings.actions['ui-font-apply']({});
  assert.deepEqual(disk, { ui_font: 'Retry After Failed Readback' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Retry After Failed Readback", ${defaultText}`);
  assert.equal(fontStatus.textContent, '');
});

test('a delayed save disables only font controls across redraws, ignores edits/actions and restores availability afterwards', async () => {
  reset('Saved');
  const gate = holdNextSet();
  inputAndPreview('Pending Family');
  calls.length = 0; toasts.length = 0;
  const pending = settings.actions['ui-font-apply']({});
  await gate.started;
  assert.equal(setCalls().length, 1);
  assert.deepEqual(gate.request, { ui_font: 'Pending Family' });
  assert.equal(fontInput.disabled, true);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [true, true, true]);
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Saved", ${defaultText}`);
  settings.render();
  assert.match(settingsView.innerHTML, /id="s-ui-font"[^>]*disabled/);
  for (const action of ['ui-font-apply', 'ui-font-cancel', 'ui-font-reset']) {
    assert.match(settingsView.innerHTML, new RegExp(`data-action="${action}"[^>]*disabled`), action);
  }
  assert.equal(fontInput.disabled, true);
  assert.equal(fontInput.value, 'Pending Family');
  fontInput.value = 'Late Edit';
  settings.onInput({ target: fontInput });
  assert.equal(fontInput.value, 'Pending Family', 'late input event cannot replace the in-flight draft');
  fontInput.value = 'Late Change';
  settings.onChange({ target: fontInput });
  assert.equal(fontInput.value, 'Pending Family');
  const count = setCalls().length;
  await settings.actions['ui-font-apply']({});
  settings.actions['ui-font-cancel']();
  await settings.actions['ui-font-reset']({});
  let prevented = false;
  settings.onKey({ key: 'Enter', target: fontInput, preventDefault() { prevented = true; } });
  settings.onKey({ key: 'Escape', target: fontInput, preventDefault() { prevented = true; } });
  assert.equal(prevented, false, 'busy font keys do not intercept');
  assert.equal(setCalls().length, count);
  assert.equal(fontInput.value, 'Pending Family');
  assert.equal(fontInput.disabled, true);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [true, true, true]);
  gate.release();
  await pending;
  assert.equal(fontInput.disabled, false);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [false, false, false]);
  assert.equal(fontInput.value, 'Pending Family');
  assert.deepEqual(disk, { ui_font: 'Pending Family' });
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Pending Family", ${defaultText}`);
  assert.equal(fontStatus.textContent, '');

  const gate2 = holdNextSet();
  inputAndPreview('Delayed Failure');
  calls.length = 0; toasts.length = 0;
  const fixed = en['settings.ui_font_not_saved'];
  const pending2 = settings.actions['ui-font-apply']({});
  await gate2.started;
  assert.equal(fontInput.disabled, true);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [true, true, true]);
  gate2.fail = true;
  gate2.detail = 'C:/private/delayed-error.txt';
  gate2.release();
  await pending2;
  assert.equal(fontInput.disabled, false);
  assert.deepEqual(Object.values(fontButtons).map((b) => b.disabled), [false, false, false]);
  assert.equal(fontInput.value, 'Delayed Failure');
  assert.equal(document.documentElement.style.getPropertyValue('--font-text'), `"Pending Family", ${defaultText}`);
  assert.equal(fontStatus.textContent, fixed);
  assert.ok(toastText().some((m) => m.includes(fixed)));
  assert.ok(toastText().every((m) => !m.includes('delayed-error') && !m.includes('C:/private')));
  calls.length = 0; toasts.length = 0;
  await settings.actions['ui-font-apply']({});
  assert.deepEqual(disk, { ui_font: 'Delayed Failure' });
});
