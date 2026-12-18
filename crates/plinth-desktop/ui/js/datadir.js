// The folder models and downloads go in, as the first-run card and Settings → Storage talk about it (issue #292: the
// wizard had no folder step, and a folder picked by mistake had no way out of the known list). The decisions are here
// so both surfaces say the same thing and a test can hold them without a browser.
//
// No default is picked here. The backend keeps it (`Library::default_root`, #289: the person's own folder, never the
// filesystem root), and every change below only changes the path (`library_root_activate`, mode `path`): no model file
// is moved or deleted, and removing a folder from the list is not a delete.
import { sameLibrary } from './libroot.js';

/** The folder the library uses now, as the backend resolved it. Empty when the backend names none (#289). */
export const folderOf = (settings) => String(settings?.library_root || '');

/** Whether the folder in use is one the person chose, rather than Plinth's own choice for this PC. */
export const choseOwn = (settings) => !!settings?.library_root_chosen;

/**
 * Whether a known folder may be taken out of the list: any folder but the one in use. The folder in use is what the
 * library is now, so it stays (`Settings::validate` would put it back anyway, and the backend refuses it with
 * `lib_root_in_use`); the person switches first. `root` is the effective folder the page reads, checked as well so a
 * stale `active` flag on a row can never offer to take the folder in use out of the list.
 */
export const canForget = (row, root = '') => {
  if (!row || row.active || !(row.path || row.resolved)) return false;
  if (root && (sameLibrary(row.path, root) || sameLibrary(row.resolved, root))) return false;
  return true;
};

/**
 * What undoing a folder the first-run card switched to takes: back to the folder that was in use before, and out of
 * the known list again when the switch had added it. `before` is the settings copy from before the choice, `after`
 * the one the backend returned. A pick that changed nothing (the same folder, or a cancelled picker) undoes nothing.
 * `automatic` records that the folder before was Plinth's automatic choice (`library_root_chosen` false), so undo
 * clears the explicit choice (`library_root_automatic`) instead of pinning that folder as the person's own.
 */
export function undoOf(before, after) {
  const was = folderOf(before), now = folderOf(after);
  if (!was || !now || sameLibrary(was, now)) return { changed: false, canUndo: false, to: '', forget: '', automatic: false };
  const known = (before?.library_roots_info || []).some((r) => sameLibrary(r.path, now) || sameLibrary(r.resolved, now));
  return { changed: true, canUndo: true, to: was, forget: known ? '' : now, automatic: !choseOwn(before) };
}

/**
 * The line the first-run card says under the folder: it picked one a moment ago (`picked`), the folder in use is the
 * person's own (`own`), or it is Plinth's choice for this PC (`default`). A switched path is recorded as the active
 * library even when the folder is Plinth's own, so a folder that is still the one the card opened with keeps the words
 * it had then — an undo does not turn Plinth's default into the person's pick.
 */
export function folderState(settings, origin, pick) {
  if (pick?.canUndo) return 'picked';
  const base = origin && sameLibrary(folderOf(origin), folderOf(settings)) ? origin : settings;
  return choseOwn(base) ? 'own' : 'default';
}
