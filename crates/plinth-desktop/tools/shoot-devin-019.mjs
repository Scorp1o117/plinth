// Evidence for the 0.1.9 object-first model page, the persistent downloads entry and #/downloads (issue #235 v1).
// Mock backend, seeded in the page (the demo library is empty): the fixture library/server/run stand in for a machine with
// models, and every fact on screen is drawn from that state, not from text baked into the screenshot.
//   node tools/shoot-devin-019.mjs        build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
// Output: docs/evidence/ui-devin-019/ (1600x900 and 860x900, zh-CN, light theme).
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.env.PLINTH_SHOTS || path.join(here, '..', '..', '..', 'docs', 'evidence', 'ui-devin-019');
mkdirSync(out, { recursive: true });

const SIZES = [[1600, 900], [860, 900]];
const data = mkdtempSync(path.join(out, '.capture-'));
writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ gateway_port: 19313, library_root: data, library_roots: [data] }));
const app = await launch({ port: 19312, data });
const { page } = app;

/** The library, the running server and the transfer the shots show. Files, sizes and states are a plausible machine. */
const FIXTURE = {
  library: [
    {
      id: 'local/Qwen4-35B-A3B@polystrata', repo: 'local/Qwen4-35B-A3B', name: 'Qwen4-35B-A3B', source: 'download', path: 'D:\\AI\\Plinth\\library\\Qwen4-35B-A3B',
      size_gb: 23.9, engine: 'polystrata', revision: '', files: [
        { name: 'Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf', id: 'local/Qwen4-35B-A3B@1', size_gb: 11.4, kind: 'model', hash_state: 'ok' },
        { name: 'Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf', id: 'local/Qwen4-35B-A3B@2', size_gb: 11.4, kind: 'model', hash_state: 'ok' },
        { name: 'MTP/qwen4-mtp-Q4_0.gguf', id: 'local/Qwen4-35B-A3B@mtp', size_gb: 1.1, kind: 'draft', hash_state: 'ok' },
      ],
    },
    {
      id: 'local/Qwen3.8-27B-Heretic-Q4_K_M@llama', repo: 'local/Qwen3.8-27B-Heretic-Q4_K_M', name: 'Qwen3.8-27B Heretic Abliterated', source: 'import', path: 'C:\\Models\\Qwen3.8-27B-Heretic',
      size_gb: 17.2, engine: 'llama_cpp', revision: '', files: [
        { name: 'Qwen3.8-27B-Heretic-Q4_K_M.gguf', id: 'local/Qwen3.8-27B-Heretic-Q4_K_M@1', size_gb: 17.2, kind: 'model', hash_state: 'ok' },
      ],
    },
    {
      id: 'local/Qwen3.8-VL-12B-Q5_K_M@llama', repo: 'local/Qwen3.8-VL-12B-Q5_K_M', name: 'Qwen3.8-VL-12B Instruct', source: 'download', path: 'D:\\AI\\Plinth\\library\\Qwen3.8-VL-12B',
      size_gb: 9.8, engine: 'llama_cpp', revision: '', files: [
        { name: 'Qwen3.8-VL-12B-Q5_K_M.gguf', id: 'local/Qwen3.8-VL-12B-Q5_K_M@1', size_gb: 9.3, kind: 'model', hash_state: 'pending' },
        { name: 'mmproj-F16.gguf', id: 'local/Qwen3.8-VL-12B-Q5_K_M@mmproj', size_gb: 0.5, kind: 'vision', hash_state: 'ok' },
      ],
    },
  ],
  instance: { state: 'running', repo: 'local/Qwen4-35B-A3B', name: 'Qwen4-35B-A3B', file: 'Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf', engine: 'polystrata', port: 19313 },
  // What the hub card of each row would carry: the shared run-options page reads the file's verdict and the engine list.
  cards: {
    'local/Qwen4-35B-A3B': { name: 'Qwen4-35B-A3B', author: 'local', engines: ['polystrata'], engine_order: [{ engine: 'polystrata' }], files: [{ name: 'Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf', quant: 'UD Q4_K_XL', size_gb: 23.9, verdict: { ctx: 32768, gpu_layers: 99, cpu_moe: false, level: 'smooth', level_label: 'verified', vram_gb: 24.5 } }] },
    'local/Qwen3.8-27B-Heretic-Q4_K_M': { name: 'Qwen3.8-27B Heretic Abliterated', author: 'local', engines: ['llama_cpp'], engine_order: [{ engine: 'llama_cpp' }], files: [{ name: 'Qwen3.8-27B-Heretic-Q4_K_M.gguf', quant: 'Q4_K_M', size_gb: 17.2, verdict: { ctx: 32768, gpu_layers: 60, cpu_moe: true, level: 'slow', level_label: 'verified', vram_gb: 15.8 } }] },
    'local/Qwen3.8-VL-12B-Q5_K_M': { name: 'Qwen3.8-VL-12B Instruct', author: 'local', engines: ['llama_cpp'], engine_order: [{ engine: 'llama_cpp' }], files: [{ name: 'Qwen3.8-VL-12B-Q5_K_M.gguf', quant: 'Q5_K_M', size_gb: 9.3, verdict: { ctx: 16384, gpu_layers: 99, cpu_moe: false, level: 'smooth', level_label: 'verified', vram_gb: 11.2 } }] },
  },
};

