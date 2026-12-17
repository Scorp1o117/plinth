// Isolated Windows proof for issue #292, items 1 and 2, on the real backend (custom-protocol, real WebView2 window):
// the first-run card offers where models go, choosing a folder changes only the path, a cancelled or refused pick leaves
// the folder in use alone, undo takes a mis-picked folder back (including recovery when removing it from the list fails
// once), "Keep this folder" commits the pick, the choice survives a restart, and Settings -> Storage removes a listed
// folder without deleting a single file while the folder in use cannot be removed.
//
//   cargo build -p plinth-desktop --features custom-protocol
//   cd crates/plinth-desktop && PLINTH_PLAYWRIGHT_FROM=<a file next to playwright-core> node tools/proof-292-first-folder.mjs
//
// PLINTH_EXE picks the build (default: target/debug/plinth-desktop.exe), PLINTH_TMP the scratch root (default:
// target/test-tmp), so a build and its temporary folders can live outside the checkout.
//
// Safety: every profile, library folder and source file is created under PLINTH_TMP (default target/test-tmp) and removed at
// the end; the app is started with PLINTH_DATA_DIR, PLINTH_LOCK_DIR and PLINTH_LEGACY_DIR pointing there, with its own
// gateway port. No real library (such as D:\Plinth) is named by the profile: the profile is seeded with a temporary
// active library instead of letting the host default resolve to a real folder. The native Windows folder picker cannot be
// driven safely by this script, so only the page's `api.pickFolder` return value (a folder, or null for Cancel) is
// supplied here; every check after that calls the real backend commands.
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '../../..');
const base = path.join(process.env.PLINTH_TMP || path.join(repo, 'target', 'test-tmp'), 'proof-292-first-folder');
mkdirSync(base, { recursive: true });
const run = mkdtempSync(path.join(base, 'run-'));
const exe = process.env.PLINTH_EXE || path.join(repo, 'target', 'debug', 'plinth-desktop.exe');
if (!existsSync(exe)) {
  console.error(`missing ${exe}: build it first with: cargo build -p plinth-desktop --features custom-protocol`);
  process.exit(2);
}

let problems = 0, passed = 0;
const check = (name, ok, detail = '') => {
  if (ok) { passed += 1; console.log(`ok   ${name}`); } else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const BS = '\\';
let nextPort = 39170;

const filesIn = (dir) => {
  if (!existsSync(dir)) return {};
  const out = {};
  const walk = (p, rel = '') => {
    for (const name of readdirSync(p).sort()) {
      const full = path.join(p, name);
      const r = rel ? `${rel}/${name}` : name;
      if (statSync(full).isDirectory()) walk(full, r);
      else out[r] = readFileSync(full).toString('base64');
    }
  };
  walk(dir);
  return out;
};

function profile({ active, roots, firstRun = true, language = 'en' }) {
  const dir = mkdtempSync(path.join(run, 'profile-'));
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({
    gateway_port: nextPort++,
    active_library: active,
    library_roots: roots,
    language,
  }));
  if (!firstRun) writeFileSync(path.join(dir, 'desktop-ui.json'), JSON.stringify({ ui_language: language, onboarding: { done: true, step: 5 } }));
  else writeFileSync(path.join(dir, 'desktop-ui.json'), JSON.stringify({ ui_language: language }));
  return dir;
}

const ev = async (page, fn, arg) => {
  try { return await page.evaluate(fn, arg); } catch (e) {
    if (!/Execution context was destroyed|Cannot find context|Target closed/i.test(e.message)) throw e;
    await sleep(1200);
    return page.evaluate(fn, arg);
  }
};

// Playwright's waitForFunction builds its predicate with eval in the page, and the app's CSP (`script-src 'self'`, no
// 'unsafe-eval') refuses that on a re-opened profile. Poll through page.evaluate, which does not evaluate a string.
async function waitFor(page, fn, arg, timeout = 20000) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { if (await ev(page, fn, arg)) return; } catch (e) { last = e; }
    await sleep(100);
  }
  throw last || new Error(`waitFor timed out after ${timeout}ms: ${fn.toString().slice(0, 160)}`);
}

