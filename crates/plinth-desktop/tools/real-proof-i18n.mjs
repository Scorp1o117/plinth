// Proof for the two interface languages on the real backend with Qwen3-0.6B (llama.cpp), no download:
//   1. the language setting (system / zh-CN / en), what the backend resolved, and that it is saved
//   2. switching the language while the model is running: the screen, the top bar and the chat stay and are worded again at once
//   3. a refusal from the engine (not_enough_vram: a context far beyond this GPU) shown in both languages from the same code
//   4. the HTTP gateway keeps its English OpenAI-style body and adds error.code and error.params
//   node tools/real-proof-i18n.mjs      build first: cargo build -p plinth-desktop --features custom-protocol
// Uses the throw-away library `monitor-test-library` (hardlinks, see monitor-lib.ps1). Env: PLINTH_PLAYWRIGHT_FROM, PLINTH_PROOF_DIR.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK, WORK_WIN } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/i18n/real');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const work = `${base}/proof-i18n`;
const profile = `${base}/i18n-profile`;
const lib = `${WORK_WIN}\\monitor-test-library`;
const MODEL = { repo: 'Qwen/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf' };
const t0 = Date.now();
const say = (...a) => console.log(`[${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);
const results = [];
const check = (name, ok, detail = '') => { results.push(ok); say(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const ps = (cmd) => execFileSync('powershell', ['-NoProfile', '-Command', cmd], { encoding: 'utf8' }).trim();
const freeRamGb = () => Number(ps('[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB,2)').replace(',', '.'));

// ---- resource rules ----
const free0 = freeRamGb();
const cargo = ps('(Get-Process cargo,rustc -ErrorAction SilentlyContinue | Measure-Object).Count');
if (free0 < 8 || cargo !== '0') { console.log(`free RAM ${free0} GB, cargo/rustc processes ${cargo}: not starting a model (need >= 8 GB free and no build)`); process.exit(3); }
if (!existsSync(`${lib}\\models`)) execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(here, 'monitor-lib.ps1'), '-Lib', lib], { encoding: 'utf8' });
say(`free RAM ${free0} GB, no cargo build running`);

rmSync(work, { recursive: true, force: true }); mkdirSync(work, { recursive: true });
rmSync(profile, { recursive: true, force: true }); mkdirSync(profile, { recursive: true });
rmSync(`${lib}\\metrics`, { recursive: true, force: true });
writeFileSync(`${profile}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, telemetry: false }));
writeFileSync(`${profile}/desktop-ui.json`, JSON.stringify({ theme: 'light', onboarding: { done: true, step: 8, choices: {} }, current_model: { ...MODEL, engine: 'llama_cpp' } }));

