// The Command line card in Settings, without a window: inside an AppImage the card must not offer "Add plinth to my PATH".
//
// PR #114 made the desktop find the bundled command line at `$APPDIR/usr/lib/Plinth/plinth`, so the switch appeared while the
// app ran from an AppImage. `$APPDIR` is a temporary mount: the entry would be dead in the next terminal, so the card shows a
// note (and names the .deb) instead. The Windows setup, the .deb and a developer build keep the switch as it was.
//
// ui/js/clipath.js decides the state; it has no imports, so it is loaded here as a data URL the way
// tools/test-vision-state.mjs loads the vision state. The real catalogs are loaded too, so a state whose words are missing
// from en.json or zh-CN.json fails here and not on screen.
// Run: node --test tools/test-cli-path-state.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const { cliPathState } = await load('js/clipath.js');
const I = await load('js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });

// what cli_info reports for the app inside an AppImage (the mount is the temporary one the runtime makes)
const APPIMAGE_MOUNT = '/tmp/.mount_Plinth1a2b3c';
const appimage = {
  installed: true,
  path: `${APPIMAGE_MOUNT}/usr/lib/Plinth/plinth`,
  dir: `${APPIMAGE_MOUNT}/usr/lib/Plinth`,
  on_path: false,
  added_by_plinth: false,
  appimage: true,
  command: 'plinth',
};
// a real installation: the .deb's /usr/bin, the Windows setup, a developer build
const installed = (over = {}) => ({
  installed: true,
  path: '/usr/bin/plinth',
  dir: '/usr/bin',
  on_path: false,
  added_by_plinth: false,
  appimage: false,
  command: 'plinth',
  ...over,
});

test('inside the AppImage the card shows a note instead of the PATH switch', () => {
  const st = cliPathState(appimage);
  assert.equal(st.installed, true, 'the command is there, it is just not a folder that stays');
  assert.equal(st.switchShown, false, 'no switch to write the mount into the user PATH');
  assert.equal(st.lineKey, 'settings.cli_appimage_note');
  assert.equal(st.lineHasPath, false);
  for (const lang of ['zh-CN', 'en']) {
    I.setLanguage(lang);
    const line = I.t(st.lineKey);
    assert.match(line, /AppImage/, lang);
    assert.match(line, /\.deb/, `${lang}: the note names the package that does install on the PATH`);
    assert.doesNotMatch(line, /Add plinth to my PATH|把 plinth 加入我的 PATH/, lang);
  }
});

test('the .deb, the Windows install and a developer build keep the switch unchanged', () => {
  // off: the switch is shown unchecked, and the line gives the full path to call
  assert.deepEqual(cliPathState(installed()), { installed: true, switchShown: true, lineKey: 'settings.cli_try_full', lineHasPath: true });
  // on: checked, and the line names the short command instead
  assert.deepEqual(cliPathState(installed({ on_path: true })), { installed: true, switchShown: true, lineKey: 'settings.cli_try_short', lineHasPath: false });
  assert.deepEqual(cliPathState(installed({ added_by_plinth: true })), { installed: true, switchShown: true, lineKey: 'settings.cli_try_full', lineHasPath: true });
  // Windows: no `appimage` field at all means "not the AppImage", so the switch stays
  const win = cliPathState({
    installed: true,
    path: 'C:\\Users\\someone\\AppData\\Local\\Plinth\\plinth.exe',
    dir: 'C:\\Users\\someone\\AppData\\Local\\Plinth',
    on_path: true,
    added_by_plinth: true,
    command: 'plinth',
  });
  assert.equal(win.switchShown, true);
  assert.equal(win.lineKey, 'settings.cli_try_short');
  // a developer build: the command next to a target/debug app
  assert.equal(cliPathState(installed({ path: '/home/someone/plinth/target/debug/plinth', dir: '/home/someone/plinth/target/debug' })).switchShown, true);
  // `appimage: false` from the backend reads the same as no field
  assert.equal(cliPathState(installed({ appimage: false })).switchShown, true);
});

test('a build without the command says it is missing and shows no switch', () => {
  const missing = { installed: false, switchShown: false, lineKey: 'settings.cli_missing', lineHasPath: false };
  assert.deepEqual(cliPathState({ installed: false }), missing);
  assert.deepEqual(cliPathState({ installed: false, appimage: true }), missing, 'nothing to switch, AppImage or not');
  assert.deepEqual(cliPathState(null), missing, 'the card is not drawn before the answer arrives');
});

test('every line the card can show, and the switch it hides, has words in both languages', () => {
  // the keys cliPathState names, plus the switch's own label the AppImage path never draws
  const keys = ['settings.cli_missing', 'settings.cli_appimage_note', 'settings.cli_try_short', 'settings.cli_try_full', 'settings.cli_add_to_path'];
  for (const key of keys) {
    assert.equal(typeof en[key], 'string', `en ${key}`);
    assert.equal(typeof zh[key], 'string', `zh-CN ${key}`);
    assert.match(en[key], /[a-z]/, `en ${key} has words`);
    assert.match(zh[key], /[\u3400-\u9fff]/, `zh-CN ${key} has words`);
  }
  // the two languages describe the same case, so the note carries no parameter one of them would leave empty
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    assert.doesNotMatch(I.t('settings.cli_appimage_note'), /\{|\}/, `${lang}: the note takes no parameter`);
  }
});
