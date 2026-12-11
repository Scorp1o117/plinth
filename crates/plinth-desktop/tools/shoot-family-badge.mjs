// Screenshots for issues #69 + #79 (0.1.5): the model family marks on cards, in the library and in the
// detail dialog, and the top-right update badge with its panel - zh-CN, dark, 1280x800, mock backend.
// The badge needs an update on its way, which the mock backend has no server for, so the shots set the
// demo update slot directly (see cmds.rs update_status) and drive the same flow by hand afterwards.
// Usage: node tools/shoot-family-badge.mjs [outDir]
import { launch } from './drive.mjs';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '../screenshots/0.1.5');
mkdirSync(out, { recursive: true });

const NOTES = [
  'Plinth 0.1.5: what changed',
  '',
  '- Model cards now carry their family mark, so a shelf of Qwens reads at a glance.',
  '- An update badge sits quietly in the top-right and opens these notes.',
  '- The library rows show the same marks.',
  '',
  '中文说明',
  '- 更新徽标只在有更新时出现，点开就是这一页。',
].join('\n');

const app = await launch({ port: 9241 });
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const shot = async (name) => {
  await page.waitForTimeout(450);
  await page.screenshot({ path: `${out}/${name}.png` });
  console.log(name);
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2500);
  // zh-CN + dark for every shot (the 0.1.5 set).
  await inv('settings_set', { req: { patch: { ui_language: 'zh-CN', onboarding: { done: true, step: 8 } } } });
  await page.reload();
  await page.waitForTimeout(2000);
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });

  // A library with a few families in it, so the row marks are visible without any download.
  await page.evaluate(() => {
    const S = window.__plinth.S;
    const mk = (repo, name, file, size_gb) => ({
      id: `${repo}@main`, repo, name, source: 'download', path: `D:\\Plinth\\models\\${repo}\\main`, size_gb,
      revision: 'main', added_ms: 1,
      files: [{ name: file, size_gb, hash_state: 'ok', kind: 'model', id: `${repo}/main/${file}` }],
    });
    S.library = [
      mk('Qwen/Qwen3-8B-GGUF', 'Qwen3-8B', 'Qwen3-8B-Q4_K_M.gguf', 5.03),
      mk('bartowski/Llama-3.2-3B-Instruct-GGUF', 'Llama-3.2-3B-Instruct', 'Llama-3.2-3B-Instruct-Q4_K_M.gguf', 2.02),
      mk('unsloth/gemma-3-4b-it-GGUF', 'gemma-3-4b-it', 'gemma-3-4b-it-Q4_K_M.gguf', 3.34),
      mk('deepseek-ai/DeepSeek-R1-Distill-Qwen-7B-GGUF', 'DeepSeek-R1-Distill-Qwen-7B', 'DeepSeek-R1-Distill-Qwen-7B-Q4_K_M.gguf', 4.68),
    ];
  });
  await page.evaluate(() => { location.hash = '#/models/downloaded'; });
  await page.waitForTimeout(1200);
  await shot('family-library-zh-dark');

  // The models screen: recommended cards carry the marks (Qwen, Llama, Gemma, GPT-OSS...).
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(1800);
  await shot('family-models-zh-dark');

  // The detail dialog for one card (a Qwen), with its mark.
  const detail = page.locator('[data-action="model-detail"] >> nth=0');
  if (await detail.count()) { await detail.first().click(); await page.waitForTimeout(700); await shot('family-detail-zh-dark'); await page.keyboard.press('Escape'); await page.waitForTimeout(400); }

  // The badge, available: set the store the way an update://state event would, then repaint by navigating.
  await page.evaluate((notes) => {
    const S = window.__plinth.S;
    S.update = { state: 'available', version: '0.1.5', current: '0.1.0', mode: 'remind', notes, release_url: 'https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5', pending: null };
  }, NOTES);
  // A refresh notification is what repaints the top bar (renderStatus), the same path an
  // update://state event takes in store.js; the refresh-all button is the honest trigger.
  await page.click('[data-action="refresh-all"]');
  await page.waitForTimeout(900);
  await shot('update-badge-zh-dark');

  // The opened panel: notes and the card's buttons.
  await page.click('#update-badge');
  await page.waitForTimeout(700);
  await shot('update-panel-zh-dark');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(400);

  // Ready (downloaded and verified): the pill changes its words, the panel offers install-now.
  await page.evaluate((notes) => {
    const S = window.__plinth.S;
    S.update = { state: 'ready', version: '0.1.5', current: '0.1.0', mode: 'auto', notes: '', pending: { version: '0.1.5', notes, release_url: 'https://github.com/Scorp1o117/plinth/releases/tag/v0.1.5' } };
  }, NOTES);
  await page.click('[data-action="refresh-all"]');
  await page.waitForTimeout(900);
  await shot('update-ready-zh-dark');
  await page.waitForTimeout(1600); // let the refresh toast leave
  await page.click('#update-badge');
  await page.waitForTimeout(900);
  await page.waitForTimeout(900); // the dialog entrance (dlg-in, both) settles to opacity 1
  await shot('update-ready-panel-zh-dark');
  console.log(app.logs.filter((l) => /error/i.test(l)).join('\n') || 'no console errors');
} finally {
  await app.close();
}
