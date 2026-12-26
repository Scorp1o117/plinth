// Issue #292, items 1 and 2: the first-run card offers the folder models go in, and a folder picked by mistake can be
// taken back -- from the first-run card (undo) and from Settings -> Storage (remove from the list). Neither action may
// move or delete a model file, and the folder in use always stays, so the decisions live in one small module that both
// surfaces read (ui/js/datadir.js) and are held here without a browser.
// Run: node --test tools/test-datadir-292.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { canForget, choseOwn, folderOf, folderState, undoOf } from '../ui/js/datadir.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const read = (p) => readFileSync(path.join(here, '..', 'ui', 'js', p), 'utf8');
const BS = '\\';
const OLD = 'C:' + BS + 'Plinth';
const NEW = 'E:' + BS + 'Models' + BS + 'Plinth';

const settings = (root, { chosen = false, roots = [] } = {}) => ({
  library_root: root,
  library_root_chosen: chosen,
  library_roots_info: roots,
});

test('the card shows the folder the backend resolved, and says nothing when it named none', () => {
  assert.equal(folderOf(settings(OLD)), OLD);
  assert.equal(folderOf(settings('')), '', 'no invented folder: the card asks for one (#289)');
  assert.equal(folderOf(null), '');
  assert.equal(choseOwn(settings(OLD)), false, 'Plinth\'s own choice is not the person\'s');
  assert.equal(choseOwn(settings(OLD, { chosen: true })), true);
});

test('any listed folder can leave the list, and the folder in use cannot', () => {
  assert.ok(canForget({ path: NEW, active: false }));
  assert.ok(canForget({ path: '', resolved: NEW, active: false }), 'a row stored under another spelling is still a row');
  assert.equal(canForget({ path: NEW, active: true }), false, 'the library is here now, so it stays');
  assert.equal(canForget({ active: false }), false);
  assert.equal(canForget(null), false);
});

// A row can be stale while a switch is in flight or after another surface changed the folder; the effective folder the
// page reads is checked too, so the folder in use is never offered for removal even when its row says active: false.
test('the folder in use is protected even when a row claims it is not active', () => {
  const listed = { path: OLD, resolved: OLD, active: false };
  assert.equal(canForget(listed, OLD), false, 'same spelling');
  assert.equal(canForget(listed, OLD.toLowerCase() + BS), false, 'Windows case and trailing separator');
  assert.equal(canForget({ path: '', resolved: OLD, active: false }, OLD), false, 'matched through the resolved path');
  assert.equal(canForget(listed, NEW), true, 'another folder can still be removed');
});

test('a pick that changed the folder is undone to the one from before, and the new folder leaves the list', () => {
  const before = settings(OLD, { roots: [{ path: OLD, active: true }] });
  const after = settings(NEW, { chosen: true, roots: [{ path: OLD, active: false }, { path: NEW, active: true }] });
  assert.deepEqual(undoOf(before, after), { changed: true, canUndo: true, to: OLD, forget: NEW, automatic: true });
});

test('a folder that was already known stays known when a pick is undone', () => {
  const before = settings(OLD, { roots: [{ path: OLD, active: true }, { path: NEW, active: false }] });
  const after = settings(NEW, { chosen: true, roots: [{ path: OLD, active: false }, { path: NEW, active: true }] });
  assert.deepEqual(undoOf(before, after), { changed: true, canUndo: true, to: OLD, forget: '', automatic: true });
});

test('undo restores automatic selection only when the folder before the pick was Plinth\'s default', () => {
  const after = settings(NEW, { chosen: true, roots: [{ path: OLD, active: false }, { path: NEW, active: true }] });
  assert.equal(undoOf(settings(OLD, { roots: [{ path: OLD, active: true }] }), after).automatic, true, 'an automatic folder is restored as automatic');
  assert.equal(undoOf(settings(OLD, { chosen: true, roots: [{ path: OLD, active: true }] }), after).automatic, false, 'the person\'s own folder stays explicit');
});

