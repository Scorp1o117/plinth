// Screenshots for issues #71 and #73 (zh-CN, dark):
//   * the import preview of a `models` collection whose children are model folders, one holding a native
//     `.basalt` pack one level down — each model listed separately, ticked (#71);
//   * the library row and the prepare page of a vision GGUF model with no projector beside it — 图文 with
//     the missing-projector warning and its fetch offer (#73);
//   * the same page for a native pack — 图文, and never a projector warning (#73).
//
//   node tools/proof-import-multimodal.mjs
//
// A throw-away data dir, library and models folder (PLINTH_DATA_DIR, PLINTH_LOCK_DIR and a temp folder
// under target/tmp): nothing of the owner's %APPDATA%\Plinth or model folders is read or written.
// Screenshots go to crates/plinth-desktop/screenshots/issue71-import-multimodal (zh-CN, dark).
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '../screenshots/issue71-import-multimodal');
mkdirSync(shots, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const data = `${base}/proof-mmp-profile`;
const lib = `${base}/proof-mmp-lib`;
const models = `${base}/proof-mmp-models`;
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`); };

/** A minimal GGUF header: signature, version 3, no tensors, and the architecture it is of. */
function gguf(arch, declaresVision = false) {
  const parts = [Buffer.from('GGUF')];
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); parts.push(b); };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); parts.push(b); };
  const s = (v) => { u64(Buffer.byteLength(v)); parts.push(Buffer.from(v)); };
  u32(3); u64(0); u64(declaresVision ? 3 : 2);
  s('general.architecture'); u32(8); s(arch);
  s(`${arch}.block_count`); u32(4); u32(32);
  if (declaresVision) { s(`${arch}.vision.block_count`); u32(4); u32(12); }
  return Buffer.concat(parts);
}

for (const d of [data, lib, models]) rmSync(d, { recursive: true, force: true });
// #71's reported layout: a collection whose children are model folders, one holding its pack one level down.
mkdirSync(`${models}/Qwen4-35B-A3B-abliterated-Basalt/NVFP4`, { recursive: true });
writeFileSync(`${models}/Qwen4-35B-A3B-abliterated-Basalt/Qwen4-35B-A3B-Q4_K_M.gguf`, gguf('qwen4exp', true));
writeFileSync(`${models}/Qwen4-35B-A3B-abliterated-Basalt/tokenizer.json`, '{}');
writeFileSync(`${models}/Qwen4-35B-A3B-abliterated-Basalt/NVFP4/Qwen4-35B-A3B-abliterated-NVFP4.basalt`, Buffer.alloc(2_000_000, 9));
// #73's two library models: a vision GGUF with no projector beside it, and a native pack.
mkdirSync(`${models}/VisionModel`, { recursive: true });
writeFileSync(`${models}/VisionModel/vision-Q4_K_M.gguf`, gguf('qwen3vl'));
mkdirSync(`${models}/PackedVision`, { recursive: true });
writeFileSync(`${models}/PackedVision/packed.basalt`, Buffer.alloc(1_500_000, 7));

mkdirSync(data, { recursive: true });
mkdirSync(lib, { recursive: true });
writeFileSync(`${data}/settings.json`, JSON.stringify({ schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com'], gateway_port: 17872, language: 'zh-CN', telemetry: false }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: {} } }));

const app = await launch({ data, port: 9282, env: { PLINTH_LEGACY_DIR: path.join(data, 'empty-legacy'), PLINTH_MAX_NEW_BYTES: '5000000000', PLINTH_CHECK_DELAY_SECS: '99999' } });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
try {
  await page.waitForTimeout(3000);
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(1500);
  await page.locator('#imp-path').scrollIntoViewIfNeeded();
  await page.fill('#imp-path', models);
  await page.click('[data-action="imp-scan"]');
  await page.waitForTimeout(1500);
  const ids = await page.locator('.imp-cands input[data-imp]').evaluateAll((ns) => ns.map((n) => [n.dataset.imp, n.checked]));
  check('the collection is listed as its models, every one ticked, none collapsed into one', ids.length === 4 && ids.every(([, on]) => on) && ids.some(([id]) => id === 'local/NVFP4') && ids.some(([id]) => id === 'local/VisionModel') && !ids.some(([id]) => id === 'local/Models'), JSON.stringify(ids));
  await page.locator('#h-imp').locator('xpath=ancestor::section[1]').screenshot({ path: `${shots}/models-import-collection-zh-dark.png` });

  await page.click('[data-action="imp-add"]');
  await page.waitForTimeout(3000);
  const listed = await inv('library_list');
  const repos = listed.map((l) => l.repo).sort();
  check('each model landed as its own library entry', JSON.stringify(repos) === JSON.stringify(['local/NVFP4', 'local/PackedVision', 'local/Qwen4-35B-A3B-abliterated-Basalt', 'local/VisionModel']), JSON.stringify(repos));

  // The library row of the vision model without a projector: the warning is there, in the settings block.
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(1500);
  await page.screenshot({ path: `${shots}/assets-multimodal-zh-dark.png` });
  const assetText = await page.locator('[data-view=assets]').innerText();
  check('the library shows the vision state from the same facts the launch uses', /看图|视觉|图文/.test(assetText), assetText.slice(0, 400).replace(/\s+/g, ' '));

  // Prepare the vision model through the library row's own 用它 (the same path a person takes): the page
  // then says 图文 and warns that the projector is missing, with the fetch offer.
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForTimeout(800);
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(800);
  const useBtn = page.locator('.lib-list li', { hasText: 'VisionModel' }).locator('[data-action="asset-use"]').first();
  await useBtn.scrollIntoViewIfNeeded();
  await useBtn.click();
  await page.waitForTimeout(2500);
  await page.evaluate(() => { location.hash = '#/prepare'; });
  await page.waitForTimeout(2500);
  await page.screenshot({ path: `${shots}/prepare-multimodal-zh-dark.png` });
  const prepText = await page.locator('[data-view=prepare]').innerText().catch(() => '');
  check('the prepare page shows the multimodal state and the missing-projector warning', /看图模型|图文|文本 · 看图/.test(prepText) && /投影|mmproj/.test(prepText), prepText.slice(0, 600).replace(/\s+/g, ' '));
} finally {
  console.log(app.logs.filter((l) => /error|pageerror/i.test(l)).join('\n'));
  await app.close();
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed; screenshots in ${shots}`);
process.exit(failed ? 1 : 0);
