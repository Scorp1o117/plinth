// Isolated native proof for #289's demo-backend observation, on the real WebView2 build (custom-protocol + mock-backend).
//
//   cd crates/plinth-desktop && PLINTH_PLAYWRIGHT_FROM=<a file next to playwright-core> OUT=<screenshot folder>
//     node tools/proof-289-space.mjs        (PLINTH_EXE picks the build; the demo build is the default)
//
// Three questions, each with a throw-away profile (drive.mjs), no page stub and no seeded answer:
//   A. a plan whose folder sits on a disk that is not there (a folder chosen earlier, in settings.json): does the
//      backend report its free space as 100.0 GB (the old demo rule) or as unknown (the real backend's rule)? And does a
//      start into that folder run anyway (the demo's false success) or is it refused with the real `plan_root_gone`?
//   B. a plan for a real, temporary folder: do the location list, the plan, the run request and the page after leaving
//      and coming back all name that folder, and is the plan's figure that folder's own reading?
//   C. after the location list saves another folder: do the list, the plan and the backend agree, and does the page's
//      own copy (S.settings.library_root) still name the folder it had before, on the storage card too?
//
// Nothing is started into a real disk proposal: the one run this script starts writes into a temporary folder (and the
// demo backend writes no files at all).
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.env.OUT;
mkdirSync(out, { recursive: true });
const base = process.env.PLINTH_TMP || `${WORK}/tmp`;
mkdirSync(base, { recursive: true });
let problems = 0, passed = 0;
const check = (name, ok, detail = '') => {
  if (ok) { passed += 1; console.log(`ok   ${name}`); } else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let page;
const capture = (name) => page.screenshot({ path: `${out}/${name}.png` });

/** The page as it stands: the location list, the plan's own stat, the plan the page drew, and what the backend holds. */
const read = () => page.evaluate(async () => {
  const { S, api } = window.__plinth;
  const { fmtGb, driveLetter, mediaLabel } = await import('/js/util.js');
  const { t, th } = await import('/js/i18n.js');
  const prepare = await import('/js/screens/prepare.js');
  const loc = document.getElementById('loc');
  const options = loc ? [...loc.options].map((o) => ({ value: o.value, text: o.textContent, selected: o.selected })) : [];
  const stats = [...document.querySelectorAll('[data-view=prepare] .stat')].map((d) => ({ label: d.querySelector('.t-meta')?.textContent || '', value: d.querySelector('b')?.textContent || '' }));
  const plan = prepare.currentPlan();
  const backend = await api.settings();
  const activeEntry = (backend.library_roots_info || []).find((r) => r.active) || null;
  return {
    hash: location.hash,
    mock: !!S.gateway?.mock,
    settingsRoot: S.settings?.library_root ?? null,
    options, selected: loc?.value ?? null, stats,
    plan: plan && { id: plan.id, library_root: plan.library_root, free_gb: plan.free_gb, shown: plan.free_gb == null ? null : fmtGb(plan.free_gb), disk_needed_gb: plan.disk_needed_gb, ok: plan.ok, problems: plan.problems, unknownFree: plan.free_gb == null },
    backendRoot: backend.library_root ?? null,
    activeEntry,
    roots: (S.settings?.library_roots_info || []).map((r) => ({ path: r.path, active: r.active })),
    volumes: (S.hw?.volumes || []).map((v) => ({ mount: v.mount, library: v.library, library_free_gb: v.library_free_gb, free_gb: v.free_gb, media: v.media })),
    ownLabel: plan ? th('prepare.free_on', { slice: driveLetter(plan.library_root) }) : '',
    unknown: t('common.unknown'),
    run: S.run ? { task_id: S.run.task_id, plan_root: S.run.plan?.library_root ?? null } : null,
  };
});

/** Waits for a plan drawn for `root`: its own stat carries that folder's drive letter and a value. */
const waitPlan = async (root) => {
  await page.waitForFunction((root) => {
    const stats = [...document.querySelectorAll('[data-view=prepare] .stat')];
    const own = stats.find((d) => /盘剩余|Free on/.test(d.textContent));
    return document.getElementById('loc') && !document.getElementById('loc').disabled && own
      && own.textContent.trim().startsWith(root[0].toUpperCase()) && own.querySelector('b')?.textContent.trim().length > 0;
  }, root, { timeout: 25000 });
  await sleep(350);
};

async function open() {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2500);
  await page.click('#onb [data-action="onb-skip"]', { timeout: 8000 }).catch(() => {});
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForSelector('#q');
  await page.fill('#q', 'Qwen2.5-0.5B');
  await page.click('[data-action="models-search"]');
  await page.waitForSelector('[data-action="model-use"]');
  await page.click('[data-action="model-use"] >> nth=0');
  await page.waitForSelector('#loc');
  await page.keyboard.press('Escape').catch(() => {});
  await page.waitForTimeout(400);
  await waitPlan(await page.evaluate(() => window.__plinth.S.settings.library_root));
}

