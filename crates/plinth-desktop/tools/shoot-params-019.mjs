// Issue #219 evidence: the per-model launch editor in the demo backend, with a seeded model, a seeded launch file,
// a real external-edit conflict, a raw flag that duplicates a control, and a seeded running model. 1600x900 and
// 860x900, with the row audit (tools/layout-audit.mjs) run on the same page and viewport as each shot.
//   node tools/shoot-params-019.mjs docs/evidence/params-019
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { AUDIT, FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/params-019`;
mkdirSync(out, { recursive: true });
const ID = 'Qwen/Qwen3-8B-GGUF/main/Qwen3-8B-Q4_K_M.gguf';
const FILE = 'Qwen3-8B-Q4_K_M.gguf';
const enc = encodeURIComponent(ID);

const launchFile = (context = 8192, extra = ['--temp', '0.7']) => JSON.stringify({
  schemaVersion: 1,
  model: ID,
  engine: 'llama_cpp',
  preset: 'balanced',
  context,
  gpu_layers: 28,
  tuning: { cache_type: 'q8_0', flash_attn: true, batch: 256, threads: 8, devices: [0] },
  extra_args: extra,
}, null, 2) + '\n';

function seed({ running = false, extra = ['--temp', '0.7'] } = {}) {
  const dir = path.join(WORK, 'tmp', `params019-${running ? 'run' : 'edit'}-${Date.now()}`);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({
    ui_language: 'en',
    library_root: path.join(dir, 'library'),
    library_roots: [path.join(dir, 'library')],
    library_root_chosen: true,
    onboarding: { done: true, step: 3, choices: { model: { repo: 'Qwen/Qwen3-8B-GGUF', file: FILE } } },
    mock_fail: '',
  }, null, 2));
  mkdirSync(path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'), { recursive: true });
  writeFileSync(path.join(dir, 'library.json'), JSON.stringify([{
    id: ID, repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', source: 'download',
    path: path.join(dir, 'library', 'models', 'Qwen', 'Qwen3-8B-GGUF', 'main'),
    files: [{ id: ID, name: FILE, size_gb: 4.92, hash_state: 'ok', kind: 'model' }],
    size_gb: 4.92, added_ms: 0,
  }], null, 2));
  const launchPath = path.join(dir, 'params', 'Qwen', 'Qwen3-8B-GGUF', 'main', `${FILE}.launch.json`);
  writeFileSync(launchPath, launchFile(8192, extra));
  if (running) {
    writeFileSync(path.join(dir, 'instance.json'), JSON.stringify({
      state: 'running', repo: 'Qwen/Qwen3-8B-GGUF', name: 'Qwen3 8B', file: FILE, engine: 'llama_cpp',
      port: 18081, pid: 4242, vram_mb: 8600, ram_mb: 900, ctx: 8192, started_ms: 0, tok_s_hint: 42.0, message: null,
    }));
  }
  return { dir, launchPath };
}

async function shot(page, name) {
  await page.screenshot({ path: path.join(out, `${name}.png`) });
  console.log(`shot ${name}.png`);
}

// The row audit (tools/layout-audit.mjs) and the one-line label fit, on the same page and viewport as each shot:
// a ragged card row or a cut-off button in either language is a failure of this evidence run, not of the reader.
const audit = async (page, label) => {
  const r = await page.evaluate(AUDIT), f = await page.evaluate(FIT);
  console.log(`AUDIT ${label}: ${r.length ? '\n  ' + r.join('\n  ') : 'ok'}`);
  if (f.length) console.log(`FIT ${label}:\n  ` + f.join('\n  '));
  return r.length + f.length;
};

const theme = (page, t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);

async function open(app, hash) {
  await app.page.setViewportSize({ width: 1600, height: 900 });
  await app.page.waitForTimeout(2200);
  await app.page.evaluate((h) => { location.hash = h; }, hash);
  await app.page.waitForTimeout(1400);
}

// 1. editor + JSON card, 1600 and 860
{
  const { dir } = seed();
  const app = await launch({ port: 9296, data: dir });
  const { page } = app;
  try {
    await open(app, `#/models/params/${enc}`);
    await theme(page, 'light');
    await page.waitForTimeout(400);
    await shot(page, 'editor-1600x900');
    await audit(page, 'editor 1600');
    // the card that names the file and its path, on its own screenful
    await page.evaluate(() => document.getElementById('h-file')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);
    await shot(page, 'per-model-json-1600x900');
    await page.setViewportSize({ width: 860, height: 900 });
    await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
    await page.waitForTimeout(500);
    await shot(page, 'editor-860x900');
    await audit(page, 'editor 860');
    await page.evaluate(() => document.getElementById('h-file')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);
    await shot(page, 'per-model-json-860x900');
  } finally { await app.close?.(); }
}