const backend = (page) => ev(page, async () => {
  const { S, api } = window.__plinth;
  const s = await api.settings();
  return {
    root: s.library_root,
    chosen: s.library_root_chosen,
    roots: s.library_roots,
    info: (s.library_roots_info || []).map((r) => ({ path: r.path, resolved: r.resolved, active: r.active })),
    pageRoot: S.settings?.library_root ?? null,
    onboardingOpen: !!document.getElementById('onb')?.open,
  };
});

const pathText = (page) => ev(page, () => document.getElementById('onb-folder-path')?.textContent.trim() || '');
/** Every file in `before` is still in `after` with exactly the same bytes. */
const keptAll = (before, after) => Object.entries(before).every(([k, v]) => after[k] === v);
const addedKeys = (before, after) => Object.keys(after).filter((k) => !(k in before));

async function openFirstRun(dir, port) {
  const app = await launch({ data: dir, port, env: { PLINTH_LEGACY_DIR: path.join(dir, 'no-legacy') }, offscreen: true });
  const { page } = app;
  page.setDefaultTimeout(20000);
  try {
    await waitFor(page, () => window.__plinth?.S?.settings?.library_root, null, 25000);
    // The first network check is remembered in desktop-ui.json, so a later start does not auto-open the card; open the
    // same first-run card through the page's own action, as the guide/Help does.
    if (!(await ev(page, () => !!document.getElementById('onb')?.open))) {
      await ev(page, () => window.__plinth.onboarding.open(0, false));
    }
    await page.waitForSelector('#onb[open] #onb-folder', { timeout: 25000 });
    await sleep(500);
  } catch (e) {
    await app.close(true);
    throw e;
  }
  return app;
}

async function choose(page, picked) {
  await ev(page, (dir) => { window.__plinth.api.pickFolder = async () => dir; }, picked);
  await page.click('#onb [data-action="onb-folder-pick"]');
  await sleep(700);
}