test('the same folder under another spelling, and a cancelled picker, are nothing to undo', () => {
  const one = settings(OLD, { roots: [{ path: OLD, active: true }] });
  const spelled = settings(OLD + BS, { roots: [{ path: OLD, active: true }] });
  assert.equal(undoOf(one, spelled).changed, false);
  assert.deepEqual(undoOf(one, one), { changed: false, canUndo: false, to: '', forget: '', automatic: false }, 'no pick, no undo');
  assert.equal(undoOf(null, spelled).canUndo, false, 'there is no folder from before to go back to');
  assert.equal(undoOf(one, null).canUndo, false);
});

test('one folder however it is spelled: the known-row match does not depend on the spelling', () => {
  const before = settings(OLD, { roots: [{ path: NEW.slice(0, 2) + '/' + NEW.slice(3).replaceAll(BS, '/'), active: false }] });
  const after = settings(NEW, { chosen: true, roots: [{ path: NEW, active: true }] });
  assert.equal(undoOf(before, after).forget, '', 'a row spelled with forward slashes is the same folder');
});

// A switched path is recorded as the active library (the backend sets `active_library`), so the words under the folder
// would otherwise call Plinth's own default "your folder" the moment a pick is undone.
test('the words follow the folder the card opened with, not the switch that recorded it', () => {
  const origin = settings(OLD), pick = { changed: false, canUndo: false, to: '', forget: '', automatic: false };
  assert.equal(folderState(origin, origin, pick), 'default', 'Plinth\'s own choice');
  assert.equal(folderState(settings(OLD, { chosen: true }), origin, pick), 'default', 'the same folder, now the active library');
  assert.equal(folderState(settings(NEW, { chosen: true }), origin, { changed: true, canUndo: true, to: OLD, forget: NEW, automatic: true }), 'picked');
  assert.equal(folderState(settings(OLD, { chosen: true }), settings(OLD, { chosen: true }), pick), 'own', 'a folder the person chose');
  assert.equal(folderState(settings(OLD), null, pick), 'default', 'no origin: the backend flag decides');
});

// The wizard reuses the storage card's own safe flow: the folder checks and the path-only switch (`library_root_activate`
// with mode `path`). It must never ask for a move -- the first run has nothing to move, and a move is the one action that
// takes files away -- and its undo takes the folder out of the list without deleting it.
test('the first-run folder step only changes the path, and its undo forgets without deleting', () => {
  const onboarding = read('onboarding.js');
  assert.match(onboarding, /api\.pickFolder\(\)/, 'the same picker Settings uses');
  assert.match(onboarding, /api\.libraryRootActivate\(dir, 'path'\)/, 'the same checks, and only the path');
  assert.doesNotMatch(onboarding, /libraryRootActivate\([^)]*'move'\)/, 'the first run never moves a file');
  assert.doesNotMatch(onboarding, /libraryMoveCancel|libraryRootPlan/, 'no move is planned or cancelled here');
  assert.match(onboarding, /api\.libraryRootForget\(undo\.forget\)/, 'undo takes the mis-picked folder out of the list');
  assert.match(onboarding, /folderState\(S\.settings, FOLDER\.origin, undo\)/, 'the words follow the folder the card opened with');
});

// Switching the folder can change which models and engines are on screen (and clear or raise a library error):
// the welcome card reloads both after picking and after undoing, like Settings -> Storage's path-only switch.
test('switching or undoing the folder reloads the library and engine state', () => {
  const onboarding = read('onboarding.js');
  assert.match(onboarding, /import \{[^}]*\brefresh\b[^}]*\} from '\.\/store\.js'/, 'refresh comes from the store');
  assert.match(onboarding, /import \{[^}]*\binvalidateInstancesScope\b[^}]*\} from '\.\/store\.js'/, 'library scope invalidation comes from the store');
  assert.match(onboarding, /S\.settings = r\.settings;[\s\S]{0,400}?await refresh\(\['library', 'engines'\]\)\.catch\(\(\) => \{\}\);/, 'a pick reloads the library and engines for the new folder');
  assert.equal((onboarding.match(/await refresh\(\['library', 'engines'\]\)\.catch/g) || []).length, 2, 'both pick and undo reload');
});