let port = 9420;
const seeds = () => ({ dir: mkdtempSync(path.join(base, 'pd-space-')), port: ++port });

/* ---------- A. a folder on a disk that is not there ---------- */
async function missingDisk() {
  const { dir, port } = seeds();
  // A folder chosen earlier that is not a proposal: the spelling a person's settings keep for a disk that is not
  // plugged in. Nothing is injected into the page: the backend reads this folder and answers for it.
  const earlier = 'H:\\Plinth';
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ library_root: earlier, library_roots: [earlier], library_root_chosen: true, onboarding: { done: true, step: 5 } }));
  const app = await launch({ data: dir, port });
  page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await open();
    const a = await read();
    console.log(`     the folder: ${earlier}; the demo lists ${a.volumes.map((v) => v.mount).join(' ')}`);
    check('the demo backend is the one running, and the plan is made for the folder chosen earlier',
      a.mock && a.hash === '#/prepare' && a.plan?.library_root === earlier && a.settingsRoot === earlier, JSON.stringify({ mock: a.mock, plan: a.plan?.library_root, settings: a.settingsRoot }));
    check('that folder is the selected "current location" row above the proposals, and every proposal is still offered',
      a.selected === earlier && a.options[0]?.value === earlier && a.options[0]?.selected && a.options.length === a.volumes.filter((v) => v.library).length + 1,
      JSON.stringify({ selected: a.selected, options: a.options.map((o) => o.value) }));
    const stat = a.stats.find((s) => s.label === a.ownLabel);
    console.log(`     the plan: free_gb ${JSON.stringify(a.plan.free_gb)}; the page's own stat "${stat?.label} ${stat?.value}"; disk_needed ${a.plan.disk_needed_gb} GB; ok ${a.plan.ok}; problems ${a.plan.problems.length}`);
    check('the plan for a folder on a disk that is not there reports the free space as unknown, never a made-up 100.0 GB',
      a.plan.free_gb == null && stat?.value === a.unknown, JSON.stringify({ free_gb: a.plan.free_gb, stat }));
    check('...and unknown does not refuse the plan: nothing was measured, so nothing is claimed about space',
      a.plan.ok === true && a.plan.problems.length === 0, JSON.stringify({ ok: a.plan.ok, problems: a.plan.problems }));
    await capture('A-missing-disk-plan');
    // The start the Download only button sends. The real start refuses a plan whose folder is gone (`plan_root_gone`,
    // asked before a task exists and about the folder, not about free space). The demo used to register the task and
    // walk it to "done" on a disk that is not there, the false success this pass fixes.
    const start = await page.evaluate(async (earlier) => {
      const { S, api } = window.__plinth;
      const prepare = await import('/js/screens/prepare.js');
      const plan = prepare.currentPlan();
      document.querySelector('[data-action="prep-run"][data-mode="download_only"]').click();
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      const toasts = () => [...document.querySelectorAll('#toasts .toast')].map((t) => t.textContent.trim());
      // The click waits for the plan, then answers with either a run or the refusal's toast; wait for one of them, not
      // for a toast of an earlier action that may still be on screen.
      for (let i = 0; i < 120 && !S.run?.task_id && !toasts().some((t) => t.includes(earlier)); i++) await wait(100);
      const run = S.run ? { task_id: S.run.task_id, finished: !!S.run.finished, cancelled: !!S.run.cancelled } : null;
      const shown = toasts();
      let refusal = null;
      if (!run) {
        // The button's own command, called again to read the coded refusal. No run exists, so this starts none.
        try { refusal = { started: await api.run(plan.id, 'download_only', false) }; }
        catch (e) { refusal = { code: e.code ?? null, params: e.params ?? null, message: e.message }; }
      }
      const tasks = (await api.taskActive()).tasks || [];
      return { run, toasts: shown, refusal, tasks: tasks.map((t) => ({ task_id: t.task_id, library_root: t.library_root })) };
    }, earlier);
    console.log(`     the start: run ${JSON.stringify(start.run)}; refusal ${JSON.stringify(start.refusal)}; tasks ${JSON.stringify(start.tasks)}; toasts ${JSON.stringify(start.toasts)}`);
    if (start.run) {
      await page.waitForFunction(() => window.__plinth.S.run?.finished, null, { timeout: 30000 }).catch(() => {});
      const done = await page.evaluate(() => { const r = window.__plinth.S.run; return r && { finished: !!r.finished, cancelled: !!r.cancelled }; });
      console.log(`     the run ended: ${JSON.stringify(done)}`);
      check('...and the start is refused, not walked to "done" on a disk that is not there', false, `a run was started and ended ${JSON.stringify(done)}`);
      await capture('A-missing-disk-run-started');
    } else {
      check('...and the start is refused with the real backend\'s plan_root_gone, naming the folder',
        start.refusal?.code === 'plan_root_gone' && start.refusal?.params?.path === earlier, JSON.stringify(start.refusal));
      check('...and no task is registered, so the page cannot show a run that never could write',
        start.tasks.length === 0, JSON.stringify(start.tasks));
      check('...and the page says why instead of starting',
        start.toasts.some((t) => t.includes(earlier)), JSON.stringify(start.toasts));
      await capture('A-missing-disk-refused');
    }
    const errors = app.logs.filter((l) => l.startsWith('[pageerror]'));
    check('no page error in the missing-disk proof', !errors.length, errors.join(' | '));
  } catch (error) {
    problems += 1;
    console.log(`FAIL the missing-disk proof stopped: ${error.message.split('\n')[0]}`);
    await capture('A-error').catch(() => {});
    console.log(app.logs.slice(-6));
  } finally {
    await app.close();
  }
}