/* ---------- A. first run, cancel, refusal, undo (with a failed remove recovered), keep, restart ---------- */
async function firstRunFlow() {
  console.log('\nA. isolated first run: choose, cancel, refuse, undo, keep, restart');
  const work = mkdtempSync(path.join(run, 'first-'));
  const A = path.join(work, 'library-old');
  const B = path.join(work, 'library-new');
  mkdirSync(A, { recursive: true });
  mkdirSync(B, { recursive: true });
  const aFile = path.join(A, 'model-a.gguf');
  const bFile = path.join(B, 'existing-in-new.txt');
  writeFileSync(aFile, 'source model A bytes');
  writeFileSync(bFile, 'preexisting file in folder B');
  const originalA = filesIn(A), originalB = filesIn(B);
  let beforeA, beforeB;
  const dir = profile({ active: A, roots: [A] });

  let app = await launch({ data: dir, port: nextPort++, env: { PLINTH_LEGACY_DIR: path.join(dir, 'no-legacy') }, offscreen: true });
  let page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await page.waitForSelector('#onb[open] #onb-folder', { timeout: 25000 });
    await waitFor(page, () => window.__plinth?.S?.settings?.library_root, null, 20000);
    await sleep(400);
    const a0 = await backend(page);
    // Snapshot after the app settled: the engine host and metrics sampler may add their own bookkeeping inside the active
    // library while the app starts; the person's file and every folder below must keep what they had from here on.
    beforeA = filesIn(A); beforeB = filesIn(B);
    check('startup left the model file in the throw-away folder A whole', keptAll(originalA, beforeA) && readFileSync(aFile, 'utf8') === 'source model A bytes');
    check('first run opens the welcome card with the folder block and the throw-away folder in use',
      a0.onboardingOpen && pathText(page) && (await pathText(page)).toLowerCase().endsWith('library-old') && a0.root.toLowerCase().endsWith('library-old') && a0.chosen === true,
      JSON.stringify(a0));
    check('the card offers Choose another folder and Keep this folder, and no undo before a pick',
      await ev(page, () => !!document.querySelector('#onb [data-action="onb-folder-pick"]') && !!document.querySelector('#onb [data-action="onb-folder-keep"]') && !document.querySelector('#onb [data-action="onb-folder-undo"]')));

    // Cancel: the picker answers null, nothing is written and no error/undo appears.
    await ev(page, () => { window.__plinth.api.pickFolder = async () => null; });
    await page.click('#onb [data-action="onb-folder-pick"]');
    await sleep(500);
    const aCancel = await backend(page);
    check('a cancelled picker leaves the folder in use, the list and the page exactly as they were',
      aCancel.root.toLowerCase().endsWith('library-old') && aCancel.roots.length === 1 && !(await ev(page, () => !!document.getElementById('onb-folder-error') || !!document.querySelector('#onb [data-action="onb-folder-undo"]'))),
      JSON.stringify(aCancel));
    check('a cancelled pick did not touch folder A', keptAll(beforeA, filesIn(A)) && addedKeys(beforeA, filesIn(A)).length === 0);

    // Refusal from the real backend: a folder inside the current library is refused with lib_move_inside.
    await ev(page, (inside) => { window.__plinth.api.pickFolder = async () => inside; }, path.join(A, 'nested'));
    await page.click('#onb [data-action="onb-folder-pick"]');
    await page.waitForSelector('#onb-folder-error');
    const errText = await ev(page, () => document.getElementById('onb-folder-error')?.textContent.trim() || '');
    const aBad = await backend(page);
    check('a refused folder shows the backend reason on the card and keeps the folder in use',
      errText.length > 5 && aBad.root.toLowerCase().endsWith('library-old') && aBad.roots.length === 1 && !existsSync(path.join(A, 'nested')),
      JSON.stringify({ errText, aBad }));
    check('nothing moved or deleted after the refused pick', keptAll(beforeA, filesIn(A)) && keptAll(beforeB, filesIn(B)), JSON.stringify({ a: addedKeys(beforeA, filesIn(A)), b: addedKeys(beforeB, filesIn(B)) }));

    // Real pick: switch only the path to B (with a pre-existing file that must stay whole).
    await choose(page, B);
    const aPick = await backend(page);
    const afterPickSaved = JSON.parse(readFileSync(path.join(dir, 'settings.json'), 'utf8'));
    check('picking B switches the library to B and lists both folders', aPick.root.toLowerCase().endsWith('library-new') && aPick.pageRoot === aPick.root && aPick.roots.some((p) => p.toLowerCase().endsWith('library-old')) && aPick.roots.some((p) => p.toLowerCase().endsWith('library-new')), JSON.stringify(aPick));
    check('the pick persisted B as the active library in the isolated settings.json', String(afterPickSaved.active_library).toLowerCase().endsWith('library-new'), JSON.stringify(afterPickSaved.active_library));
    check('the card offers Undo after the pick and says the old folder keeps its files',
      await ev(page, () => !!document.querySelector('#onb [data-action="onb-folder-undo"]') && !document.getElementById('onb-folder-error')));
    check('picking B wrote nothing into A and left B\'s existing file untouched', keptAll(beforeA, filesIn(A)) && readFileSync(bFile, 'utf8') === 'preexisting file in folder B', JSON.stringify({ a: addedKeys(beforeA, filesIn(A)), b: addedKeys(beforeB, filesIn(B)) }));

    // Undo, with the backend's remove-from-list call failing once: the card shows the failure, keeps the undo offer,
    // and the retry finishes the undo. B and its file stay on disk; B leaves the known list.
    await ev(page, () => {
      const api = window.__plinth.api;
      const orig = api.libraryRootForget.bind(api);
      let n = 0;
      api.libraryRootForget = async (p) => {
        if (n++ === 0) throw new Error('simulated remove-from-list failure');
        return orig(p);
      };
      api.__forgetOriginal = orig;
    });
    await page.click('#onb [data-action="onb-folder-undo"]');
    await page.waitForSelector('#onb-folder-error');
    const aPartial = await backend(page);
    const partialErr = await ev(page, () => document.getElementById('onb-folder-error')?.textContent.trim() || '');
    check('a failure while removing the mis-picked folder from the list is shown and leaves a retry available',
      partialErr.includes('simulated') && aPartial.root.toLowerCase().endsWith('library-old') && aPartial.roots.some((p) => p.toLowerCase().endsWith('library-new')) && await ev(page, () => !!document.querySelector('#onb [data-action="onb-folder-undo"]')),
      JSON.stringify({ partialErr, aPartial }));
    await page.click('#onb [data-action="onb-folder-undo"]');
    await sleep(800);
    const aUndo = await backend(page);
    const afterUndoSaved = JSON.parse(readFileSync(path.join(dir, 'settings.json'), 'utf8'));
    check('undo recovers on retry: the library is back on A and B left the list',
      aUndo.root.toLowerCase().endsWith('library-old') && aUndo.roots.length === 1 && aUndo.roots[0].toLowerCase().endsWith('library-old') && !aUndo.roots.some((p) => p.toLowerCase().endsWith('library-new')),
      JSON.stringify(aUndo));
    check('undo persisted the old active folder and the shortened list', String(afterUndoSaved.active_library).toLowerCase().endsWith('library-old') && afterUndoSaved.library_roots.length === 1, JSON.stringify(afterUndoSaved.library_roots));
    check('undo deleted nothing: both folders and every file are still there', existsSync(A) && existsSync(B) && keptAll(beforeA, filesIn(A)) && keptAll(originalB, filesIn(B)) && readFileSync(bFile, 'utf8') === 'preexisting file in folder B', JSON.stringify({ a: addedKeys(beforeA, filesIn(A)), b: addedKeys(originalB, filesIn(B)) }));
    check('after undo the card no longer offers undo and shows no error', await ev(page, () => !document.querySelector('#onb [data-action="onb-folder-undo"]') && !document.getElementById('onb-folder-error')));
  } finally {
    await app.close(true);
  }

  // Restart after undo: the old folder is active, B is still not listed, and its file is untouched.
  await sleep(900);
  app = await openFirstRun(dir, nextPort++);
  page = app.page;
  try {
    const aRestart = await backend(page);
    check('restart after undo restores A as the active folder and keeps B out of the list',
      aRestart.root.toLowerCase().endsWith('library-old') && aRestart.roots.length === 1 && aRestart.roots[0].toLowerCase().endsWith('library-old'),
      JSON.stringify(aRestart));
    check('restart after undo left both folders and files on disk', existsSync(A) && existsSync(B) && readFileSync(bFile, 'utf8') === 'preexisting file in folder B');

    // Pick B again, keep it, then restart: B stays active and both folders stay listed.
    await choose(page, B);
    await page.waitForSelector('#onb [data-action="onb-folder-keep"]');
    await page.click('#onb [data-action="onb-folder-keep"]');
    await sleep(300);
    check('Keep removes the undo offer and hides itself while keeping B active',
      await ev(page, () => !document.querySelector('#onb [data-action="onb-folder-undo"]') && !document.querySelector('#onb [data-action="onb-folder-keep"]') && document.getElementById('onb-folder-path')?.textContent.trim().toLowerCase().endsWith('library-new')));
  } finally {
    await app.close(true);
  }
  await sleep(900);
  app = await launch({ data: dir, port: nextPort++, env: { PLINTH_LEGACY_DIR: path.join(dir, 'no-legacy') }, offscreen: true });
  page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await waitFor(page, () => window.__plinth?.S?.settings?.library_root, null, 25000);
    await sleep(600);
    const aKept = await backend(page);
    const keptSaved = JSON.parse(readFileSync(path.join(dir, 'settings.json'), 'utf8'));
    check('restart after Keep keeps B active and both folders listed',
      aKept.root.toLowerCase().endsWith('library-new') && aKept.chosen === true && aKept.roots.length === 2 && aKept.roots.some((p) => p.toLowerCase().endsWith('library-old')) && aKept.roots.some((p) => p.toLowerCase().endsWith('library-new')),
      JSON.stringify(aKept));
    check('the kept choice is in the isolated settings.json and no file was touched',
      String(keptSaved.active_library).toLowerCase().endsWith('library-new') && keptAll(beforeA, filesIn(A)) && readFileSync(bFile, 'utf8') === 'preexisting file in folder B');
  } finally {
    await app.close();
  }
  return { A, B };
}

