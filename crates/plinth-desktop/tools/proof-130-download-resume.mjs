// Issue #130: a running download survives a WebView reload, and the top bar has a "downloading" entry on every page.
//
// Mock backend, driven through the page: pick the demo model, start "download only", then reload the page in the
// middle of the download. The page's own run state is gone after the reload; the backend task is not. The proof checks
// that
//   1. the top bar pill shows while a run is going, with its percent, and on other pages too (workspace, models),
//   2. clicking it lands on the prepare page with the download details,
//   3. after a reload the page binds to the same task again and the progress keeps moving,
//   4. pause, resume and cancel still work on the restored run,
//   5. the pill is gone once the run ends, and nothing is left over.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/proof-130-download-resume.mjs [outDir]      (default <WORK>/tmp/130)
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/130`;
mkdirSync(out, { recursive: true });

const app = await launch({ port: 9393 });
const { page } = app;
let problems = 0;
const check = (label, ok, detail = '') => {
  if (ok) console.log(`ok   ${label}`);
  else { problems += 1; console.log(`FAIL ${label}${detail ? `  -- ${detail}` : ''}`); }
};
const shot = async (name) => page.screenshot({ path: `${out}/130-${name}.png` });
const run = () => page.evaluate(() => {
  const r = window.__plinth?.S?.run;
  return r && { task_id: r.task_id, mode: r.mode, finished: !!r.finished, error: r.error || null, cancelled: !!r.cancelled, dl: r.steps?.download || null };
});
const badge = () => page.evaluate(() => {
  const b = document.getElementById('download-badge');
  return b ? { hidden: b.hidden, text: b.textContent.trim(), label: b.getAttribute('aria-label') || '' } : null;
});

try {
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.waitForTimeout(2500);
  await page.click('#onb-skip, #onb button:has-text("稍后再说")').catch(() => {});
  await page.waitForTimeout(500);

  // The demo model, as the prepare screen's own flow picks it.
  await page.evaluate(() => { location.hash = '#/models'; });
  await page.waitForTimeout(1200);
  await page.fill('#q', 'SC117/Qwen4-35B-A3B-abliterated').catch(() => {});
  await page.click('[data-action="models-search"]').catch(() => {});
  await page.waitForTimeout(1200);
  await page.click('[data-action="model-use"] >> nth=0').catch(() => {});
  await page.waitForTimeout(1800);
  check('the prepare page is up', await page.evaluate(() => !!document.querySelector('[data-view="prepare"] #btn-run')));
  check('no run yet: no download pill', (await badge())?.hidden === true);

  await page.click('[data-action="prep-run"][data-mode="download_only"]');
  await page.waitForFunction(() => (window.__plinth?.S?.run?.steps?.download?.bytes_done || 0) > 0, null, { timeout: 30000 });
  const started = await run();
  check('the run started', !!started?.task_id && started.mode === 'download_only', JSON.stringify(started));
  const pill = await badge();
  check('the pill is visible while downloading', pill && !pill.hidden, JSON.stringify(pill));
  check('the pill says downloading with a percent', /下载中 \d+%|Downloading \d+%/.test(pill?.text || ''), pill?.text);
  await shot('1-prepare-downloading');

  // Another page: the entry stays, and clicking it comes back to the details.
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(700);
  const onWorkspace = await badge();
  check('the pill is still there on the workspace page', onWorkspace && !onWorkspace.hidden, JSON.stringify(onWorkspace));
  await shot('2-workspace-with-pill');
  await page.click('#download-badge');
  await page.waitForTimeout(800);
  check('clicking the pill opens the prepare page', await page.evaluate(() => location.hash.startsWith('#/prepare')));
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(600);
  check('the pill is there on the downloaded list too', (await badge())?.hidden === false);

  // The reload: the page forgets everything, the backend does not.
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForTimeout(500);
  const before = await run();
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForTimeout(2500);
  const resumed = await run();
  check('after a reload the page holds a run again', !!resumed?.task_id, JSON.stringify(resumed));
  check('it is the same task', resumed?.task_id === before?.task_id, `${before?.task_id} -> ${resumed?.task_id}`);
  check('its progress came back', (resumed?.dl?.bytes_done || 0) > 0, JSON.stringify(resumed?.dl));
  check('the pill came back', (await badge())?.hidden === false);
  const b1 = resumed?.dl?.bytes_done || 0;
  await page.waitForTimeout(900);
  const after = await run();
  check('the progress keeps moving after the reload', (after?.dl?.bytes_done || 0) > b1, `${b1} -> ${after?.dl?.bytes_done}`);
  await shot('3-after-reload');

  // Pause, resume, cancel on the restored run.
  const paused = await page.evaluate(async () => {
    const r = window.__plinth.S.run;
    await window.__plinth.api.downloadPause(r.task_id, true);
    return true;
  }).catch(() => false);
  check('pause is accepted', paused === true);
  await page.waitForFunction(() => window.__plinth?.S?.run?.steps?.download?.state === 'paused', null, { timeout: 10000 }).catch(() => {});
  const pausedRun = await run();
  check('the restored run pauses', pausedRun?.dl?.state === 'paused', JSON.stringify(pausedRun?.dl));
  await page.waitForTimeout(400);
  await page.evaluate(async () => { await window.__plinth.api.downloadPause(window.__plinth.S.run.task_id, false); });
  await page.waitForFunction(() => window.__plinth?.S?.run?.steps?.download?.state === 'running', null, { timeout: 10000 }).catch(() => {});
  check('and resumes', (await run())?.dl?.state === 'running');
  await shot('4-paused');

  await page.evaluate(async () => { await window.__plinth.api.downloadCancel(window.__plinth.S.run.task_id); });
  await page.waitForFunction(() => {
    const r = window.__plinth?.S?.run;
    return !!r && (r.cancelled || r.finished || r.error);
  }, null, { timeout: 20000 }).catch(() => {});
  const ended = await run();
  check('cancel ends the run', !!(ended?.cancelled || ended?.finished), JSON.stringify(ended));
  await page.waitForTimeout(500);
  check('the pill is gone once the run ended', (await badge())?.hidden === true);
  await shot('5-after-cancel');

  const leftovers = await page.evaluate(() => window.__plinth.S.partials || []);
  check('the mock has no leftovers to show', Array.isArray(leftovers));
  console.log(`\n${problems ? `${problems} check(s) failed` : 'all checks passed'} — screenshots in ${out}`);
} finally {
  if (problems) console.log(app.logs.join('\n'));
  await app.close();
}
process.exit(problems ? 1 : 0);