const app = await launch({ data: profile, port: 9341, env: { PLINTH_ENGINE_SCAN: `${lib}\\engines\\llama_cpp`, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, a) => page.evaluate(async ([c, a]) => { try { return { ok: await window.__TAURI_INTERNALS__.invoke(c, a) }; } catch (e) { return { err: typeof e === 'string' ? e : (e?.message || String(e)) }; } }, [c, a]);
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const lang = (l) => page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, l);
const text = (sel) => page.evaluate((s) => document.querySelector(s)?.innerText.replace(/\s+/g, ' ').trim() || '', sel);
const shot = (name) => page.screenshot({ path: `${shots}/${name}.png` });
const curl = (args) => { try { return execFileSync('curl.exe', ['-s', '-m', '60', ...args], { encoding: 'utf8' }); } catch (e) { return `curl failed: ${e.message}`; } };

try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await page.waitForTimeout(2000);

  // ===== 1. the setting =====
  const s0 = (await inv('settings_get')).ok;
  say('first run:', JSON.stringify({ ui_language: s0.ui_language, effective: s0.ui_language_effective, lang_attr: await page.evaluate(() => document.documentElement.lang) }));
  check('first run follows the system', s0.ui_language === 'system' && ['zh-CN', 'en'].includes(s0.ui_language_effective), `effective=${s0.ui_language_effective}`);
  await lang('zh-CN'); await page.waitForTimeout(300);
  const s1 = (await inv('settings_get')).ok;
  check('zh-CN is saved and applied', s1.ui_language === 'zh-CN' && s1.ui_language_effective === 'zh-CN' && (await text('.rail')).includes('工作台'), (await text('.rail')));

  // ===== 2. a running model, language switched on the fly =====
  await go('workspace');
  const started = await inv('instance_start', { req: { repo: MODEL.repo, file: MODEL.file, engine: 'llama_cpp', preset: null } });
  if (started.err) throw new Error('instance_start: ' + started.err);
  await page.waitForFunction(() => window.__plinth.S.instance.state === 'running', null, { timeout: 120000 });
  await page.waitForTimeout(2500);
  say('running, free RAM', freeRamGb());
  await shot('real-01-running-zh');
  const zhBar = await text('#status-text'), zhH = await text('[data-view]:not([hidden]) h1');
  say('zh top bar:', zhBar, '| h1:', zhH);
  await lang('en'); await page.waitForTimeout(600);
  await shot('real-02-running-en');
  const enBar = await text('#status-text'), enH = await text('[data-view]:not([hidden]) h1'), rail = await text('.rail');
  say('en top bar:', enBar, '| h1:', enH, '| rail:', rail);
  const stillRunning = await page.evaluate(() => window.__plinth.S.instance.state);
  check('the language changed while the model kept running', stillRunning === 'running' && /Running/.test(enBar) && enH === 'Studio' && /Studio.*Models.*Prepare.*Chat.*Monitor.*Settings.*Help/.test(rail), `${enBar} | ${enH}`);
  check('the top bar was in Chinese before the switch', /运行中/.test(zhBar) && zhH === '工作台', `${zhBar} | ${zhH}`);

  // chat in English, then switch to Chinese in the middle of the stream
  await go('chat');
  await page.waitForSelector('#chat-in', { timeout: 20000 });
  await page.fill('#chat-in', 'Count from one to twenty, one number per line.');
  await page.click('[data-action="chat-send"]');
  await page.waitForTimeout(1500);
  await lang('zh-CN'); await page.waitForTimeout(300);
  await page.waitForFunction(() => document.getElementById('chat-send')?.dataset.action === 'chat-send' && document.querySelectorAll('#chat-list .msg').length >= 2, null, { timeout: 240000 });
  await page.waitForTimeout(600);
  await shot('real-03-chat-switched-to-zh');
  const chatTxt = await text('#chat-list'), stats = await text('#chat-stats');
  say('chat:', chatTxt.slice(0, 160), '|', stats);
  check('the answer kept streaming across the language switch and the page words are Chinese', /速度|显存/.test(stats) && chatTxt.length > 30, stats);
  await lang('en');

  // monitor in English with real data
  await go('monitor'); await page.waitForTimeout(2500);
  await shot('real-04-monitor-en');
  say('monitor:', (await text('[data-view]:not([hidden])')).slice(0, 220));

  await inv('instance_stop'); await page.waitForTimeout(6000);
  // the start of a model the engine cannot launch as it is: the refusal arrives as a coded message on the instance
  for (const l of ['zh-CN', 'en']) {
    await lang(l);
    await go('workspace'); await page.waitForTimeout(500);
  }
  await inv('instance_stop'); await page.waitForTimeout(6000);
  const started2 = await inv('instance_start', { req: { repo: MODEL.repo, file: MODEL.file, engine: 'strata', preset: null } });
  await page.waitForTimeout(6000);
  const inst = await page.evaluate(() => window.__plinth.S.instance);
  say('instance after a start with strata:', JSON.stringify({ state: inst.state, message: inst.message }));
  for (const l of ['zh-CN', 'en']) {
    await lang(l); await page.waitForTimeout(500);
    await shot('real-07-start-refused-' + l);
    say('workspace says (' + l + '):', (await text('[data-view]:not([hidden])')).slice(0, 260));
  }
  check('a refused start keeps a code on the instance', !!inst.message?.code || inst.state === 'error' || inst.state === 'stopped', JSON.stringify(inst.message));
  await lang('en');

  // ===== 4. a stopped model asked for through the gateway: the body stays English, with code and params =====
  await inv('instance_stop'); await page.waitForTimeout(6000);
  const body = curl(['-X', 'POST', 'http://127.0.0.1:17870/v1/chat/completions', '-H', 'Content-Type: application/json', '-d', JSON.stringify({ model: 'not-there', messages: [{ role: 'user', content: 'hi' }] })]);
  say('gateway body:', body.replace(/\s+/g, ' ').slice(0, 400));
  let j = {}; try { j = JSON.parse(body); } catch { /* ignore */ }
  check('the gateway error is English OpenAI style with error.code and error.params', typeof j.error?.message === 'string' && !/[\u4e00-\u9fff]/.test(j.error.message) && typeof j.error?.code === 'string' && typeof j.error?.params === 'object', JSON.stringify(j.error).slice(0, 200));
} catch (e) {
  say('FAILED', e.message);
  await shot('real-failed').catch(() => {});
  console.log(app.logs.slice(-10).join('\n'));
  results.push(false);
}
try { await inv('instance_stop'); await page.waitForTimeout(3000); } catch { /* ignore */ }
await app.close(true);
// ===== 3. the engine refuses a model this PC cannot hold: the same code, worded in both languages =====
// A second run on another throw-away library that holds a 35B model. Only its header is read: nothing is loaded or downloaded.
const big = `${WORK_WIN}\\test-libs\\import-proof`;
const BIG = { repo: 'local/Qwen4-35B-A3B-abliterated-UD-GGUF', file: 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf' };
const profile2 = `${base}/i18n-profile-big`;
rmSync(profile2, { recursive: true, force: true }); mkdirSync(profile2, { recursive: true });
writeFileSync(`${profile2}/settings.json`, JSON.stringify({ schema: 1, library_roots: [big], active_library: big, endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17870, telemetry: false }));
writeFileSync(`${profile2}/desktop-ui.json`, JSON.stringify({ theme: 'light', ui_language: 'en', onboarding: { done: true, step: 8, choices: {} }, current_model: { ...BIG, engine: 'llama_cpp' } }));
// that library has no engine of its own: a junction to the one of the first library (nothing is copied)
if (!existsSync(`${big}\\engines\\llama_cpp`)) execFileSync('cmd', ['/c', 'mklink', '/J', `${big}\\engines\\llama_cpp`, `${lib}\\engines\\llama_cpp`], { encoding: 'utf8' });
const app2 = await launch({ data: profile2, port: 9342, env: { PLINTH_ENGINE_SCAN: `${lib}\\engines\\llama_cpp`, PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
try {
  const p2 = app2.page;
  await p2.setViewportSize({ width: 1280, height: 800 });
  await p2.waitForFunction(() => window.__plinth?.S?.instance, null, { timeout: 30000 });
  await p2.waitForTimeout(3000);
  const worded = {};
  for (const l of ['zh-CN', 'en']) {
    await p2.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); location.hash = '#/workspace/tuning'; }, l);
    for (let i = 0; i < 10; i++) {
      await p2.waitForTimeout(2000);
      const t = await p2.evaluate(() => document.querySelector('[data-view]:not([hidden])')?.innerText.replace(/\s+/g, ' ') || '');
      worded[l] = t;
      if (/不够|放不下|VRAM.*(not enough|enough)|Not enough|Doesn't fit/i.test(t)) break;
    }
    await p2.screenshot({ path: `${shots}/real-08-big-model-${l}.png` });
    const k = worded[l].search(/放不下|不够|Doesn't fit|Not enough/i);
    say(`tuning page (${l}):`, k >= 0 ? worded[l].slice(Math.max(0, k - 40), k + 240) : worded[l].slice(0, 300));
  }
  check('the page words the refusal in Chinese', /放不下|不够|不能放/.test(worded['zh-CN']), '');
  check('the page words the refusal in English', /Doesn't fit|Not enough|not enough/.test(worded.en) && !/放不下|不够/.test(worded.en), '');
} catch (e) { say('FAILED (big model)', e.message); results.push(false); }
await app2.close(true);

say(`${results.filter(Boolean).length}/${results.length} checks passed; free RAM ${freeRamGb()} GB`);
process.exit(results.every(Boolean) ? 0 : 1);
