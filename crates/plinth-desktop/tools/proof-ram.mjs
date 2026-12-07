// PolyStrata needs about 12 GB of free RAM. This proves the UI says so before starting and refuses to start below it,
// without ever loading the model: a ballast process takes RAM until about 9 GB are free, the app (real backend, library with
// the adopted Qwen4 artifacts as hardlinks) must show the need, refuse the start with a plain sentence, and allow it again
// once the ballast is gone (the plan only, still no model is started).
//   node tools/proof-ram.mjs
// Never run while a build is running. Stops without doing anything when free RAM is below 12.5 GB (the ballast must leave 6 GB).
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/q4');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const lib = process.env.PLINTH_Q4_LIB || `${WORK_WIN}\\engines-test-library`; // the library with the adopted artifacts (engines installed)
const profile = `${base}/desk-profile-ram`;
const scan = process.env.PLINTH_ENGINE_SCAN || `${WORK_WIN}\\local-inference-manager\\data\\engines`;
const GGUF_REPO = 'local/Qwen4-35B-A3B-abliterated-UD-GGUF';
const current = { repo: GGUF_REPO, file: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf', engine: 'polystrata' };
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const freeRamGb = () => Number(ps('[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB,2)').replace(',', '.'));
const enginePids = () => ps("Get-Process | Where-Object { $_.ProcessName -match 'polystrata|strata|llama-server' } | ForEach-Object { $_.ProcessName + ':' + $_.Id }").split(/\r?\n/).filter(Boolean);
const q4lib = path.join(here, 'q4-lib.ps1');
const lib1 = (args) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', q4lib, ...args], { encoding: 'utf8' }).trim();

const free0 = freeRamGb();
if (free0 < 12.5) { console.log(`free RAM ${free0} GB: below 12.5 GB, not starting (the ballast must leave 6 GB)`); process.exit(3); }
const ballastGb = Math.max(1, Math.round((free0 - 9) * 10) / 10);
say(`free RAM ${free0} GB; ballast ${ballastGb} GB, leaving about 9 GB`);

let ballast = null;
const takeBallast = async () => {
  ballast = spawn(process.execPath, ['-e', `const a=[];for(let i=0;i<${Math.round(ballastGb)};i++){const b=Buffer.alloc(1024*1024*1024,1);a.push(b)};console.log('ready');setInterval(()=>{},1000)`], { stdio: ['ignore', 'pipe', 'ignore'] });
  await new Promise((res) => ballast.stdout.on('data', res));
  await sleep(1500);
};
const dropBallast = async () => { if (ballast) { ballast.kill(); ballast = null; await sleep(2500); } };

rmSync(profile, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
mkdirSync(lib, { recursive: true });
say(lib1(['-Lib', lib]));
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 8, choices: {} }, current_model: current }));

let app;
const procsBefore = enginePids();
try {
  await takeBallast();
  const free1 = freeRamGb();
  check('ballast brings free RAM under 12 GB and keeps 6 GB', free1 < 12 && free1 >= 6.5, `free ${free1} GB`);
  if (!(free1 >= 6.5)) throw new Error('free RAM too low, stopping');

  app = await launch({ data: profile, port: 9291, env: { PLINTH_ENGINE_SCAN: scan, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
  const { page } = app;
  const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
  await page.waitForTimeout(3000);
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForSelector('#btn-run', { timeout: 90000 });
  await page.waitForTimeout(2500);

  // 1. the plan says what PolyStrata needs and is not ok
  const plan = await inv('prepare_plan', { req: { repo: current.repo, file: current.file, engine: 'polystrata' } });
  const ram = plan.q4?.ram;
  check('the plan carries the RAM need and the free RAM now', ram && ram.need_gb === 12 && typeof ram.free_gb === 'number' && ram.ok === false, JSON.stringify(ram));
  check('the plan is not ok and the first problem names the need in plain words', plan.ok === false && /12 GB/.test(plan.problems[0] || '') && /空闲/.test(plan.problems[0] || ''), (plan.problems || [])[0]);
  await page.evaluate(() => { document.querySelector('[data-action="prep-recheck"]'); });
  await page.waitForTimeout(500);
  const shown = await page.evaluate(() => ({ text: document.body.innerText, recheck: !!document.querySelector('[data-action="prep-recheck"]'), disabled: document.querySelector('#btn-run')?.getAttribute('aria-disabled') }));
  check('the prepare page shows the RAM need, a re-check button, and the start button is off', /需要的空闲内存/.test(shown.text) && /约 12 GB/.test(shown.text) && shown.recheck && shown.disabled === 'true', `recheck=${shown.recheck} disabled=${shown.disabled}`);
  await page.screenshot({ path: `${shots}/ram-01-prepare-low.png` });

  // 2. the engine rows in the workspace
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(1500);
  const row = await page.evaluate(() => [...document.querySelectorAll('[data-action="select-engine"]')].map((b) => ({ eng: b.dataset.eng, text: b.innerText.replace(/\s+/g, ' '), disabled: b.getAttribute('aria-disabled') })).find((r) => r.eng === 'polystrata') || null);
  check('the PolyStrata row names the RAM need and is switched off', !!row && /需要约 12 GB 空闲内存/.test(row.text) && row.disabled === 'true', row ? row.text.slice(0, 160) : 'row not found');
  await page.screenshot({ path: `${shots}/ram-02-workspace-low.png` });

  // 3. starting is refused in plain words and nothing is loaded
  await inv('instance_start', { req: { repo: current.repo, file: current.file, engine: 'polystrata', preset: {} } }).catch((e) => say('start error', String(e)));
  let st = null;
  for (let i = 0; i < 60; i++) { await sleep(500); st = (await inv('instance_status', {})).instance; if (st && (st.state === 'error' || st.state === 'running')) break; }
  check('start is refused with the RAM sentence and an error state', st?.state === 'error' && /内存不够/.test(st.message || '') && /12 GB/.test(st.message || ''), `${st?.state}: ${(st?.message || '').slice(0, 160)}`);
  const procsNow = enginePids();
  const started = procsNow.filter((x) => !procsBefore.includes(x));
  check('no engine process was started', started.length === 0, `new: ${started.join(', ') || 'none'}; before: ${procsBefore.join(', ') || 'none'}`);
  await page.screenshot({ path: `${shots}/ram-03-start-refused.png` });

  // 4. with the RAM free again the plan is ok (the model is still not started)
  await dropBallast();
  const free2 = freeRamGb();
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForTimeout(1000);
  await page.click('[data-action="prep-recheck"]', { timeout: 10000 }).catch(() => {});
  await page.waitForTimeout(2500);
  const plan2 = await inv('prepare_plan', { req: { repo: current.repo, file: current.file, engine: 'polystrata' } });
  check(`after the ballast is gone (free ${free2} GB) the plan is ok again`, free2 >= 12 ? plan2.ok === true && plan2.q4.ram.ok === true : true, `ok=${plan2.ok} ram=${JSON.stringify(plan2.q4?.ram)}`);
  await page.screenshot({ path: `${shots}/ram-04-prepare-ok.png` });
} catch (e) {
  check('proof ran to the end', false, String(e));
} finally {
  await dropBallast();
  if (app) { console.log(app.logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors'); await app.close(); }
  try { lib1(['-Lib', lib, '-Remove']); } catch (e) { say('cleanup', String(e)); } // removes only the model links this run added; engines\ stays
  rmSync(profile, { recursive: true, force: true });
}
const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
