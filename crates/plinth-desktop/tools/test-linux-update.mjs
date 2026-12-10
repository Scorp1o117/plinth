// The Linux update card's mapping (ui/js/linuxupdate.js): which words and which buttons each state gets, for an AppImage
// and for a .deb. The two packages do not share a flow - the AppImage replaces itself and offers a restart, the .deb is
// only downloaded and its command is copied by the person - and the card must not pretend otherwise. Every key the module
// names is checked against both catalogs, so a state cannot fall back to an English sentence nobody translated.
// Run: node --test tools/test-linux-update.mjs   (from crates/plinth-desktop)
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/linuxupdate.js'), 'utf8');
const { LINUX_KINDS, linuxVisible, linuxView, linuxCopyText } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));

const appimage = { kind: 'appimage', current: '0.1.6', state: 'idle' };
const deb = { kind: 'deb', current: '0.1.6', state: 'idle' };
const withState = (s, extra) => ({ ...s, ...extra });

test('only a package install gets the Linux card', () => {
  assert.deepEqual(LINUX_KINDS, ['appimage', 'deb']);
  for (const s of [appimage, deb]) assert.equal(linuxVisible(s), true, s.kind);
  assert.equal(linuxVisible(null), false);
  assert.equal(linuxVisible({ kind: 'unmanaged', state: 'refused' }), false);
  assert.equal(linuxVisible({ kind: '', state: 'idle' }), false);
  // A dev build keeps the Windows-style card: an unmanaged status is not drawn here at all.
  assert.deepEqual(linuxView({ kind: 'unmanaged' }), { visible: false });
});

test('every state and reason names a key that exists in both languages', () => {
  const states = ['idle', 'checking', 'up_to_date', 'available', 'downloading', 'ready', 'downloaded', 'error'];
  const reasons = ['no_entry', 'bad_version', 'not_https', 'endpoint_https', 'not_release_host', 'bad_file_name', 'unmanaged', 'no_repo', 'unreachable', 'download_failed'];
  const keys = new Set();
  for (const state of states) {
    const v = linuxView(withState(appimage, { state, version: '0.1.7' }));
    keys.add(v.stateKey);
    keys.add(v.kindKey);
    keys.add(v.integrityKey);
    keys.add(v.elevationKey);
  }
  for (const reason of reasons) keys.add(linuxView(withState(deb, { state: 'refused', reason })).stateKey);
  for (const key of keys) {
    assert.equal(typeof en[key], 'string', `en.json is missing ${key}`);
    assert.equal(typeof zh[key], 'string', `zh-CN.json is missing ${key}`);
  }
  // The unsigned-package line and the no-elevation line are shared by both packages.
  assert.equal(linuxView(appimage).integrityKey, linuxView(deb).integrityKey);
});

test('an unknown reason falls back to the plain failure line instead of showing a code', () => {
  const v = linuxView(withState(deb, { state: 'refused', reason: 'something_new' }));
  assert.equal(v.stateKey, 'settings.linux_failed');
  assert.equal(v.detail, '');
});

test('the announced version offers a download for both packages, and a restart only for an AppImage', () => {
  const a = linuxView(withState(appimage, { state: 'available', version: '0.1.7', sha256: 'a'.repeat(64), size: 1234, file: 'Plinth_0.1.7_amd64.AppImage' }));
  assert.equal(a.show.download, true);
  assert.equal(a.show.relaunch, false, 'nothing has been replaced yet');
  assert.equal(a.show.check, true);
  assert.equal(a.sha256.length, 64, 'the sha256 from latest.json is shown');
  assert.equal(a.size, 1234);

  // The backend also sends the command while the .deb is only announced; it names a file that is not on disk yet.
  const d = linuxView(withState(deb, { state: 'available', version: '0.1.7', command: 'sudo apt install ./Plinth_0.1.7_amd64.deb' }));
  assert.equal(d.show.download, true);
  assert.equal(d.show.relaunch, false);
  assert.equal(d.command, '', 'no command before the file is downloaded');
  assert.equal(d.show.copy, false);
});

test('an AppImage that was replaced offers the restart and names the kept old copy', () => {
  const v = linuxView(withState(appimage, { state: 'ready', version: '0.1.7', path: '/home/someone/Apps/Plinth.AppImage', old: '/home/someone/Apps/Plinth.AppImage.old' }));
  assert.equal(v.stateKey, 'settings.linux_appimage_ready');
  assert.deepEqual(v.stateParams, { version: '0.1.7' });
  assert.equal(v.show.relaunch, true);
  assert.equal(v.show.download, false, 'the download already happened');
  assert.equal(v.show.copy, false);
  assert.equal(v.oldName, 'Plinth.AppImage.old');
});

test('a downloaded .deb never offers a restart, only the command, the copy and the folder', () => {
  const command = 'sudo apt install ./Plinth_0.1.7_amd64.deb';
  const v = linuxView(withState(deb, {
    state: 'downloaded',
    version: '0.1.7',
    command,
    folder: '/home/someone/Downloads',
    path: '/home/someone/Downloads/Plinth_0.1.7_amd64.deb',
  }));
  assert.equal(v.stateKey, 'settings.linux_deb_ready');
  assert.equal(v.show.relaunch, false, 'the app never replaces a root-owned file');
  assert.equal(v.show.download, false);
  assert.equal(v.show.copy, true);
  assert.equal(v.show.folder, true);
  assert.equal(v.command, command);
  assert.equal(linuxCopyText({ state: 'downloaded', command }), command);
  // Nothing is copied for a package that is only announced, or for an AppImage: there is no command to run.
  assert.equal(linuxCopyText({ state: 'available', command }), '');
  assert.equal(linuxCopyText({ state: 'ready', command }), '');
  assert.equal(linuxCopyText(null), '');
});

test('a failed download keeps the install and says so', () => {
  const v = linuxView(withState(appimage, { state: 'error', reason: 'download_failed', detail: 'the sha256 is ... , the manifest says ...' }));
  assert.equal(v.stateKey, 'settings.linux_failed');
  assert.match(v.detail, /sha256/);
  assert.equal(v.show.relaunch, false, 'a failed check never offers a restart');
  assert.equal(v.show.download, false);
  // The refusal of an insecure or foreign address shows its own line.
  for (const [reason, key] of [
    ['not_https', 'settings.linux_reason_not_https'],
    ['not_release_host', 'settings.linux_reason_not_release_host'],
    ['bad_file_name', 'settings.linux_reason_bad_file_name'],
    ['no_entry', 'settings.linux_reason_no_entry'],
  ]) {
    assert.equal(linuxView(withState(deb, { state: 'refused', reason })).stateKey, key, reason);
  }
});

test('a download in flight shows its bar and hides the check button', () => {
  const v = linuxView(withState(appimage, { state: 'downloading', version: '0.1.7', pct: 0.42 }));
  assert.equal(v.pct, 0.42);
  assert.equal(v.stateKey, 'settings.downloading_and_verifying');
  assert.equal(v.show.check, false);
  assert.equal(v.show.download, false);
  // A check in flight disables the button too, so one press cannot start two requests.
  assert.equal(linuxView(withState(appimage, { state: 'checking' })).show.check, false);
  // A pct that arrives out of range is clamped, never drawn past the bar.
  assert.equal(linuxView(withState(appimage, { state: 'downloading', pct: 3 })).pct, 1);
  assert.equal(linuxView(withState(appimage, { state: 'downloading' })).pct, 0);
});
