// Screenshots for issue #76 (zh-CN dark, mock backend): the prepare page's loading state while the
// plan is being made, and the network proxy field with its format example in Settings.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/shoot-prepare-76.mjs [outDir]     (default crates/plinth-desktop/screenshots/0.1.5/)
//
// The mock answers prepare_plan at once, so the plan request is held open from the page side: an
// init script wraps the Tauri invoke BEFORE any ui module loads (api.js captures
// `const T = window.__TAURI__` at load, so a later wrap would never be seen). The gate promise is
// released through `window.__prepGate()` once the loading state has been shot.
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', 'screenshots', '0.1.5');
mkdirSync(out, { recursive: true });

const app = await launch({ port: 9351 });
const { page } = app;
let problems = 0;
const check = (label, ok, detail = '') => { if (!ok) { problems += 1; console.log(`FAIL ${label} ${detail}`); } else console.log(`ok ${label}`); };
try {
  await page.setViewportSize({ width: 1400, height: 900 });

  await page.waitForTimeout(2500);
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.click('#onb-skip, #onb button:has-text("稍后再说")').catch(() => {});
  await page.waitForTimeout(600);

  // Pick the multi-engine demo model; it lands on the prepare page with a settled plan.
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(1200);
  await page.fill('#q', 'SC117/Qwen4-35B-A3B-abliterated').catch(() => {});
  await page.click('[data-action="models-search"]').catch(() => {});
  await page.waitForTimeout(1200);
  await page.click('[data-action="model-use"] >> nth=0').catch(() => {});
  await page.waitForTimeout(1500);
  const settled1 = /可以开始|Ready to start/.test(await page.textContent('[data-view="prepare"]').catch(() => ''));
  check('the first plan settles on the page', settled1);

  // Hold the next plan open from the page side: `window.__plinth` exposes store + api
  // (main.js: `window.__plinth = { S, go, onboarding, api, show }` under `?dev`, and the bare
  // `{ S, ... }` otherwise). api.plan captured `window.__TAURI__` at load and the bridge core is
  // not writable, so wrap at the api object instead: replace `api.plan` with a gated version that
  // delegates to the original. prepare.js imported the same `api` object, so the wrap is seen.
  const wrapped = await page.evaluate(async () => {
    const pl = window.__plinth;
    if (!pl?.api?.plan) return 'no api.plan';
    const orig = pl.api.plan.bind(pl.api);
    let release;
    const gate = new Promise((r) => { release = r; });
    window.__prepGate = release;
    window.__prepCount = 0;
    pl.api.plan = async (...args) => { window.__prepCount += 1; await gate; return orig(...args); };
    const sel = document.querySelector('#eng');
    if (!sel) return 'no #eng';
    const other = [...sel.options].map((o) => o.value).find((v) => v !== sel.value);
    sel.value = other;
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    return 'switched to ' + other;
  });
  console.log(`info: ${wrapped}`);
  await page.waitForTimeout(1800);
  const gated = await page.evaluate(() => window.__prepCount || 0).catch(() => -1);
  console.log(`info: gated prepare_plan calls so far: ${gated}`);
  const loadingText = await page.textContent('[data-view="prepare"]').catch(() => '');
  check('loading state is visible while the plan is made', /正在生成方案|Making the plan/.test(loadingText || ''), (loadingText || '').slice(0, 200));
  await page.screenshot({ path: path.join(out, 'prepare-loading-zh-dark.png') });

  // Release and let the plan land.
  await page.evaluate(() => { window.__prepGate && window.__prepGate(); });
  await page.waitForTimeout(1800);
  const settledText = await page.textContent('[data-view="prepare"]').catch(() => '');
  check('loading state clears when the plan lands', /可以开始|Ready to start/.test(settledText || ''), (settledText || '').slice(0, 200));

  // Settings -> network proxy with its format example.
  await page.evaluate(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(1800);
  await page.evaluate(() => { document.getElementById('s-proxy')?.scrollIntoView({ block: 'center' }); });
  await page.waitForTimeout(700);
  const proxyField = await page.evaluate(() => {
    const input = document.getElementById('s-proxy');
    const field = input?.closest('.field');
    return field ? field.textContent : '';
  });
  check('proxy field shows the format example', /127\.0\.0\.1:7890/.test(proxyField || '') && /格式|Format/.test(proxyField || ''), proxyField);
  await page.screenshot({ path: path.join(out, 'settings-proxy-zh-dark.png') });
} catch (e) {
  problems += 1;
  console.log(`FAIL threw: ${e.message}`);
} finally {
  await app.close().catch(() => {});
}
console.log(problems ? `${problems} problem(s)` : 'all checks passed');
process.exit(problems ? 1 : 0);