// A cancelled picker writes nothing, a failed switch keeps the previous folder and any earlier undo offer, and a pick of
// the folder already in use is not recorded as a change. "Keep this folder" commits the card's folder and removes the
// undo offer; all three decisions live in the action handlers and are held here against the source.
test('a cancelled or failed pick leaves the folder alone, and a real pick keeps its undo until kept', () => {
  const onboarding = read('onboarding.js');
  assert.match(onboarding, /if \(dir\) \{[\s\S]{0,350}?const picked = undoOf\(before, r\.settings\);/, 'only a returned folder is switched, and through undoOf');
  assert.match(onboarding, /if \(picked\.changed\) \{[\s\S]{0,200}?FOLDER\.before = before; FOLDER\.after = r\.settings; FOLDER\.kept = false;/, 'only a real switch records the undo and clears keep');
  assert.match(onboarding, /catch \(e\) \{ FOLDER\.error = e\.message \|\| String\(e\); \}/, 'a refusal is shown on the card, not turned into a success');
  assert.match(onboarding, /async 'onb-folder-keep'\(\) \{[\s\S]{0,900}?!choseOwn\(S\.settings\)[\s\S]{0,500}?S\.settings = await api\.libraryRootKeep\(\)[\s\S]{0,500}?FOLDER\.kept = true; FOLDER\.before = null; FOLDER\.after = null;/, 'Keep commits the pick and pins an automatic folder');
  assert.match(onboarding, /const undo = FOLDER\.kept \? \{ changed: false, canUndo: false, to: '', forget: '', automatic: false \} : undoOf\(FOLDER\.before, FOLDER\.after\);/, 'a kept pick offers no undo');
  assert.match(onboarding, /\$\{root && !FOLDER\.kept \? `<button[^`]*data-action="onb-folder-keep"/, 'Keep is offered only before it is clicked');
});

// Issue #292 review: a pick made from Plinth's automatic folder must be undone back to automatic selection (not pinned as
// the person's own), and "Keep this folder" must save an automatic folder as the explicit choice so a later restart
// with another disk having more free space keeps it.
test('undo returns to automatic selection and Keep pins the automatic folder', () => {
  const onboarding = read('onboarding.js');
  assert.match(onboarding, /import \{ choseOwn, folderOf, folderState, undoOf \} from '\.\/datadir\.js'/, 'the card knows whether the folder was the person\'s');
  assert.match(onboarding, /if \(undo\.automatic\) \{[\s\S]{0,350}?S\.settings = await api\.libraryRootAutomatic\(\);/, 'automatic folders are unpinned through the backend');
  assert.match(onboarding, /if \(!choseOwn\(S\.settings\)\) \{[\s\S]{0,400}?S\.settings = await api\.libraryRootKeep\(\)/, 'Keep checks and pins an automatic folder through its own command');
  assert.doesNotMatch(onboarding, /libraryRootActivate\(root/, 'Keep does not use a same-folder path switch that would pin a pick');
  assert.equal((onboarding.match(/api\.libraryRootAutomatic\(\)/g) || []).length, 1, 'automatic restore is only for undo');
});

test('Settings offers the removal on a listed folder only, through the one confirm dialog', () => {
  const settingsJs = read('screens/settings.js');
  assert.match(settingsJs, /canForget\(r, cur\) \? `<button[^`]*data-action="storage-forget"/, 'the button is gated by canForget and the effective folder');
  assert.match(settingsJs, /api\.libraryRootForget\(path\)/, 'the command it calls');
  assert.doesNotMatch(settingsJs, /storage-forget[\s\S]{0,400}?library_root_activate'?[^)]*move/, 'removing is never a move');
});