const ACTIVE_RUN = {
  task_id: 'task-demo-4b', mode: 'prepare_and_start',
  plan: { repo: 'Qwen/Qwen4-4B-Instruct-GGUF', file: 'Qwen4-4B-Instruct-Q4_K_M.gguf', engine: 'llama_cpp', name: 'Qwen4-4B Instruct' },
  steps: {
    check: { state: 'done' },
    download: { state: 'running', phase: 'downloading', bytes_done: 2.42e9, bytes_total: 3.90e9, pct: 0.62, rate_bps: 38.2e6, eta_s: 72, file: 'Qwen4-4B-Instruct-Q4_K_M.gguf', endpoint: 'https://modelscope.cn/api/v1/models/Qwen/Qwen4-4B-Instruct-GGUF', source: 'modelscope', switched: false },
    convert: { state: 'todo' },
    launch: { state: 'todo' },
  },
  error: null, finished: false, cancelled: false, started: Date.now() - 130000,
};

const ended = (over) => ({
  task_id: over.task_id || 'task-demo', mode: 'prepare_and_start',
  plan: { repo: over.repo || 'o/r', file: over.file || 'f.gguf', engine: over.engine || 'llama_cpp', name: over.name || 'Model' },
  steps: {
    check: { state: 'done' },
    download: { state: over.dlState || 'done', phase: over.phase || 'importing', bytes_done: over.done || 0, bytes_total: over.total || 0, pct: over.total ? (over.done || 0) / over.total : null, endpoint: over.endpoint || '', source: 'huggingface' },
    convert: { state: over.step === 'convert' ? 'error' : 'todo' },
    launch: { state: over.step === 'launch' ? 'error' : 'todo' },
  },
  error: over.error || null, finished: over.finished || false, cancelled: over.cancelled || false, started: Date.now() - 3e6,
});
const RECORDS = [
  ...(process.env.PLINTH_SHOTS ? [ended({ task_id: 'r-verify', repo: 'demo/Example', file: 'Example-Q4_K_M.gguf', name: 'Example', dlState: 'error', phase: 'verifying', done: 2e9, total: 2e9, error: { code: 'download_size_mismatch', params: { expected: 2000000001, actual: 2000000000 }, step: 'download' } })] : []),
  ended({ task_id: 'r-failed', repo: 'Qwen/Qwen3.5-32B-Instruct-GGUF', file: 'Qwen3.5-32B-Instruct-Q4_K_M.gguf', name: 'Qwen3.5-32B Instruct', dlState: 'error', phase: 'downloading', done: 12.1e9, total: 17.2e9, endpoint: 'https://huggingface.co/Qwen/Qwen3.5-32B-Instruct-GGUF', error: { code: 'all_endpoints_failed', params: { last: 'modelscope.cn: TLS connection reset' }, step: 'download' } }),
  ended({ task_id: 'r-start', repo: 'Qwen/Qwen3.8-VL-12B-Instruct-GGUF', file: 'Qwen3.8-VL-12B-Q5_K_M.gguf', name: 'Qwen3.8-VL-12B Instruct', done: 9.8e9, total: 9.8e9, error: { code: 'gateway_port_taken', params: { port: 17871 }, step: 'launch' } }),
  ended({ task_id: 'r-cancel', mode: 'download_only', repo: 'Qwen/Qwen3.5-7B-Chat-GGUF', file: 'Qwen3.5-7B-Chat-Q4_K_M.gguf', name: 'Qwen3.5-7B Chat', done: 1.95e9, total: 4.4e9, phase: 'downloading', cancelled: true }),
  ended({ task_id: 'r-done', repo: 'local/Qwen4-35B-A3B', file: 'Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf', name: 'Qwen4-35B-A3B', done: 23.9e9, total: 23.9e9, finished: true }),
];