/* ---------- B. a real, temporary folder: list, plan, run request, and the page after leaving it ---------- */
async function tempLibrary() {
  const { dir, port } = seeds();
  const library = path.join(base, 'lib-289-space');
  mkdirSync(library, { recursive: true });
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ library_root: library, library_roots: [library], library_root_chosen: true, onboarding: { done: true, step: 5 } }));
  const app = await launch({ data: dir, port });
  page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await open();
    const a = await read();
    console.log(`     the folder: ${library}; the plan: ${a.plan?.library_root}, free ${a.plan?.free_gb} GB; the backend's active entry ${JSON.stringify(a.activeEntry && { path: a.activeEntry.path, free_bytes: a.activeEntry.free_bytes })}`);
    check('the plan is made for the temporary folder and the plan\'s figure is the backend\'s own reading of it (1% or 64 MB)',
      a.plan?.library_root === library && a.plan.free_gb != null && a.activeEntry?.free_bytes != null
        && Math.abs(a.plan.free_gb - a.activeEntry.free_bytes / 1e9) <= Math.max(a.activeEntry.free_bytes / 1e9 / 100, 0.0625),
      JSON.stringify({ plan: a.plan, active: a.activeEntry }));
    const stat = a.stats.find((s) => s.label === a.ownLabel);
    check('the page shows that figure beside the folder\'s drive letter', stat?.value === a.plan.shown && stat?.label === a.ownLabel, JSON.stringify({ stat, shown: a.plan.shown, label: a.ownLabel }));
    await capture('B-temp-folder-plan');
    await page.click('[data-action="prep-run"][data-mode="download_only"]');
    await page.waitForFunction(() => window.__plinth.S.run && window.__plinth.S.run.task_id, null, { timeout: 15000 });
    await sleep(600);
    const run = await page.evaluate(async () => {
      const { S, api } = window.__plinth;
      const answer = await api.taskActive();
      return { page: S.run && { task_id: S.run.task_id, plan_root: S.run.plan?.library_root ?? null }, tasks: (answer.tasks || []).map((t) => ({ task_id: t.task_id, library_root: t.library_root, plan_root: t.plan?.library_root ?? null })) };
    });
    console.log(`     the run: page ${JSON.stringify(run.page)}; backend ${JSON.stringify(run.tasks)}`);
    check('the run request carries the folder the plan was made for, in the page and in the backend',
      run.page?.plan_root === library && run.tasks.length === 1 && run.tasks[0].library_root === library && run.tasks[0].plan_root === library,
      JSON.stringify(run));
    await capture('B-temp-folder-run');
    await page.evaluate(() => { location.hash = '#/models/downloaded'; });
    await page.waitForSelector('[data-view=assets] .card');
    await sleep(400);
    const card = await page.evaluate(async () => {
      const { S } = window.__plinth;
      const { t } = await import('/js/i18n.js');
      const rows = [...document.querySelectorAll('[data-view=assets] li')].map((li) => li.textContent.trim());
      const line = [...document.querySelectorAll('[data-view=assets] p.t-meta')].map((p) => p.textContent.trim());
      const here = t('assets.the_model_library_is_here').replace(/<[^>]*>/g, '');
      return { mark: here, hereOn: rows.filter((r) => r.includes(here)).map((r) => (r.match(/[A-Za-z]:/g) || [])[0] || ''), line: line.find((t) => t.includes(S.settings?.library_root || '\u0000')) || '', root: S.settings?.library_root ?? null };
    });
    console.log(`     the storage card after leaving the page: marked on ${JSON.stringify(card.hereOn)}; its line "${card.line}"`);
    await page.evaluate(() => { const m = document.getElementById('main'); if (m) m.scrollTop = m.scrollHeight; });
    await sleep(300);
    await capture('B-temp-folder-storage');
    check('after leaving the page for Models and the storage card, the page copy still names the temporary folder and its disk',
      card.root === library && card.hereOn.length === 1 && card.hereOn[0].toUpperCase().slice(0, 2) === library.slice(0, 2).toUpperCase() && card.line.includes(library), JSON.stringify(card));
    await page.evaluate(() => { location.hash = '#/prepare'; });
    await waitPlan(library);
    const back = await read();
    console.log(`     back on Prepare: list ${back.selected}, plan ${back.plan?.library_root}, settings ${back.settingsRoot}, backend ${back.backendRoot}`);
    check('back on the prepare page, the list and the plan still name the temporary folder, and so does the backend',
      back.selected === library && back.plan?.library_root === library && back.backendRoot === library && back.settingsRoot === library,
      JSON.stringify({ selected: back.selected, plan: back.plan?.library_root, settings: back.settingsRoot, backend: back.backendRoot }));
    const errors = app.logs.filter((l) => l.startsWith('[pageerror]'));
    check('no page error in the temporary-folder proof', !errors.length, errors.join(' | '));
  } catch (error) {
    problems += 1;
    console.log(`FAIL the temporary-folder proof stopped: ${error.message.split('\n')[0]}`);
    await capture('B-error').catch(() => {});
    console.log(app.logs.slice(-6));
  } finally {
    await app.close();
  }
}