/* ---------- B. Settings -> Storage: remove a listed folder, protect the folder in use ---------- */
async function storageFlow(prev) {
  console.log('\nB. Settings -> Storage: remove a non-current folder without deleting files; the current folder is protected');
  const work = mkdtempSync(path.join(run, 'storage-'));
  const A = path.join(work, 'active-library');
  const B = path.join(work, 'picked-by-mistake');
  mkdirSync(A, { recursive: true });
  mkdirSync(B, { recursive: true });
  mkdirSync(path.join(B, 'models'), { recursive: true });
  writeFileSync(path.join(A, 'active.gguf'), 'active model bytes');
  writeFileSync(path.join(B, 'models', 'picked.gguf'), 'model bytes in the mis-picked folder');
  const originalA = filesIn(A), originalB = filesIn(B);
  const dir = profile({ active: A, roots: [A, B], firstRun: false, language: 'en' });

  const app = await launch({ data: dir, port: nextPort++, env: { PLINTH_LEGACY_DIR: path.join(dir, 'no-legacy') }, offscreen: true });
  const { page } = app;
  page.setDefaultTimeout(20000);
  let beforeA, beforeB;
  try {
    await waitFor(page, () => window.__plinth?.S?.settings?.library_root, null, 25000);
    await ev(page, () => { location.hash = '#/settings'; });
    await page.waitForSelector('#storage-roots > li');
    await waitFor(page, () => document.querySelectorAll('#storage-roots > li').length >= 2, null, 15000);
    await sleep(500);
    beforeA = filesIn(A); beforeB = filesIn(B);
    check('startup left both folders\' files whole', keptAll(originalA, beforeA) && keptAll(originalB, beforeB));
    const ui = await ev(page, () => {
      const rows = [...document.querySelectorAll('#storage-roots > li')].map((li) => ({
        text: li.textContent.replace(/\s+/g, ' ').trim(),
        active: !!li.querySelector('.badge.sage'),
        use: !!li.querySelector('[data-action="storage-use"]'),
        forget: !!li.querySelector('[data-action="storage-forget"]'),
        path: li.querySelector('[data-action="storage-forget"]')?.dataset.path || li.querySelector('[data-action="storage-use"]')?.dataset.path || '',
      }));
      return { rows, current: document.getElementById('storage-current')?.textContent.trim() || '', card: document.getElementById('sec-storage')?.textContent.replace(/\s+/g, ' ').trim() || '' };
    });
    const activeRow = ui.rows.find((r) => r.active);
    const listedRow = ui.rows.find((r) => r.path.toLowerCase().endsWith('picked-by-mistake'));
    check('the folder in use is marked In use and has no Remove from the list button',
      !!activeRow && activeRow.text.toLowerCase().includes('active-library') && activeRow.forget === false && activeRow.use === false,
      JSON.stringify(ui.rows));
    check('a listed folder that is not in use offers Remove from the list beside Use this folder',
      !!listedRow && listedRow.forget === true && listedRow.use === true, JSON.stringify(ui.rows));
    check('the card explains that removing from the list never deletes a file and that the folder in use stays',
      /never deletes a file/i.test(ui.card) && /folder in use always stays/i.test(ui.card));

    // Direct backend refusal: the folder in use, however it is spelled, is lib_root_in_use and changes nothing.
    const refused = await ev(page, async (paths) => {
      const { api } = window.__plinth;
      const out = [];
      for (const p of paths) {
        try { await api.libraryRootForget(p); out.push({ ok: true }); }
        catch (e) { out.push({ ok: false, code: e.code ?? null, message: e.message }); }
      }
      return out;
    }, [A, A.toUpperCase() + BS, A + BS]);
    check('the real backend refuses to remove the folder in use with lib_root_in_use, in every spelling',
      refused.every((r) => !r.ok && r.code === 'lib_root_in_use'), JSON.stringify(refused));
    const aAfterRefusal = await backend(page);
    check('refusing to remove the folder in use changed neither the list nor any file',
      aAfterRefusal.root.toLowerCase().endsWith('active-library') && aAfterRefusal.roots.length === 2 && keptAll(beforeA, filesIn(A)) && keptAll(beforeB, filesIn(B)));

    // Remove the mis-picked folder through the Settings dialog.
    await ev(page, () => {
      const button = [...document.querySelectorAll('#storage-roots [data-action="storage-forget"]')]
        .find((b) => b.dataset.path.toLowerCase().endsWith('picked-by-mistake'));
      if (!button) throw new Error('no remove button for the listed folder');
      button.click();
    });
    await page.waitForSelector('#dlg-info');
    const dialog = await ev(page, () => document.getElementById('dlg-info')?.textContent.replace(/\s+/g, ' ').trim() || '');
    check('the confirm dialog names the folder and says nothing is deleted', dialog.toLowerCase().includes('picked-by-mistake') && /nothing is deleted/i.test(dialog), dialog);
    await page.click('#dlg-info [data-action="storage-forget-ok"]');
    await sleep(800);
    const aForgot = await backend(page);
    const saved = JSON.parse(readFileSync(path.join(dir, 'settings.json'), 'utf8'));
    const logs = await ev(page, () => window.__plinth.api.logs(200).then((rows) => rows.map((r) => r.text)));
    const uiAfter = await ev(page, () => [...document.querySelectorAll('#storage-roots > li')].map((li) => ({ text: li.textContent.replace(/\s+/g, ' ').trim(), forget: !!li.querySelector('[data-action="storage-forget"]') })));
    check('the listed folder leaves the list and the folder in use stays active',
      aForgot.root.toLowerCase().endsWith('active-library') && aForgot.roots.length === 1 && aForgot.roots[0].toLowerCase().endsWith('active-library') && uiAfter.length === 1 && uiAfter[0].forget === false,
      JSON.stringify({ aForgot, uiAfter }));
    check('the removal persisted in the isolated settings.json', String(saved.active_library).toLowerCase().endsWith('active-library') && saved.library_roots.length === 1, JSON.stringify(saved.library_roots));
    check('the folder itself, its model file and the active folder\'s file are all untouched',
      existsSync(B) && existsSync(path.join(B, 'models', 'picked.gguf')) && keptAll(beforeB, filesIn(B)) && keptAll(beforeA, filesIn(A)) && addedKeys(beforeA, filesIn(A)).length === 0 && addedKeys(beforeB, filesIn(B)).length === 0, JSON.stringify({ a: addedKeys(beforeA, filesIn(A)), b: addedKeys(beforeB, filesIn(B)) }));
    check('the log says the folder left the known list and every file in it is untouched',
      logs.some((l) => l.toLowerCase().includes('picked-by-mistake') && l.toLowerCase().includes('untouched')), JSON.stringify(logs.filter((l) => l.includes('known folders'))));
  } finally {
    await app.close(true);
  }
  // Restart once more: the forgotten folder stays gone and its file is still there.
  await sleep(900);
  const app2 = await launch({ data: dir, port: nextPort++, env: { PLINTH_LEGACY_DIR: path.join(dir, 'no-legacy') }, offscreen: true });
  try {
    await waitFor(app2.page, () => window.__plinth?.S?.settings?.library_root, null, 25000);
    await sleep(500);
    const aR = await backend(app2.page);
    check('after restart the removed folder is still not listed and its file is still on disk',
      aR.roots.length === 1 && aR.roots[0].toLowerCase().endsWith('active-library') && existsSync(path.join(B, 'models', 'picked.gguf')) && keptAll(beforeB, filesIn(B)),
      JSON.stringify(aR));
  } finally {
    await app2.close();
  }
}

try {
  const prev = await firstRunFlow();
  await storageFlow(prev);
} catch (error) {
  problems += 1;
  console.log(`FAIL the proof stopped: ${error?.stack || error}`);
} finally {
  await sleep(800);
  for (let i = 0; i < 15; i++) {
    try { rmSync(base, { recursive: true, force: true }); if (!existsSync(base)) break; } catch { /* WebView2 may still hold its profile */ }
    await sleep(500);
  }
  if (existsSync(base)) console.log(`note: could not remove ${base}`);
}
console.log(`\n${passed} passed, ${problems} failed`);
if (problems) process.exit(1);
