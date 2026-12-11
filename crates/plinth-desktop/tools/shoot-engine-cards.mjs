// The Studio engine list at the owner's window (1600 px) and at the smallest one: the compact card, its Details
// disclosure, and the install plan line. The mock backend supplies the app; the engine rows are then filled with the
// shapes the real backend sends (a full note, an unlisted reason, install packages, a RAM label) so every long text
// the screen used to show is on the page, whichever build is measured.
//
// Usage: node tools/shoot-engine-cards.mjs <outDir> <tag> [lang]
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || `${WORK}/tmp/engine-cards`;
const tag = process.argv[3] || 'shot';
const lang = process.argv[4] || 'zh-CN';
mkdirSync(out, { recursive: true });
// A profile that has already passed the tutorial, so the Studio is what every shot shows.
mkdirSync(`${WORK}/tmp`, { recursive: true });
const data = mkdtempSync(path.join(os.tmpdir(), 'plinth-engine-cards-'));
writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ onboarding: { done: true, step: 8, choices: {} }, language: 'zh-CN' }));

const app = await launch({ port: 9377, data });
const { page, logs, close } = app;
const shot = async (name, w, h) => {
  await page.setViewportSize({ width: w, height: h });
  await page.waitForTimeout(500);
  await page.screenshot({ path: `${out}/engine-cards-${tag}-${name}-${w}x${h}.png` });
};
try {
  await page.waitForTimeout(3000);
  await page.waitForSelector('#onb [data-action="onb-skip"]', { timeout: 8000 }).catch(() => {});
  if (await page.locator('#onb [data-action="onb-skip"]').count()) {
    await page.locator('#onb [data-action="onb-skip"]').click({ timeout: 8000 }).catch(() => {});
    await page.waitForFunction(() => !document.getElementById('onb')?.open, null, { timeout: 8000 }).catch(() => {});
  }
  await page.waitForTimeout(500);
  await page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, lang);
  await page.waitForTimeout(500);
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await page.waitForTimeout(700);

  // The rows the real backend can send: the long note, the reason an engine is in the order, one package item per
  // part of the plan (some already here), and PolyStrata's RAM label.
  await page.evaluate(async () => {
    const { S } = await import('/js/store.js');
    const workspace = await import('/js/screens/workspace.js');
    const repo = 'demo/engine-cards';
    const file = 'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf';
    S.instance = { state: 'stopped' };
    S.current = { repo, file, engine: 'strata' };
    S.library = [{ id: `${repo}/${file}`, repo, files: [{ name: file, id: `${repo}/${file}` }] }];
    S.cards.set(repo, {
      repo, name: 'Qwen4-35B-A3B', recommended: 0, engines: ['strata', 'polystrata', 'basalt', 'llama_cpp'], engine_default: 'strata',
      engine_order: [
        { engine: 'strata', reason: { code: 'engine_choice_strata' } },
        { engine: 'polystrata', reason: { code: 'engine_choice_unlisted', params: { engine: 'PolyStrata' } } },
        { engine: 'basalt', reason: { code: 'engine_choice_unlisted', params: { engine: 'Basalt' } } },
        { engine: 'llama_cpp', reason: { code: 'engine_choice_fallback' }, fallback: true },
      ],
      files: [{ name: file, size_gb: 18, quant: 'Q4_K_XL', verdict: { ctx: 8192, gpu_layers: 99, cpu_moe: false, level: 'smooth', vram_gb: 14, ram_gb: 4, estimate: false } }],
    });
    S.engineTask = null;
    S.engines = [
      { id: 'llama_cpp', name: 'llama.cpp', note: { code: 'engine_note_llama' }, installed: true, size_mb: 0, support: { level: 'works', reasons: [] }, install_parts: [] },
      { id: 'strata', name: 'Strata', note: { code: 'engine_note_strata' }, installed: true, size_mb: 0, support: { level: 'recommended', reasons: [] }, install_parts: [] },
      {
        id: 'polystrata', name: 'PolyStrata', note: { code: 'engine_note_polystrata' }, installed: false, size_mb: 2410,
        support: { level: 'works', reasons: [] }, ram: { need_gb: 12, free_gb: 9 }, ram_note: { code: 'qeng_ram_shortfall', params: { engine: 'PolyStrata', needed: 12884901888, free: 9663676416 } },
        install_parts: [
          { name: 'control', label: 'shared control folder', bytes: 214000000, present: true },
          { name: 'engine', label: 'PolyStrata engine, CUDA 13 package (polystrata-0.7.1-cuda13.zip)', bytes: 1930000000, present: false },
          { name: 'runtime', label: 'NVIDIA runtime libraries', bytes: 480000000, present: false },
        ],
        install_note: 'PolyStrata ships one engine package per card family: CUDA 13 for Turing and newer, HIP for RDNA 2, 3 and 4.',
      },
      {
        id: 'basalt', name: 'Basalt', note: { code: 'engine_note_basalt' }, installed: false, size_mb: 2600,
        support: { level: 'works', reasons: [] },
        install_parts: [
          { name: 'control', label: 'shared control folder', bytes: 214000000, present: true },
          { name: 'converter', label: 'Basalt converter 0.7.1', bytes: 62000000, present: false },
          { name: 'engine', label: 'Basalt engine, CUDA 13 package (basalt-0.7.1-cuda13.zip)', bytes: 2660000000, present: false },
        ],
        install_note: 'Basalt ships its engine as the official release v0.7.1; another build can be used instead.',
      },
    ];
    await workspace.render();
  });
  await page.waitForTimeout(700);
  await shot('studio', 1600, 900);
  const cards = page.locator('section[aria-labelledby="h-eng"]');
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.waitForTimeout(300);
  await cards.scrollIntoViewIfNeeded();
  await cards.screenshot({ path: `${out}/engine-cards-${tag}-cards-1600x900.png` });
  // The end of the list: on the older card every engine repeated its install block down here.
  await page.evaluate(() => document.querySelector('section[aria-labelledby="h-eng"]')?.scrollIntoView({ block: 'end' }));
  await page.waitForTimeout(300);
  await page.screenshot({ path: `${out}/engine-cards-${tag}-cards-bottom-1600x900.png` });
  // the narrowest window the app allows, and a narrow one tall enough to show the whole list
  await page.setViewportSize({ width: 720, height: 400 });
  await page.waitForTimeout(400);
  await cards.scrollIntoViewIfNeeded();
  await page.waitForTimeout(300);
  await page.screenshot({ path: `${out}/engine-cards-${tag}-studio-narrow-720x400.png` });
  await page.setViewportSize({ width: 720, height: 900 });
  await page.waitForTimeout(400);
  await cards.scrollIntoViewIfNeeded();
  await page.waitForTimeout(300);
  await cards.screenshot({ path: `${out}/engine-cards-${tag}-cards-narrow-720x900.png` });
  // the disclosure itself, opened, so the note, the reason and the package list are visible
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.waitForTimeout(300);
  const details = page.locator('.engine-list details.eng-more');
  if (await details.count()) {
    await details.first().locator('summary').click();
    await page.waitForTimeout(500);
    await page.locator('.engine-list').screenshot({ path: `${out}/engine-cards-${tag}-studio-details-open-1600x900.png` });
  }
  if (await details.count() > 1) {
    await details.nth(1).locator('summary').click();
    await page.waitForTimeout(500);
    await page.locator('.engine-list').screenshot({ path: `${out}/engine-cards-${tag}-studio-packages-open-1600x900.png` });
  }
  console.log(`shots in ${out}`);
} finally {
  console.log(logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors');
  await close();
}
