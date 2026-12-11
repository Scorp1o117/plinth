// Issue #228: the download task's phases, its speed and ETA, and the top-bar entry after a page switch.
//
// Mock backend, driven through the page. One normal download shows connecting → engine → downloading → verifying → done,
// with a percent, a speed and an ETA in the detail and the speed in the top-bar pill; the pill survives a page switch
// and a reload, and one click brings the detail back. Then a download that fails keeps its reason and a retry that
// restarts it, and a download that switches mirror reports the retry with the reason the backend sent.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/proof-228-download-progress.mjs [outDir]      (default <WORK>/tmp/228)
import { mkdirSync } from 'node:fs';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/228`;
mkdirSync(out, { recursive: true });

const app = await launch({ port: 9394 });
const { page } = app;
let problems = 0;
const check = (label, ok, detail = '') => {
  if (ok) console.log(`ok   ${label}`);
  else { problems += 1; console.log(`FAIL ${label}${detail ? `  -- ${detail}` : ''}`); }
};
const shot = async (name) => page.screenshot({ path: `${out}/228-${name}.png` });

/** The page's whole download state in one read. */
const snap = () => page.evaluate(() => {
  const r = window.__plinth?.S?.run;
  const dl = r?.steps?.download || {};
  const badge = document.getElementById('download-badge');
  const phaseEl = document.querySelector('[data-view="prepare"] #prep-dl-phase');
  const line = document.querySelector('[data-view="prepare"] #prep-dl-text');
  return {
    task_id: r?.task_id || null, finished: !!r?.finished, cancelled: !!r?.cancelled,
    error: r?.error ? { code: r.error.code, params: r.error.params } : null,
    phase: dl.phase || '', state: dl.state || '', done: dl.bytes_done ?? null, total: dl.bytes_total ?? null,
    rate: dl.rate_bps ?? null, eta: dl.eta_s ?? null, retry: dl.retry || null,
    phaseText: phaseEl ? `${phaseEl.dataset.phase}:${phaseEl.textContent.trim()}` : '',
    line: line?.textContent?.trim() || '',
    retryLine: document.querySelector('[data-view="prepare"] #prep-dl-retry')?.textContent?.trim() || '',
    badge: badge && !badge.hidden ? { text: badge.textContent.trim(), label: badge.getAttribute('aria-label') || '' } : null,
    retryButton: !!document.querySelector('[data-view="prepare"] .err-block [data-action="prep-retry"]'),
    errText: document.querySelector('[data-view="prepare"] .err-block')?.textContent?.trim() || '',
  };
});

/** Polls the page until `pred` holds (or the run ends, or the deadline passes), collecting every phase it saw. */
const until = async (pred, ms, onSample) => {
  const phases = new Set(), samples = [];
  const t0 = Date.now();
  let last = null;
  while (Date.now() - t0 < ms) {
    last = await snap();
    if (last.phase) phases.add(last.phase);
    samples.push(last);
    onSample?.(last);
    // No early exit on a finished run: the predicate says which end it waits for, and the previous run's finished
    // state must not be mistaken for this one (start() below depends on that).
    if (pred(last)) return { hit: true, last, phases, samples };
    await page.waitForTimeout(50);
  }
  return { hit: false, last, phases, samples };
};
const goto = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await page.waitForTimeout(700); };
const setMockFail = (v) => page.evaluate((mock_fail) => window.__plinth.api.setSettings({ mock_fail }), v);
/** The demo library remembers a finished download, and the next plan would then reuse it (no transfer at all). These
 *  runs are about the transfer, so the entry is removed between them. */
const clearLibrary = () => page.evaluate(async () => {
  const rows = await window.__plinth.api.library();
  for (const row of rows) await window.__plinth.api.removeModel(row.id).catch(() => {});
  return rows.length;
});
/** Clicks the run button once the page allows it: after a run ends the prepare page re-plans, and its run button is
 *  aria-disabled until the new plan is in hand (a click then is refused with no request). */
const clickRun = async () => {
  await page.waitForFunction(() => {
    const b = document.querySelector('[data-view="prepare"] [data-action="prep-run"][data-mode="download_only"]');
    return !!b && !b.disabled && b.getAttribute('aria-disabled') !== 'true' && b.offsetParent !== null;
  }, null, { timeout: 25000 });
  await page.click('[data-view="prepare"] [data-action="prep-run"][data-mode="download_only"]');
};
/** Starts a run and waits until the page holds the new task (the previous run's finished state must not be mistaken
 *  for it: `start` re-plans before it creates the task). */
const start = async () => {
  const prev = (await snap()).task_id;
  await clickRun();
  const s = await until((x) => !!x.task_id && x.task_id !== prev, 25000);
  if (!s.hit) throw new Error('the run button did not start a task');
  return s.last;
};
const SPEED = /(\d+(?:\.\d+)? (?:MB|GB)\/s)/;
const ETA = /(\d+ s left|\d+ min left|剩余 \d+ 秒|剩余 \d+ 分钟)/;

try {
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.waitForTimeout(2500);
  await page.click('#onb [data-action="onb-skip"]').catch(() => {});
  await page.waitForTimeout(400);

  // The demo model, as the prepare screen's own flow picks it.
  await goto('#/models/find');
  await page.fill('#q', 'SC117/Qwen4-35B-A3B-abliterated').catch(() => {});
  await page.click('[data-action="models-search"]').catch(() => {});
  await page.waitForTimeout(1200);
  await page.click('[data-action="model-use"] >> nth=0').catch(() => {});
  await page.waitForTimeout(1800);
  check('the prepare page is up', await page.evaluate(() => !!document.querySelector('[data-view="prepare"] #btn-run')));
  await setMockFail('');

  /* ---------- 1. a normal download: the phases, the speed and the ETA ---------- */
  await start();
  const seen = new Set();
  const moving = await until((s) => s.phase === 'downloading' && s.rate > 0 && (s.done || 0) > 0, 40000, (s) => s.phase && seen.add(s.phase));
  await shot('1-downloading');
  check('the engine build shares the download step (phase engine)', seen.has('engine'), [...seen].join(','));
  check('the transfer starts with connecting, then downloading', seen.has('connecting') && seen.has('downloading'), [...seen].join(','));
  const s1 = moving.last;
  check('the detail shows amount, percent, speed and ETA', !!(s1.line && /%/.test(s1.line) && SPEED.test(s1.line) && ETA.test(s1.line)), s1.line);
  const pct = s1.total ? Math.round((s1.done / s1.total) * 100) : null;
  check('the percent follows the bytes the backend reported', pct != null && s1.line.includes(`(${pct}%)`), `${pct}% in ${s1.line}`);
  check('the detail names the phase it is in', /^downloading:/.test(s1.phaseText), s1.phaseText);
  check('the top bar carries the percent AND the speed', !!(s1.badge && /%/.test(s1.badge.text) && SPEED.test(s1.badge.text)), JSON.stringify(s1.badge));
  await shot('2-top-bar-speed');

  /* ---------- 2. a page switch: the entry stays, one click returns ---------- */
  await goto('#/workspace');
  const away = await snap();
  check('the pill is still there on the workspace page', !!away.badge, JSON.stringify(away.badge));
  check('and it still shows the speed', !!(away.badge && SPEED.test(away.badge.text)), away.badge?.text);
  await shot('3-workspace-pill');
  await page.click('#download-badge');
  await page.waitForTimeout(900);
  check('one click opens the prepare page', await page.evaluate(() => location.hash.startsWith('#/prepare')));
  const back = await snap();
  check('the detail shows the phase and the amounts again', !!back.phase && !!back.line, `${back.phaseText} | ${back.line}`);
  await shot('4-back-on-detail');

  /* ---------- 3. a reload: the task is found again, with its phase and speed ---------- */
  const before = await snap();
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForTimeout(2600);
  const resumed = await snap();
  check('after a reload the page holds the same task again', resumed.task_id === before.task_id, `${before.task_id} -> ${resumed.task_id}`);
  check('the resumed run carries its phase and its snapshot', !!resumed.phase && resumed.done != null, `${resumed.phase} ${resumed.done}/${resumed.total}`);
  check('the pill came back, with the speed', !!(resumed.badge && (SPEED.test(resumed.badge.text) || resumed.badge.text.includes('—'))), JSON.stringify(resumed.badge));
  const moved = await until((s) => (s.done || 0) > (resumed.done || 0), 5000);
  check('the progress keeps moving after the reload', moved.hit, `${resumed.done} -> ${moved.last?.done}`);
  await shot('5-after-reload');

  /* ---------- 4. the run verifies and ends ---------- */
  const done = await until((s) => s.finished, 40000, (s) => s.phase && seen.add(s.phase));
  check('the transfer is verified before it is stored (phase verifying)', seen.has('verifying'), [...seen].join(','));
  check('the download ran to the end', done.last?.finished === true, JSON.stringify(done.last));
  await page.waitForTimeout(900);
  check('the entry is gone once the run ended', (await snap()).badge === null);
  await shot('6-done');

  /* ---------- 5. a failure keeps its reason and its retry entry ---------- */
  await setMockFail('download_all');
  await clearLibrary();

  await start();

  const failed = await until((s) => !!s.error || s.finished, 40000);
  const end = failed.last;

  await shot('7-failed');
  check('the run failed', !!end?.error, JSON.stringify(end?.error));
  check('the failure is the coded reason the backend sent', end?.error?.code === 'all_endpoints_failed', JSON.stringify(end?.error));
  check('the failure keeps a reason on screen', !!end?.errText && end.errText.length > 20, end?.errText);
  check('the failure keeps its retry entry', end?.retryButton === true, JSON.stringify(end?.retryButton));
  check('the phase says failed', /^failed:/.test(end?.phaseText || ''), end?.phaseText);
  // the retry restarts the task and shows the new phase
  const failedTask = end?.task_id;
  await page.click('[data-view="prepare"] .err-block [data-action="prep-retry"]');
  const restarted = (await until((s) => !!s.task_id && s.task_id !== failedTask, 20000)).last;
  check('retrying starts a new task', !!restarted.task_id && restarted.task_id !== end?.task_id, `${end?.task_id} -> ${restarted.task_id}`);
  const phaseAfter = (await until((s) => !!s.phase, 15000)).last;
  check('and it shows a phase again', ['preparing', 'connecting', 'engine', 'downloading', 'verifying'].includes(phaseAfter?.phase), JSON.stringify(phaseAfter?.phase));
  const retried = await until((s) => s.finished, 40000, (s) => s.phase && seen.add(s.phase));
  await shot('8-retried');
  check('the retried download finishes (the failure fired once)', retried.last?.finished === true, JSON.stringify(retried.last));
  check('the retried run shows the transfer phases again', retried.phases.has('downloading'), [...retried.phases].join(','));

  /* ---------- 6. a mirror switch is a retry with its reason, not a silent stall ---------- */
  await setMockFail('download');
  await clearLibrary();
  seen.clear();
  await start();
  const switched = await until((s) => s.finished || !!s.error, 40000, (s) => s.phase && seen.add(s.phase));
  await shot('9-retrying');
  const retry = switched.samples.find((s) => s.phase === 'retrying');
  check('the switching download reports a retrying phase', seen.has('retrying'), [...seen].join(','));
  check('the retry says which mirror failed, which one it tries and why', !!retry && /timeout/.test(retry.retryLine) && /huggingface\.co/.test(retry.retryLine) && /hf-mirror\.com/.test(retry.retryLine), retry?.retryLine || '');
  check('the retry keeps the progress it already has', (retry?.done || 0) > 0, JSON.stringify(retry?.done));
  check('the download goes on after the switch', switched.last?.finished === true, JSON.stringify(switched.last));
  check('and the retry note is gone once the bytes flow again', !switched.last?.retryLine, switched.last?.retryLine);
} finally {
  const logs = app.logs.filter((l) => l.startsWith('[pageerror]'));
  if (logs.length) console.log(logs.join('\n'));
  console.log(problems ? `\n${problems} problem(s)` : '\nall checks passed');
  await app.close();
}
process.exit(problems ? 1 : 0);