/** Seeds the page and renders the view asked for. The hash trip is what makes the router draw a module with new state. */
const seed = async ({ library, instance, run, records, view }) => {
  // A duplicate note from a previous shot is dismissed, so each state starts clean (a person dismisses or leaves it).
  await page.evaluate(() => document.querySelector('[data-action="dl-dup-close"]')?.click());
  await page.waitForTimeout(200);
  await page.evaluate(async ({ FIXTURE, RUN, RECORDS, library, instance, run, records }) => {
    const { S, notify } = await import('/js/store.js');
    if (library) {
      S.library = FIXTURE.library;
      S.libraryIndexing = false;
      S.savedGb = 11.52;
      S.settings = { ...(S.settings || {}), library_root: 'D:\\AI\\Plinth\\library' };
      for (const l of FIXTURE.library) S.cards.set(l.repo, FIXTURE.cards[l.repo]);
    }
    if (instance) S.instance = FIXTURE.instance;
    if (run !== undefined) S.run = run ? RUN : null;
    // A live run's speed is a sample with a clock (foldProgress sets these; the fixture states them the same way).
    if (S.run?.steps?.download) { const d = S.run.steps.download; const now = Date.now(); d.rate_ts = d.rate_bps > 0 ? now : 0; d.bytes_ts = now; d.last_ts = now; }
    if (records !== undefined) {
      const reg = await import('/js/downloadreg.js');
      reg.clearRecords();
      if (records) for (const r of RECORDS) reg.recordRun(r, { now: r.task_id === 'r-done' ? Date.now() - 6e5 : Date.now() - 1.2e6 });
    }
    notify('refresh');
  }, { FIXTURE, RUN: ACTIVE_RUN, RECORDS, library, instance, run, records });
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(600);
  await page.evaluate((v) => { location.hash = `#/${v}`; }, view);
  await page.waitForTimeout(800);
};

const audit = async (label) => {
  const r = await page.evaluate(AUDIT);
  const f = await page.evaluate(FIT);
  console.log(`AUDIT ${label}: ${r.length ? '\n  ' + r.join('\n  ') : 'ok'}`);
  if (f.length) console.log(`FIT ${label}:\n  ` + f.join('\n  '));
  return r.length + f.length;
};

