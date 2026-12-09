// Issue #79: the badge mapping in js/updatebadge.js. The badge is a second face of the state the Updates
// card already watches, so this pins the contract between them: which states show the pill at all, which
// of the card's own words each state uses, and which of the card's buttons the panel offers. No webview:
// the module is imported as a data URL, the way test-update-card.mjs does it, and the wording keys are
// checked against the real catalogs so the badge can never invent a sentence the card does not say.
// Run: node --test tools/test-update-badge.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/updatebadge.js'), 'utf8');
const { badgeView, badgeVisible, badgeVersion, BADGE_STATES } =
  await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

test('the pill shows only while an update is on its way', () => {
  for (const state of ['idle', 'checking', 'none', 'no_source', 'error', '', undefined])
    assert.equal(badgeVisible({ state }), false, `${state} stays hidden`);
  for (const state of BADGE_STATES) assert.equal(badgeVisible({ state }), true, `${state} shows`);
  assert.deepEqual(BADGE_STATES, ['available', 'downloading', 'ready', 'installing']);
  assert.equal(badgeVisible(null), false);
  assert.equal(badgeVisible(undefined), false);
  assert.equal(badgeVisible({}), false);
});

test('available: the pill, the card words and both card buttons', () => {
  const v = badgeView({ state: 'available', version: '0.1.5', notes: 'What changed' });
  assert.equal(v.visible, true);
  assert.equal(v.version, '0.1.5');
  assert.equal(v.labelKey, 'app.new_version_available');
  assert.equal(v.statusKey, 'settings.new_version');
  assert.deepEqual(v.statusParams, { version: '0.1.5' });
  assert.equal(v.installNow, true);
  assert.equal(v.installLater, true);
  assert.equal(v.progressPct, null);
});

test('downloading: the card progress wording and a clamped percent, no buttons', () => {
  const v = badgeView({ state: 'downloading', version: '0.1.5', pct: 0.42 });
  assert.equal(v.visible, true);
  assert.equal(v.labelKey, 'app.downloading_update');
  assert.equal(v.statusKey, 'settings.downloading_and_verifying');
  assert.equal(v.progressPct, 0.42);
  assert.equal(v.installNow, false);
  assert.equal(v.installLater, false);
  assert.equal(badgeView({ state: 'downloading', pct: 2 }).progressPct, 1);
  assert.equal(badgeView({ state: 'downloading', pct: -1 }).progressPct, 0);
  assert.equal(badgeView({ state: 'downloading' }).progressPct, 0);
});

test('ready: downloaded and verified, install-now only (never a second download)', () => {
  const v = badgeView({ state: 'ready', version: '0.1.5', pending: { version: '0.1.5' } });
  assert.equal(v.visible, true);
  assert.equal(v.labelKey, 'app.update_ready');
  assert.equal(v.statusKey, 'settings.downloaded_and_signature_verified_it');
  assert.equal(v.installNow, true);
  assert.equal(v.installLater, false);
});

test('installing: the card installing words, and nothing left to press', () => {
  const v = badgeView({ state: 'installing', version: '0.1.5' });
  assert.equal(v.visible, true);
  assert.equal(v.labelKey, 'app.installing_update');
  assert.equal(v.statusKey, 'settings.installing_plinth_will_reopen');
  assert.equal(v.installNow, false);
  assert.equal(v.installLater, false);
});

test('checking, none, no_source, idle and error never show the pill', () => {
  for (const state of ['idle', 'checking', 'none', 'no_source']) {
    const v = badgeView({ state, version: '0.1.5' });
    assert.equal(v.visible, false, state);
    assert.equal(v.installNow, false, state);
    assert.equal(v.installLater, false, state);
  }
  // A failed download is not an update on its way: the pill is gone, but an already-open panel can
  // still say the card's failure word instead of spinning forever.
  const err = badgeView({ state: 'error', version: '0.1.5' });
  assert.equal(err.visible, false);
  assert.equal(err.statusKey, 'settings.failed');
});

test('the version comes from the announcement, else from the kept package', () => {
  assert.equal(badgeVersion({ version: '0.2.0' }), '0.2.0');
  assert.equal(badgeVersion({ state: 'ready', pending: { version: '0.1.5' } }), '0.1.5');
  assert.equal(badgeVersion({ version: ' 0.2.0 ' }), '0.2.0');
  assert.equal(badgeVersion({}), '');
  assert.equal(badgeVersion(null), '');
});

test('every key the badge uses exists in both catalogs (the card\'s own wording)', () => {
  const cardKeys = new Set();
  const settings = readFileSync(path.join(ui, 'js/screens/settings.js'), 'utf8');
  for (const m of settings.matchAll(/lz\('([a-z0-9_.]+)'\)/g)) cardKeys.add(m[1]);
  for (const m of settings.matchAll(/th\('([a-z0-9_.]+)'/g)) cardKeys.add(m[1]);
  for (const m of settings.matchAll(/t\('([a-z0-9_.]+)'/g)) cardKeys.add(m[1]);
  const states = ['available', 'downloading', 'ready', 'installing', 'error', 'none', 'checking', 'idle', 'no_source'];
  const keys = new Set();
  for (const state of states) {
    const v = badgeView({ state, version: '0.1.5', pct: 0.5 });
    if (v.labelKey) keys.add(v.labelKey);
    if (v.statusKey) keys.add(v.statusKey);
  }
  for (const k of keys) {
    assert.ok(k in en, `${k} in en.json`);
    assert.ok(k in zh, `${k} in zh-CN.json`);
    // The status words are the card's own (settings.*); the pill labels are the top-bar's (app.*).
    if (k.startsWith('settings.')) assert.ok(cardKeys.has(k) || k === 'settings.failed', `${k} is a word the Updates card uses`);
  }
  // The pill text is the quiet proposed wording, not a sentence: at most three words, with the arrow
  // glyph the issue shows replaced by the download icon the shell draws beside the text.
  for (const k of ['app.new_version_available', 'app.update_ready', 'app.downloading_update', 'app.installing_update']) {
    assert.ok(en[k].split(' ').length <= 3, `${k} is short: ${en[k]}`);
    assert.ok(zh[k].length <= 8, `${k} is short: ${zh[k]}`);
  }
});

test('the badge module starts no poll of its own', () => {
  // The shell owns the only update check (lifecycle.rs + the card's Check button). The badge module
  // must stay a pure mapping: no timer, no fetch, no command call.
  for (const banned of ['setInterval', 'setTimeout', 'fetch(', 'updateCheck', 'updateDownload', 'invoke'])
    assert.ok(!source.includes(banned), `updatebadge.js must not contain ${banned}`);
});
