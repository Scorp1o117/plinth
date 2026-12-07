// Strata, PolyStrata and Basalt from the UI (Qwen4-35B-A3B only).
//   node tools/proof-q4.mjs cancel strata     prepare Strata (GGUF route) on an empty library: plan, confirm dialog with the exact size,
//                                             start, cancel after a few seconds; nothing big may be left behind
//   node tools/proof-q4.mjs cancel basalt     same for Basalt (experimental)
//   node tools/proof-q4.mjs start strata-native | strata | polystrata
//                                             start from the adopted artifacts in an existing library and send one chat, then stop
// Always runs with PLINTH_MAX_NEW_BYTES=5000000000. Needs a debug build (cargo build -p plinth-desktop --features custom-protocol).
// Never run this while a cargo build is running (resource rules of the owner's PC).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const [mode, which] = process.argv.slice(2);
const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/q4');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const CAP = '5000000000';
const scan = process.env.PLINTH_ENGINE_SCAN || `${WORK_WIN}\\local-inference-manager\\data\\engines`;
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`); };
const q4lib = path.join(here, 'q4-lib.ps1');
const ps1 = (args) => execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', q4lib, ...args], { encoding: 'utf8' }).trim();
const freeRamGb = () => Number(execFileSync('powershell', ['-NoProfile', '-Command', '[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB,1)'], { encoding: 'utf8' }).trim().replace(',', '.'));
const dirBytes = (d) => { let n = 0; if (!existsSync(d)) return 0; for (const e of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, e.name); try { n += e.isDirectory() ? dirBytes(p) : statSync(p).size; } catch { /* gone */ } } return n; };
const gb = (n) => (n / 1e9).toFixed(2) + ' GB';

if (freeRamGb() < 6) { console.log('free RAM below 6 GB: not starting'); process.exit(3); }
const GGUF_REPO = 'local/Qwen4-35B-A3B-abliterated-UD-GGUF';
const NATIVE_REPO = 'local/Qwen4-Strata-native';
let lib, profile, current, engine;
if (mode === 'cancel') {
  engine = which; // strata | basalt
  lib = `${base}/desk-lib-q4-${engine}`.replace(/\//g, '\\');
  profile = `${base}/desk-profile-q4-${engine}`;
  current = { repo: GGUF_REPO, file: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf', engine };
  rmSync(lib, { recursive: true, force: true });
} else if (mode === 'start') {
  lib = process.env.PLINTH_Q4_LIB || `${WORK_WIN}\\engines-test-library`; // the library with the adopted artifacts
  profile = `${base}/desk-profile-q4-start-${which}`;
  engine = which === 'strata-native' ? 'strata' : which;
  current = which === 'strata-native' ? { repo: NATIVE_REPO, file: 'Qwen4-35B-A3B-Compact-abliterated.strata', engine } : { repo: GGUF_REPO, file: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf', engine };
} else { console.log('usage: proof-q4.mjs cancel strata|basalt | start strata-native|strata|polystrata'); process.exit(2); }
const libBefore = mode === 'cancel' ? 0 : dirBytes(path.join(lib, 'derived'));

mkdirSync(lib, { recursive: true });
rmSync(profile, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
say(ps1(['-Lib', lib, ...(which === 'strata-native' ? ['-Native'] : []), ...(mode === 'cancel' ? ['-EnginesFrom', `${WORK_WIN}\\engines-test-library\\engines`] : [])]));
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, language: 'zh-CN', telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'system', onboarding: { done: true, step: 8, choices: {} }, current_model: current, experimental_basalt: engine === 'basalt' }));

const app = await launch({ data: profile, port: 9261, env: { PLINTH_ENGINE_SCAN: scan, PLINTH_MAX_NEW_BYTES: CAP, PLINTH_EXPERIMENTAL: '1', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const shot = (n) => page.screenshot({ path: `${shots}/${mode}-${which}-${n}.png` });
let failedEarly = false;
try {
  await page.waitForTimeout(3000);
  await page.evaluate(() => { window.__ev = []; window.__TAURI_INTERNALS__.invoke('plugin:event|listen', { event: 'task://progress', target: { kind: 'Any' }, handler: window.__TAURI_INTERNALS__.transformCallback((e) => window.__ev.push(e.payload)) }); });
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForSelector('#btn-run', { timeout: 90000 });
  await page.waitForTimeout(1500);
  const plan = await inv('prepare_plan', { req: { repo: current.repo, file: current.file, engine } });
  say('plan', JSON.stringify({ engine: plan.engine, ok: plan.ok, problems: plan.problems, needs_convert: plan.needs_convert, convert_ready: plan.convert_ready, derived: plan.q4?.derived?.state, write_gb: plan.q4?.write_gb, exact: plan.q4?.write_exact, install: plan.engine_install, confirm: { required: plan.confirm.required, write: plan.confirm.write_bytes, dl: plan.confirm.download_bytes, disk: plan.confirm.target_disk, free: plan.confirm.free_bytes, hard: plan.confirm.hard_limit } }));
  await shot('01-plan');
  check(`plan for ${engine} on ${current.repo}`, plan.ok === true, (plan.problems || []).join(' | '));

  if (mode === 'cancel') {
    check('plan asks for a confirm with the exact size, disk and free space', plan.confirm.required === true && plan.confirm.write_bytes > 5e9 && plan.confirm.target_disk === 'D:' && plan.confirm.free_bytes > 0 && plan.confirm.hard_limit === Number(CAP), `write ${gb(plan.confirm.write_bytes)}, free ${gb(plan.confirm.free_bytes)}, hard limit ${gb(plan.confirm.hard_limit)}`);
    let refused = '';
    try { await inv('prepare_run', { req: { plan_id: plan.id, mode: 'prepare_only', confirm: false } }); } catch (e) { refused = String(e); }
    check('without the confirm nothing starts', refused.includes('确认'), refused.slice(0, 120));
    const before = dirBytes(path.join(lib, 'derived'));
    await page.click('#btn-run');
    await page.waitForSelector('#dlg-big[open]', { timeout: 15000 });
    const dlgText = await page.locator('#dlg-big').innerText();
    await shot('02-confirm-dialog');
    check('the confirm dialog shows size, target disk, free space and the safety limit', /GB|字节|bytes/i.test(dlgText) && dlgText.includes('D:') && /5[ ,.]?000[ ,.]?000[ ,.]?000|5\.0+ GB|5 GB/.test(dlgText.replace(/\s+/g, ' ')), dlgText.replace(/\s+/g, ' ').slice(0, 300));
    await page.click('#db-ok');
    // wait for the conversion to start (bytes appear under derived/) or a terminal state
    let peak = 0, started = false, state = '';
    for (let i = 0; i < 180; i++) {
      await sleep(1000);
      const evs = await page.evaluate(() => window.__ev.slice(-30));
      const last = evs.at(-1);
      state = last ? `${last.step}:${last.state}` : '';
      const grown = Math.max(0, dirBytes(path.join(lib, 'derived')) - before);
      peak = Math.max(peak, grown);
      if (i % 5 === 0) say('...', state, last?.message?.slice(0, 80) || '', 'derived +' + gb(grown));
      if (last && (last.state === 'error' || last.state === 'cancelled')) break;
      if (last && last.step === 'convert' && last.state === 'running') { started = true; if (grown > 0 || i > 20) { await sleep(3000); break; } }
    }
    const lastEv = await page.evaluate(() => window.__ev.at(-1));
    if (lastEv?.state === 'error') say('error event', JSON.stringify(lastEv.error || lastEv).slice(0, 600));
    const guardStopped = lastEv?.state === 'error' && /Disk budget|安全上限|测试预算/.test(JSON.stringify(lastEv));
    if (guardStopped) {
      // The runtime's disk budget (PLINTH_MAX_NEW_BYTES) refuses a 25 GB conversion before it writes anything.
      await shot('03-stopped-by-budget');
      const grown = Math.max(0, dirBytes(path.join(lib, 'derived')) - before);
      check('the 5 GB budget stopped the big conversion before it wrote anything', started === false && grown < 0.05e9, `derived +${gb(grown)}; state ${state}`);
      check('the refusal is the plain "not enough room in the test budget" state with the full sentence', lastEv.error?.what === '测试预算里的空间不够了' && /Disk budget \(PLINTH_MAX_NEW_BYTES=5000000000 bytes\)/.test(lastEv.error?.why || ''), (lastEv.error?.why || '').slice(0, 160));
      const txt = await page.locator('#main').innerText();
      check('the screen shows that state with a "report this problem" button', txt.includes('测试预算里的空间不够了') && (await page.locator('[data-action="report-issue"]').count()) > 0);
    } else {
    check('the conversion started from the UI', started, state);
    await shot('03-running');
    await page.click('[data-action="prep-cancel"]');
    say('cancel clicked');
    let cancelled = false;
    for (let i = 0; i < 90; i++) {
      await sleep(1000);
      const evs = await page.evaluate(() => window.__ev.slice(-5));
      const last = evs.at(-1);
      peak = Math.max(peak, Math.max(0, dirBytes(path.join(lib, 'derived')) - before));
      if (last && (last.state === 'cancelled' || last.state === 'error')) { cancelled = last.state === 'cancelled'; say('final event', JSON.stringify(last).slice(0, 300)); break; }
    }
    await sleep(2000);
    await shot('04-cancelled');
    const after = Math.max(0, dirBytes(path.join(lib, 'derived')) - before);
    check('cancel stopped the conversion', cancelled);
    check('no full conversion: well under the 5 GB ceiling and the partial output was cleaned up', peak < 4.5e9 && after < 0.1e9, `peak +${gb(peak)}, left +${gb(after)}`);
    const ledger = path.join(lib, '.budget.json');
    say('budget ledger', existsSync(ledger) ? readFileSync(ledger, 'utf8').replace(/\s+/g, ' ').slice(0, 200) : '(none)');
    const stray = execFileSync('powershell', ['-NoProfile', '-Command', "(Get-Process python,strata,basalt,llama-server -ErrorAction SilentlyContinue | Measure-Object).Count"], { encoding: 'utf8' }).trim();
    check('no converter or engine process left running', stray === '0', `processes: ${stray}`);
    }
  } else {
    // start from the adopted artifacts and chat once
    check('no conversion needed: the adopted artifacts are ready', plan.confirm.write_bytes === 0 && plan.confirm.required === false, `write ${plan.confirm.write_bytes}, derived ${plan.q4?.derived?.state}`);
    if (freeRamGb() < 6) throw new Error('free RAM below 6 GB, stopping');
    await page.click('#btn-run');
    let last;
    for (let i = 0; i < 240; i++) {
      await sleep(1500);
      const evs = await page.evaluate(() => window.__ev.slice(-3));
      last = evs.at(-1);
      if (i % 4 === 0) say('...', last ? `${last.step}:${last.state} ${last.message?.slice(0, 80) || ''}` : '(no event)', 'free RAM', freeRamGb());
      if (last && (last.state === 'error' || last.step === 'launch' && last.state === 'done')) break;
      if (freeRamGb() < 6) { say('free RAM below 6 GB: stopping the model'); await inv('instance_stop'); throw new Error('free RAM below 6 GB'); }
    }
    await shot('02-started');
    check(`${which} started from the UI`, last?.step === 'launch' && last?.state === 'done', JSON.stringify(last).slice(0, 300));
    if (last?.state === 'done') {
      const st = await inv('instance_status');
      say('instance', JSON.stringify(st.instance));
      check('the instance reports running with this engine', st.instance.state === 'running' && st.instance.engine === engine, `${st.instance.state} ${st.instance.engine} vram ${st.instance.vram_mb} MB ram ${st.instance.ram_mb} MB`);
      await page.evaluate(() => { location.hash = '#/chat'; });
      await page.waitForSelector('#chat-in', { timeout: 20000 });
      await page.fill('#chat-in', '用一句话说说你是谁？');
      await page.click('[data-action="chat-send"]');
      await page.waitForFunction(() => document.getElementById('chat-send')?.dataset.action === 'chat-send' && document.querySelectorAll('#chat-list .msg').length >= 2, null, { timeout: 300000 });
      await shot('03-chat');
      const chat = await page.evaluate(() => document.getElementById('chat-list').innerText + ' | ' + document.getElementById('chat-stats').innerText);
      say('chat:', chat.replace(/\s+/g, ' ').slice(0, 400));
      const reply = chat.replace(/\s+/g, ' ');
      check('one chat answered through the gateway', reply.length > 30 && !/出错|失败|error/i.test(reply.split('|')[0].slice(-80)), reply.slice(0, 200));
    }
    await inv('instance_stop');
    for (let i = 0; i < 30; i++) { await sleep(1000); const st = await inv('instance_status'); if (st.instance.state === 'stopped') break; }
    await sleep(2500);
    const left = execFileSync('powershell', ['-NoProfile', '-Command', "(Get-Process python,strata,strata-q4-lite,polystrata,basalt,llama-server -ErrorAction SilentlyContinue | Measure-Object).Count"], { encoding: 'utf8' }).trim().replace(/\s+/g, ' ');
    check('stop: the model stopped and no engine process is left', left === '0', `processes: ${left}`);
    const libAfter = dirBytes(path.join(lib, 'derived'));
    check('nothing was converted or written under derived/', libAfter === libBefore, `${gb(libBefore)} → ${gb(libAfter)}`);
  }
} catch (e) {
  failedEarly = true;
  check('run completed without an exception', false, String(e).slice(0, 300));
  try { await shot('99-error'); } catch { /* ignore */ }
} finally {
  try { await inv('instance_stop'); } catch { /* ignore */ }
  await sleep(1500);
  await app.close(true);
  // the links are removed again (the sources were never written to)
  try { say(ps1(['-Lib', lib, '-Remove', ...(mode === 'cancel' ? ['-EnginesFrom', `${WORK_WIN}\\engines-test-library\\engines`] : [])])); } catch (e) { say('could not remove links', String(e).slice(0, 120)); }
  if (mode === 'cancel') { try { rmSync(lib, { recursive: true, force: true }); } catch { /* ignore */ } }
}
writeFileSync(`${shots}/${mode}-${which}.txt`, results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.name}  ${r.detail}`).join('\n') + '\n');
const bad = results.filter((r) => !r.ok);
console.log(`\n${results.length - bad.length}/${results.length} checks passed`);
process.exit(bad.length ? 1 : 0);