try {
  await page.waitForTimeout(2200);
  page.setDefaultTimeout(4000);
  await page.click('#onb [data-action="onb-skip"]', { timeout: 8000 }).catch(() => {});
  await page.waitForTimeout(400);
  await page.evaluate(async () => { const m = await import('/js/main.js'); await m.changeLanguage('zh-CN'); });
  await page.waitForTimeout(400);
  if (process.env.PLINTH_SHOTS) {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    if (!await page.evaluate(() => window.__plinth?.S.gateway?.listening && window.__plinth.S.gateway.mock)) throw new Error('Expected the isolated demo gateway');
    if (process.argv.includes('--dark')) await page.evaluate(async () => {
      await (await import('/js/main.js')).changeLanguage('en');
      document.documentElement.dataset.theme = 'dark';
    });
  }

  let problems = 0;
  for (const [w, h] of SIZES) {
    await page.setViewportSize({ width: w, height: h });
    await page.waitForTimeout(500);
    const tag = `${w}x${h}`;

    if (process.env.PLINTH_SHOTS) {
      for (const state of ['empty', 'selected', 'transfer', 'running', 'error']) {
        await page.evaluate(async ({ state, data, run }) => {
          const { S, notify } = await import('/js/store.js');
          const i = data.instance;
          // The demo backend has no /running API. Supply the matching synthetic run with the instance.
          const { H } = await import('/js/hub.js');
          H.running = state === 'running' ? { engine: i.engine, options: { context: 32768 } } : null;
          S.library = state === 'empty' ? [] : data.library;
          for (const l of S.library) S.cards.set(l.repo, data.cards[l.repo]);
          S.current = state === 'empty' ? null : { repo: i.repo, file: i.file, engine: i.engine };
          S.run = state === 'transfer' ? run : null;
          if (S.run) S.current = { ...run.plan };
          S.instance = ['running', 'error'].includes(state) ? { ...i, state, vram_mb: 12000, ram_mb: 1400, pid: 1234 } : { state: 'stopped' };
          location.hash = '#/workspace';
          notify('refresh');
          document.getElementById('main').scrollTop = 0;
        }, { state, data: FIXTURE, run: ACTIVE_RUN });
        await page.waitForTimeout(500);
        problems += await audit(state + tag);
        await page.screenshot({ path: path.join(out, state + '-' + tag + '.png') });
        if (state === 'running') {
          await page.click('#ws-stop');
          await page.waitForSelector('#dlg-confirm[open]');
          await page.click('#dc-cancel');
          await page.waitForSelector('#dlg-confirm[open]', { state: 'hidden' });
        }
        if (state === 'selected') {
          await page.click('#ws-params');
          await page.waitForFunction(() => location.hash === '#/prepare/config');
          await page.waitForSelector('[data-view=tuning]:not([hidden]) #h-tuning, [data-view=params]:not([hidden]) #h-params');
          await page.evaluate(() => { location.hash = '#/workspace'; });
          await page.waitForSelector('[data-view=workspace]:not([hidden]) #ws-params');
          console.log('PASS launch parameters', tag);
        }
        const route = { empty: 'models/find', transfer: 'downloads', running: 'chat' }[state];
        if (route) {
          await page.focus('#slab-main');
          await page.keyboard.press('Enter');
          await page.waitForFunction(r => location.hash === '#/' + r, route);
          await page.waitForTimeout(350);
          if (route === 'chat') {
            await page.evaluate(async (en) => {
              const { S, notify } = await import('/js/store.js');
              const user = content => ({ role: 'user', content });
              const answer = (content, stats) => ({ role: 'assistant', content, stats, done: true });
              S.chat.messages = [
                user(en ? 'What is local inference?' : '用一句话解释什么是本地推理。'),
                answer(en ? 'Your computer runs the model and generates the reply locally.' : '本地推理就是在自己的电脑上运行模型，让输入和回答都留在本机。',
                  { ttft_ms: 512.087, total_tokens: 188, completion_tokens: 122, prefill_tps: 29.64, decode_tps: 35.2 }),
                user(en ? 'How do I get started?' : '那我该如何开始？'),
                answer(en ? 'Choose a model in Studio, start it and send a message here.' : '在工作台选一个模型，启动后就能在这里试着问一句。',
                  { ttft_ms: 493.344, total_tokens: 394, completion_tokens: 92, prefill_tps: 31.98, decode_tps: 32.4 }),
              ];
              notify('refresh');
            }, process.argv.includes('--dark'));
            await page.waitForSelector('.reply-stats');
            problems += await audit(`chat-${tag}`);
            await page.screenshot({ path: path.join(out, `chat-${tag}.png`) });
          }
          console.log('PASS keyboard', tag, state, route);
        }
      }
    }

    // 1. Models: 模型服务器 above 模型库, the selected object's context beside them.
    await seed({ library: true, instance: true, run: null, records: false, view: 'models/downloaded' });
    await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
    await page.waitForTimeout(200);
    problems += await audit(`models-${tag}`);
    await page.screenshot({ path: path.join(out, `models-${tag}-zh.png`) });
    await page.fill('#library-query', 'Qwen');
    await page.press('#library-query', 'Enter');
    await page.waitForFunction(() => location.hash === '#/models/find' && document.querySelector('#q')?.value === 'Qwen');
    console.log('PASS library search', tag);
    await page.evaluate(() => { location.hash = '#/models/downloaded'; });
    await page.waitForSelector('#library-query');


    // 2. Downloads, 进行中: one real run's phase, bytes, speed and its own actions.
    await seed({ run: true, records: false, view: 'downloads' });
    await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
    await page.waitForTimeout(200);
    problems += await audit(`downloads-active-${tag}`);
    await page.screenshot({ path: path.join(out, `downloads-active-${tag}-zh.png`) });

    // 3. Downloads, 最近记录 and the failure rows: ended runs keep their reason and one next step. Nothing is active here,
    // so the recent records are the subject (the empty 进行中 block above still says how to start one).
    await seed({ run: false, records: true, view: 'downloads' });
    await page.evaluate(() => {
      const m = document.getElementById('main');
      const h = document.getElementById('h-download-recent');
      m.scrollTop = Math.max(0, (h?.closest('.download-section')?.offsetTop || 0) - 150);
    });
    await page.waitForTimeout(250);
    problems += await audit(`downloads-recent-${tag}`);
    await page.screenshot({ path: path.join(out, `downloads-recent-${tag}-zh.png`) });

    if (process.env.PLINTH_SHOTS) {
      await page.evaluate(() => {
        document.getElementById('download-r-verify').scrollIntoView({ block: 'end' });
      });
      await page.waitForTimeout(400);
      await page.screenshot({ path: path.join(out, `failures-${tag}.png`) });
      if (w === 860) {
        await page.evaluate(() => document.getElementById('download-r-start').scrollIntoView({ block: 'center' }));
        await page.waitForTimeout(400);
        await page.screenshot({ path: path.join(out, `startup-${tag}.png`) });
      }
      await page.click('#download-r-start [data-action="dl-details"]');
      await page.waitForSelector('#dlg-download[open]');
      await page.keyboard.press('Escape');
      await page.waitForSelector('#dlg-download[open]', { state: 'hidden' });
      console.log('PASS stop cancellation and download details', tag);
      continue;
    }
    // 4. A failed row on its own, with the duplicate note of a repeated download above it.
    await seed({ run: true, records: true, view: 'downloads' });
    await page.evaluate(async () => {
      const { S } = await import('/js/store.js');
      const dl = await import('/js/screens/downloads.js');
      dl.jumpToDuplicate(S.run);
    });
    await page.waitForTimeout(900);
    const rowY = await page.evaluate(() => {
      const m = document.getElementById('main');
      const r = document.getElementById('download-r-failed');
      m.scrollTop = Math.max(0, r ? r.offsetTop - 210 : 0);
      return m.scrollTop;
    });
    await page.waitForTimeout(300);
    problems += await audit(`downloads-failure-${tag}`);
    await page.screenshot({ path: path.join(out, `downloads-failure-${tag}-zh.png`) });
    await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });

    // 5. One launch-parameter entry point, reached from a library row: the same #/prepare/config surface.
    await seed({ library: true, instance: true, run: null, records: false, view: 'models/downloaded' });
    await page.click('[data-lib-id="local/Qwen3.8-27B-Heretic-Q4_K_M@llama"] [data-action="asset-params"]', { timeout: 8000 });
    await page.waitForTimeout(900);
    const where = await page.evaluate(() => ({ hash: location.hash, panel: [...document.querySelectorAll('[data-view]:not([hidden])')].map((s) => s.dataset.view).join(','), h1: document.querySelector('[data-view]:not([hidden]) h1')?.textContent || '' }));
    console.log(`ENTRY ${tag}: ${JSON.stringify(where)}`);
    problems += await audit(`entry-points-${tag}`);
    await page.screenshot({ path: path.join(out, `entry-points-${tag}-zh.png`) });
    await page.evaluate(() => { document.getElementById('main').scrollTop = 0; });
  }
  console.log(problems ? `${problems} layout/fit problem(s)` : 'layout audit: ok');
  if (process.env.PLINTH_SHOTS && (problems || app.logs.some(l => l.includes('[pageerror]')))) process.exitCode = 1;
  console.log(app.logs.join('\n'));
} finally {
  await app.close();
}