/* ---------- C. another location saved through the list: the page's own copy and the storage card ---------- */
async function savedLocation() {
  const { dir, port } = seeds();
  const app = await launch({ data: dir, port });
  page = app.page;
  page.setDefaultTimeout(20000);
  try {
    await open();
    const a = await read();
    const first = a.selected;
    const other = a.volumes.filter((v) => v.library && v.library !== first).sort((x, y) => x.free_gb - y.free_gb)[0].library;
    console.log(`     from ${first} to ${other} (the disk with the least free space among the proposals)`);
    await page.selectOption('#loc', other);
    await waitPlan(other);
    const b = await read();
    const there = b.volumes.find((v) => v.library === other);
    const statB = b.stats.find((s) => s.label === b.ownLabel);
    console.log(`     backend ${b.backendRoot}; list ${b.selected}; plan ${b.plan?.library_root} (free ${b.plan?.free_gb} GB); page copy S.settings.library_root ${b.settingsRoot}`);
    check('the saved location, the list, the plan and the backend name the same folder',
      b.backendRoot === other && b.selected === other && b.plan?.library_root === other && b.options.find((o) => o.selected)?.value === other,
      JSON.stringify({ backend: b.backendRoot, selected: b.selected, plan: b.plan?.library_root }));
    check('...and the plan\'s figure is that folder\'s own reading, the same one the list shows for it',
      statB?.value === b.plan?.shown && Math.abs(b.plan.free_gb - there.library_free_gb) <= Math.max(there.library_free_gb / 100, 0.0625),
      JSON.stringify({ stat: statB, planFree: b.plan?.free_gb, listFree: there.library_free_gb }));
    check('the page\'s own copy of the settings names the folder the backend saved, not the one it had before',
      b.settingsRoot === other, JSON.stringify({ pageCopy: b.settingsRoot, backend: b.backendRoot, before: first }));
    check('...and the page copy still carries the storage-card roots, with the saved folder the active one',
      Array.isArray(b.roots) && b.roots.some((r) => r.path === other && r.active) && !b.roots.some((r) => r.path === first && r.active),
      JSON.stringify({ roots: b.roots, other, before: first }));
    await capture('C-saved-location-prepare');
    await page.evaluate(() => { location.hash = '#/models/downloaded'; });
    await page.waitForSelector('[data-view=assets] .card');
    await sleep(400);
    const card = await page.evaluate(async () => {
      const { S } = window.__plinth;
      const { t } = await import('/js/i18n.js');
      const rows = [...document.querySelectorAll('[data-view=assets] li')].map((li) => li.textContent.trim());
      const line = [...document.querySelectorAll('[data-view=assets] p.t-meta')].map((p) => p.textContent.trim());
      const here = t('assets.the_model_library_is_here').replace(/<[^>]*>/g, '');
      return { here, hereOn: rows.filter((r) => r.includes(here)).map((r) => (r.match(/[A-Za-z]:/g) || [])[0] || ''), location: line.find((t) => (t.match(/[A-Za-z]:/g) || []).length) || '', root: S.settings?.library_root ?? null };
    });
    const disk = (p) => (p || '').slice(0, 2).toUpperCase();
    console.log(`     the storage card: the library is marked on ${JSON.stringify(card.hereOn)}; its line "${card.location}"`);
    await page.evaluate(() => { const m = document.getElementById('main'); if (m) m.scrollTop = m.scrollHeight; });
    await sleep(300);
    check('the storage card marks the disk the backend holds and names that folder, not the one the page copy kept',
      card.hereOn.length === 1 && disk(card.hereOn[0]) === disk(other) && card.location.includes(other) && card.root === other,
      JSON.stringify({ card, other }));
    await capture('C-saved-location-storage');
    const errors = app.logs.filter((l) => l.startsWith('[pageerror]'));
    check('no page error in the saved-location proof', !errors.length, errors.join(' | '));
  } catch (error) {
    problems += 1;
    console.log(`FAIL the saved-location proof stopped: ${error.message.split('\n')[0]}`);
    await capture('C-error').catch(() => {});
    console.log(app.logs.slice(-6));
  } finally {
    await app.close();
  }
}

await missingDisk();
await tempLibrary();
await savedLocation();
console.log(`\n${problems ? `${problems} check(s) failed` : 'all checks passed'} — ${passed} passed — screenshots in ${out}`);
process.exit(problems ? 1 : 0);