// 2. a real external edit: the file changes after the page read it, save is refused and the conflict is shown
{
  const { dir, launchPath } = seed();
  const app = await launch({ port: 9297, data: dir });
  const { page } = app;
  try {
    await open(app, `#/models/params/${enc}`);
    // someone edits the file outside Plinth, to another context
    writeFileSync(launchPath, launchFile(4096, ['--temp', '0.9']));
    // the page changes its own context and saves: the fingerprint no longer matches
    await page.evaluate(() => {
      const n = document.getElementById('ctx-num');
      n.value = '16384';
      n.dispatchEvent(new Event('input', { bubbles: true }));
      n.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await page.waitForTimeout(500);
    await page.click('#params-save').catch(() => {});
    await page.waitForTimeout(3600);
    await page.evaluate(() => document.getElementById('params-conflict')?.scrollIntoView({ block: 'center' }));
    await page.waitForTimeout(300);
    await theme(page, 'light');
    await shot(page, 'conflict-1600x900');
    await audit(page, 'conflict 1600');
    await page.setViewportSize({ width: 860, height: 900 });
    await page.waitForTimeout(400);
    await page.evaluate(() => document.getElementById('params-conflict')?.scrollIntoView({ block: 'center' }));
    await shot(page, 'conflict-860x900');
    await audit(page, 'conflict 860');
  } finally { await app.close?.(); }
}

// 3. the running model says the change takes effect after a restart
{
  const { dir } = seed({ running: true });
  const app = await launch({ port: 9298, data: dir });
  const { page } = app;
  try {
    await open(app, `#/models/params/${enc}`);
    await theme(page, 'light');
    await page.waitForTimeout(400);
    await shot(page, 'running-1600x900');
    await audit(page, 'running 1600');
    await page.setViewportSize({ width: 860, height: 900 });
    await page.waitForTimeout(400);
    await page.evaluate(() => { const m = document.getElementById('main'); m.scrollTop = 0; });
    await shot(page, 'running-860x900');
    await audit(page, 'running 860');
  } finally { await app.close?.(); }
}

// 4. a raw flag in the extra arguments that sets the same option as a control: no automatic winner, no save
{
  const { dir } = seed({ extra: ['-c', '4096', '--temp', '0.7'] });
  const app = await launch({ port: 9299, data: dir });
  const { page } = app;
  try {
    await open(app, `#/models/params/${enc}`);
    await theme(page, 'light');
    await page.waitForTimeout(400);
    await page.evaluate(() => document.getElementById('params-raw-conflict')?.scrollIntoView({ block: 'center' }));
    await page.waitForTimeout(300);
    await shot(page, 'raw-conflict-1600x900');
    await audit(page, 'raw conflict 1600');
    await page.setViewportSize({ width: 860, height: 900 });
    await page.waitForTimeout(400);
    await page.evaluate(() => document.getElementById('params-raw-conflict')?.scrollIntoView({ block: 'center' }));
    await shot(page, 'raw-conflict-860x900');
    await audit(page, 'raw conflict 860');
  } finally { await app.close?.(); }
}
console.log(`evidence in ${out}`);
