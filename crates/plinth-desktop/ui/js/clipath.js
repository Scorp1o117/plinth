// The Command line card in Settings: whether the "Add plinth to my PATH" switch is there, and the line under the path.
//
// `cli_info` reports two facts this reads: `installed` (the bundled `plinth` was found) and `appimage` (this run is the app
// inside an AppImage). The AppImage keeps its copy at `$APPDIR/usr/bin/plinth` (0.1.5 and 0.1.6 had it at
// `$APPDIR/usr/lib/Plinth/plinth`), and `$APPDIR` is a mount that is gone when the app exits, so an entry written there
// would be dead in the next terminal: the card shows a note instead of the switch. Windows, the `.deb`'s `/usr/bin` and a
// developer build keep the switch as it was.
//
// This module has no imports, so tools/test-cli-path-state.mjs loads it as a data URL.

/**
 * What the card shows for one `cli_info` answer. `lineKey` is the catalog key of the line under the path; `lineHasPath`
 * says whether it takes the path as a parameter (the "call it by its full path" line does).
 */
export function cliPathState(info) {
  const c = info || {};
  if (!c.installed) {
    return { installed: false, switchShown: false, lineKey: 'settings.cli_missing', lineHasPath: false };
  }
  if (c.appimage) {
    return { installed: true, switchShown: false, lineKey: 'settings.cli_appimage_note', lineHasPath: false };
  }
  return {
    installed: true,
    switchShown: true,
    lineKey: c.on_path ? 'settings.cli_try_short' : 'settings.cli_try_full',
    lineHasPath: !c.on_path,
  };
}
