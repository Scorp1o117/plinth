// Proof of issue #163 (the parts a window shows): a library model with several weight files asks which one, a running
// model is switched only behind a "stop A, load B" confirmation, and the Parameters page has the speculative-decoding
// choice with the MTP draft the library holds.
//
//   node tools/proof-163-model-switch-mtp.mjs
//
// A throw-away data dir, library and model folder (PLINTH_DATA_DIR, PLINTH_LOCK_DIR and target/tmp): the owner's
// %APPDATA%\Plinth and model folders are never read or written. Screenshots go to
// crates/plinth-desktop/screenshots/issue163-model-switch-mtp (en, dark). The stop -> wait -> start state machine itself
// needs no engine and is pinned by tools/test-model-switch.mjs; this proof never presses the final start.
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = process.env.PLINTH_PROOF_SHOTS || path.join(here, '../screenshots/issue163-model-switch-mtp');
mkdirSync(shots, { recursive: true });
const base = (process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`).replace(/\\/g, '/');
const data = `${base}/proof-163-profile`;
const library = `${base}/proof-163-library`;
const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The minimal GGUF header Plinth reads: the signature, version 3, no tensors, and the keys an engine decision needs. */
function gguf({ arch = 'qwen3', block = 32, nextn = null, pad = 0 } = {}) {
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
  const str = (s) => { const b = Buffer.from(s, 'utf8'); return Buffer.concat([u64(b.length), b]); };
  const kvs = [['general.architecture', 8, str(arch)], [`${arch}.block_count`, 4, u32(block)]];
  if (nextn != null) kvs.push([`${arch}.nextn_predict_layers`, 4, u32(nextn)]);
  return Buffer.concat([Buffer.from('GGUF'), u32(3), u64(0), u64(kvs.length), ...kvs.map(([k, t, v]) => Buffer.concat([str(k), u32(t), v])), Buffer.alloc(pad)]);
}

for (const d of [data, library]) rmSync(d, { recursive: true, force: true });
mkdirSync(data, { recursive: true });
// A model folder of this PC with two quants and the MTP draft layer of the file: one model, three files.
const rev = `${library}/models/local/Qwen4/imported`;
mkdirSync(`${rev}/MTP`, { recursive: true });
writeFileSync(`${rev}/Qwen4-UD-Q4_K_XL.gguf`, gguf({ arch: 'qwen4exp', block: 41, nextn: 1, pad: 3_000_000 }));
writeFileSync(`${rev}/Qwen4-Q8_0.gguf`, gguf({ arch: 'qwen4exp', block: 41, nextn: 1, pad: 5_000_000 }));
writeFileSync(`${rev}/MTP/Qwen4-MTP-Q8_0.gguf`, gguf({ arch: 'qwen4exp', block: 41, nextn: 1, pad: 1_000_000 }));
// The library and the interface of the throw-away profile (a partial settings.json takes the defaults for the rest).
writeFileSync(`${data}/settings.json`, JSON.stringify({ active_library: library, library_roots: [library], gateway_port: 17870 }));
writeFileSync(`${data}/desktop-ui.json`, JSON.stringify({ theme: 'dark', ui_language: 'en', onboarding: { done: true, step: 8, choices: {} } }));

const app = await launch({ data, env: { PLINTH_DATA_DIR: data, PLINTH_LOCK_DIR: `${data}/locks` } });
const { page, logs } = app;
try {
  await sleep(3000);
  // Commands that take a `req` are given `{ req }`, as the UI's api.js does; the rest take no argument.
  const inv = (cmd, payload = {}) => page.evaluate(([c, p]) => window.__TAURI_INTERNALS__.invoke(c, p), [cmd, payload]);
  const ask = (cmd, req) => inv(cmd, { req });
  const rows = await inv('library_list');
  check('the folder is one model, not a model per file', rows.length === 1 && rows[0].repo === 'local/Qwen4', JSON.stringify(rows.map((r) => r.repo)));
  const row = rows[0] || {};
  check('its weight files are the two quants', (row.files || []).map((f) => f.name).sort().join(',') === 'Qwen4-Q8_0.gguf,Qwen4-UD-Q4_K_XL.gguf', JSON.stringify((row.files || []).map((f) => f.name)));
  check('the MTP draft layer is recorded beside it, never as a model', row.mtp_draft === 'MTP/Qwen4-MTP-Q8_0.gguf' && String(row.mtp_draft_id).startsWith('local/Qwen4/imported/MTP/'), JSON.stringify(row.mtp_draft_id));
  check('the draft does not count towards the model size', row.files.every((f) => f.kind === 'model'), JSON.stringify(row.files.map((f) => f.kind)));
  const nextn = await ask('model_mtp_info', { repo: 'local/Qwen4', file: 'Qwen4-UD-Q4_K_XL.gguf', revision: null });
  check('the file\'s own GGUF header declares its MTP layer', nextn.model_mtp === true && nextn.mtp_layers === 1, JSON.stringify(nextn));
  check('and the backend names the draft the library holds', nextn.draft?.name === 'MTP/Qwen4-MTP-Q8_0.gguf', JSON.stringify(nextn.draft));

  await page.evaluate(() => { location.hash = '#/assets'; });
  await page.waitForTimeout(1500);
  await page.screenshot({ path: `${shots}/library-one-model-two-files-mtp-draft.png` });
  const badge = await page.locator('.lib-list .badge', { hasText: 'MTP' }).count();
  check('the library row shows the MTP draft tag', badge >= 1, String(badge));

  // "Use" on a model with two weight files asks which one: recommendation, old default, keyboard radiogroup.
  await page.click('[data-view=assets] [data-action="asset-use"]');
  await page.waitForTimeout(800);
  check('the chooser is up', await page.locator('#dlg-files[open]').count() === 1);
  const files = await page.locator('#dlg-files [data-action="file-choice"] .t-item').allInnerTexts();
  check('both weight files are offered, the projector and the draft are not', files.length === 2 && files.some((f) => f.includes('Qwen4-Q8_0.gguf')) && !files.some((f) => f.includes('mmproj') || f.includes('MTP/')), JSON.stringify(files));
  const marked = await page.locator('#dlg-files .badge').allInnerTexts();
  check('the recommendation and the old default are marked', marked.some((m) => /Recommended/i.test(m)) && marked.some((m) => /Default/i.test(m)), JSON.stringify(marked));
  check('a radio group, with the ticked row said in ARIA', await page.locator('#dlg-files [role="radiogroup"]').count() === 1 && await page.locator('#dlg-files [role="radio"][aria-checked="true"]').count() === 1);
  await page.screenshot({ path: `${shots}/chooser-two-weight-files.png` });
  // The arrow keys move the tick without a mouse.
  await page.locator('#dlg-files [role="radio"]').first().focus();
  const before = await page.locator('#dlg-files [role="radio"][aria-checked="true"]').getAttribute('data-file');
  await page.keyboard.press('ArrowDown');
  await page.waitForTimeout(300);
  const after = await page.locator('#dlg-files [role="radio"][aria-checked="true"]').getAttribute('data-file');
  check('ArrowDown moves the choice', before !== after, `${before} -> ${after}`);
  await page.click('#dlg-files [data-action="file-cancel"]');
  await page.waitForTimeout(400);

  // A running model: "use" asks first, and only the confirmation is pressed (no engine is started by this proof).
  await page.evaluate(async () => {
    const { S, notify } = await import('./js/store.js');
    S.instance = { state: 'running', name: 'Qwen4 Q4 (running)', repo: 'local/Qwen4', file: 'Qwen4-UD-Q4_K_XL.gguf', engine: 'llama_cpp', port: 17870, pid: 4242, vram_mb: 5120, ram_mb: 2048, started_ms: Date.now() };
    notify('instance');
  });
  await page.waitForTimeout(500);
  // Use -> choose the file -> that is the moment the running model is asked about, never before.
  await page.click('[data-view=assets] [data-action="asset-use"]');
  await page.waitForTimeout(800);
  check('the chooser comes first, even with a model running', await page.locator('#dlg-files[open]').count() === 1);
  await page.click('#dlg-files [data-action="file-use"]');
  await page.waitForTimeout(800);
  check('the switch confirmation is up, not a stop', await page.locator('#dlg-switch[open]').count() === 1);
  const switchText = await page.locator('#dlg-switch').innerText();
  check('it names the model that stops and the one that loads', /Qwen4 Q4 \(running\)/.test(switchText) && /Qwen4/.test(switchText) && /Stop/i.test(switchText) && /Load/i.test(switchText), switchText.split('\n').slice(0, 6).join(' | '));
  check('nothing was stopped from opening the confirmation', (await page.evaluate(async () => (await import('./js/store.js')).S.instance.state)) === 'running');
  await page.screenshot({ path: `${shots}/switch-confirmation.png` });
  await page.click('#dlg-switch [data-action="switch-cancel"]');
  await page.waitForTimeout(400);
  await page.evaluate(async () => {
    const { S, notify } = await import('./js/store.js');
    S.instance = { state: 'stopped' };
    notify('instance');
  });

  // The Parameters page: the speculative-decoding choice and the MTP draft this PC holds.
  await page.evaluate(async () => { const st = await import('./js/store.js'); await st.setCurrent({ repo: 'local/Qwen4', file: 'Qwen4-UD-Q4_K_XL.gguf', engine: 'llama_cpp' }); });
  await page.evaluate(() => { location.hash = '#/tuning'; });
  for (let i = 0; i < 40 && (await page.locator('#p-drafting').count()) === 0; i++) await sleep(400);
  check('the Parameters page has the speculative-decoding control for llama.cpp', await page.locator('#p-drafting').count() === 1);
  const stateLine = await page.locator('#p-drafting').locator('xpath=ancestor::div[@class="param"][1]').innerText();
  check('automatic says the file declares its MTP layer, so llama.cpp will draft with it', /declares 1 next-token \(MTP\) layer/.test(stateLine) && /draft-mtp/.test(stateLine), stateLine.replace(/\n/g, ' | ').slice(0, 220));
  const options = await page.locator('#p-draft_file option').allInnerTexts();
  check('the MTP draft of this PC is one of the choices', options.some((o) => o.includes('Qwen4-MTP-Q8_0.gguf')), JSON.stringify(options));
  await page.selectOption('#p-draft_file', { label: options.find((o) => o.includes('Qwen4-MTP-Q8_0.gguf')) });
  await page.waitForTimeout(900);
  const afterPick = await page.locator('#p-drafting').locator('xpath=ancestor::div[@class="param"][1]').innerText();
  check('choosing it says the draft model will be loaded (-md)', /-md/.test(afterPick) && /Qwen4-MTP-Q8_0\.gguf/.test(afterPick), afterPick.replace(/\n/g, ' | ').slice(0, 220));
  // Parameters keeps its values on Save (and on "save and start"): the choice is a setting, so a restart keeps it.
  await page.click('[data-action="tune-save"]');
  await page.waitForTimeout(900);
  const saved = await inv('settings_get');
  const preset = saved.presets?.['local/Qwen4']?.['Qwen4-UD-Q4_K_XL.gguf'] || {};
  check('the choice is saved for this model file (it survives a restart)', preset.drafting === 'mtp' && String(preset.draft_file).endsWith('MTP/Qwen4-MTP-Q8_0.gguf'), JSON.stringify(preset));
  // Put the speculative-decoding block in the middle of the page (the sticky save bar keeps the bottom 90 px).
  await page.evaluate(() => {
    const box = document.getElementById('p-drafting').closest('.param');
    const main = document.getElementById('main');
    main.scrollTop += box.getBoundingClientRect().top - main.getBoundingClientRect().top - 260;
  });
  await page.waitForTimeout(600);
  await page.screenshot({ path: `${shots}/parameters-speculative-decoding.png` });

  // Prepare page: the same choice, and "automatic" tells the truth for a file that is already here (review item 6).
  await page.evaluate(() => { location.hash = '#/prepare'; });
  for (let i = 0; i < 60 && (await page.locator('#drafting').count()) === 0; i++) await sleep(400);
  await page.selectOption('#draft_file', '');
  for (let i = 0; i < 30 && (await page.locator('#draft_file').count()) === 0; i++) await sleep(300);
  await page.selectOption('#drafting', '');
  await sleep(900);
  const prepState = await page.locator('#draft-state').innerText().catch(() => '');
  check('Prepare says what automatic will do with this file that is already here', /declares 1 next-token \(MTP\) layer/.test(prepState) && !/once the files are here/i.test(prepState), prepState);
} finally {
  const errors = logs.filter((l) => /\[error\]|pageerror/i.test(l));
  if (errors.length) console.log(errors.join('\n'));
  await app.close();
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed; screenshots in ${shots}`);
process.exit(failed ? 1 : 0);
