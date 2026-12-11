// Proof of issue #163, walked through the real interface: one model folder with several files, a picker that names
// each file's role/size/quantization, a choice remembered for the row, an explicit switch that stops the running model
// and loads the chosen file, and Parameters' Auto / Off control for the MTP draft layer. zh-CN and en.
//
//   node tools/proof-163-model-files.mjs
//
// Uses the demo backend (PLINTH_EXE points at the `mock-backend` build) so the switch can be walked through without a
// real engine; the grouping, roles and switch command are the same words and paths the real backend sends (`kind`,
// `instance_switch`). A throw-away data dir and library; nothing of the owner's profile is read or written.
// Screenshots go to screenshots/issue163-model-files/<lang>/.
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
// Two runs share this walkthrough: the demo backend can start and switch without a real engine, and the real backend
// has the local model card Parameters needs. `PLINTH_BACKEND` says which one the exe is.
const backend = process.env.PLINTH_BACKEND || 'mock';
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '..', 'screenshots', 'issue163-model-files');
mkdirSync(shots, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`); };

const gguf = (n) => Buffer.concat([Buffer.from('GGUF'), Buffer.from([3, 0, 0, 0]), Buffer.alloc(n)]);
const repo = 'local/Qwen3-8B';
const main = 'Qwen3-8B-Q4_K_M.gguf';
const second = 'Qwen3-8B-Q8_0.gguf';
const mtp = 'Qwen3-8B-MTP-Q8_0.gguf';
const mmproj = 'mmproj-Qwen3-8B-F16.gguf';

for (const lang of ['zh-CN', 'en']) {
  const data = `${base}/proof-163-${lang}`;
  const lib = `${data}/library`;
  const models = `${data}/models/Qwen3-8B`;
  rmSync(data, { recursive: true, force: true });
  mkdirSync(models, { recursive: true });
  mkdirSync(`${data}/library`, { recursive: true });
  writeFileSync(`${models}/${main}`, gguf(2_000_000));
  writeFileSync(`${models}/${second}`, gguf(3_000_000));
  writeFileSync(`${models}/${mtp}`, gguf(300_000));
  writeFileSync(`${models}/${mmproj}`, gguf(100_000));
  writeFileSync(`${data}/settings.json`, JSON.stringify({
    schema: 1, library_roots: [lib], active_library: lib, endpoints: ['https://hf-mirror.com'], gateway_port: 17879,
    language: lang, ui_language: lang, telemetry: false,
  }));
  writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'dark', ui_language: lang, onboarding: { done: true, step: 8, choices: {} } }));

  const app = await launch({ data, port: lang === 'en' ? 9292 : 9291, env: { PLINTH_LEGACY_DIR: `${data}/empty-legacy`, PLINTH_CHECK_DELAY_SECS: '99999' } });
  const { page } = app;
  const inv = (cmd, req) => page.evaluate(([c, r]) => window.__TAURI_INTERNALS__.invoke(c, { req: r }), [cmd, req]);
  const langDir = `${shots}/${backend}/${lang}`;
  mkdirSync(langDir, { recursive: true });
  const shot = async (name) => { await page.waitForTimeout(500); await page.screenshot({ path: `${langDir}/${name}.png` }); };
  try {
    await page.waitForTimeout(2500);
    // The tutorial may still be up (its own setting is per profile): skip it, as every walkthrough does.
    await page.click('#onb [data-action="onb-skip"], #onb button:has-text("稍后再说"), #onb button:has-text("Not now")').catch(() => {});
    await page.waitForTimeout(500);
    // 1. import the folder through the screen, so the library row is the real import result
    await page.evaluate(() => { location.hash = '#/models/find'; });
    await page.waitForTimeout(1000);
    await page.locator('#imp-path').scrollIntoViewIfNeeded();
    await page.fill('#imp-path', `${data}/models/Qwen3-8B`);
    await page.click('[data-action="imp-scan"]');
    await page.waitForTimeout(900);
    await page.click('[data-action="imp-add"]');
    await page.waitForTimeout(1200);
    await page.evaluate(() => { location.hash = '#/models/downloaded'; });
    await page.waitForTimeout(1000);
    const rows = page.locator('.lib-list > li');
    check(`${lang}: one folder is one library row`, (await rows.count()) === 1, `${await rows.count()} row(s)`);
    const rowText = (await rows.first().innerText()).replace(/\s+/g, ' ');
    check(`${lang}: the row lists the model, the MTP draft and the projector`, rowText.includes(main) && rowText.includes(mtp) && rowText.includes(mmproj), rowText.slice(0, 300));
    check(`${lang}: the row says the folder holds two model files`, /2/.test(rowText), rowText.slice(0, 200));
    check(`${lang}: each file carries its role`, /MTP|模型文件/.test(rowText), rowText.slice(0, 240));
    await shot('01-library-row');

    // 2. the picker: each file with its role, size and quantization; the draft is attached, not a model choice
    await page.click('[data-action="asset-use"]');
    await page.waitForTimeout(600);
    const dlg = page.locator('#dlg-file');
    check(`${lang}: the picker opened`, await dlg.isVisible());
    const picker = (await dlg.innerText()).replace(/\s+/g, ' ');
    check(`${lang}: every model file is a choice`, picker.includes(main) && picker.includes(second));
    check(`${lang}: the draft and the projector are attached, with their roles`, picker.includes(mtp) && picker.includes(mmproj) && /MTP|草稿/.test(picker) && /Vision|视觉/.test(picker), picker.slice(0, 300));
    await shot('02-file-picker');
    await page.click('[data-action="fp-close"]');

    if (backend === 'mock') {
      // 3. a running engine: the row becomes an explicit switch, and choosing another quant switches to it
      await inv('instance_start', { repo, file: main, engine: 'llama_cpp', preset: null });
      await page.waitForFunction(async () => (await window.__TAURI_INTERNALS__.invoke('instance_status')).instance.state === 'running', null, { timeout: 20000 });
      await page.evaluate(() => { location.hash = '#/models/downloaded'; });
      // The instance event and the screen redraw are two ticks: wait for the row to say switch, then read it.
      await page.waitForFunction(() => {
        const b = document.querySelector('.lib-list [data-action="asset-use"]');
        return !!b && (b.textContent.includes('Switch to this') || b.textContent.includes('切换到此模型'));
      }, null, { timeout: 5000 }).catch(() => {});
      const label = await rows.first().locator('[data-action="asset-use"]').innerText();
      check(`${lang}: a running model offers Switch to this`, /Switch to this|切换到此模型/.test(label), label);
      check(`${lang}: the library says the running model is stopped first`, /stopped first|先停止/.test((await page.locator('#lib-switch-note').innerText()).replace(/\s+/g, ' ')));
      await shot('03-library-running');
      await page.click('[data-action="asset-use"]');
      await page.waitForTimeout(500);
      await page.click(`[data-action="fp-file"][data-file="${second}"]`);
      await page.waitForTimeout(300);
      const chosen = await page.locator(`[data-action="fp-file"][data-file="${second}"]`).getAttribute('aria-checked');
      const goDisabled = await page.locator('[data-action="fp-go"]').getAttribute('aria-disabled');
      check(`${lang}: the chosen model file is the one picked`, chosen === 'true' && goDisabled !== 'true', `checked=${chosen} disabled=${goDisabled}`);
      await shot('04-switch-picker');
      await page.click('[data-action="fp-go"]');
      await page.waitForTimeout(4000);
      const status = (await inv('instance_status')).instance;
      check(`${lang}: the switch loaded the chosen file`, status.file === second && status.state === 'running', JSON.stringify(status));
      await page.evaluate(() => { location.hash = '#/workspace'; });
      await page.waitForTimeout(1000);
      await shot('05-after-switch');
    }

    if (backend === 'real') {
      // 3. Parameters needs the local model card: choose the model through the picker (nothing runs, so it is a use, not a
      // switch), which sets it as the current model and opens the Studio.
      await page.click('[data-action="asset-use"]');
      await page.waitForTimeout(600);
      await page.click(`[data-action="fp-file"][data-file="${main}"]`);
      await page.click('[data-action="fp-go"]');
      await page.waitForTimeout(2500);
      const current = (await inv('settings_get')).current_model;
      check(`${lang}: the chosen file is the current model`, current?.repo === repo && current?.file === main, JSON.stringify(current));
      await page.evaluate(() => { location.hash = '#/prepare/config'; });
      await page.waitForTimeout(1800);
      const tuning = (await page.locator('[data-view=tuning]').innerText()).replace(/\s+/g, ' ');
      check(`${lang}: Parameters has the speculative-decoding control`, /Speculative decoding|投机解码/.test(tuning), tuning.slice(0, 200));
      const opts = await page.locator('#p-drafting option').evaluateAll((os) => os.map((o) => o.value));
      check(`${lang}: the control is Auto / Off, never a hardcoded MTP choice`, opts.includes('') && opts.includes('off') && !opts.includes('mtp'), JSON.stringify(opts));
      const command = (await page.locator('.code').first().innerText()).replace(/\s+/g, ' ');
      check(`${lang}: Auto pairs the MTP draft file in the command`, command.includes(mtp) && command.includes('draft-mtp'), command);
      await page.locator('#p-drafting').scrollIntoViewIfNeeded();
      await shot('03-parameters-mtp-auto');
      // Off is a real choice: the file leaves the command
      await page.selectOption('#p-drafting', 'off');
      await page.waitForTimeout(800);
      const offCommand = (await page.locator('.code').first().innerText()).replace(/\s+/g, ' ');
      check(`${lang}: Off leaves the draft file out`, !offCommand.includes(mtp) && !offCommand.includes('draft-mtp'), offCommand);
      await shot('04-parameters-mtp-off');
    }
  } finally {
    await app.close();
  }
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed; screenshots in ${shots}`);
if (failed.length) process.exitCode = 1;
