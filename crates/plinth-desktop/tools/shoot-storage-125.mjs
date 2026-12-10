// Evidence for issue #125 (Settings > Storage): the storage card, the two choices a new root offers, and the card in
// place on the Settings page. Chinese and dark, mock backend, throwaway profile.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/shoot-storage-125.mjs [outDir]
// The two demo folders are made under D:\Plinth-125-demo (the nested path issue #126 asks for) and removed again at the
// end; the script refuses to run when that folder already exists. Paths are built with String.fromCharCode(92) so the
// separators survive every quoting layer.
import { closeSync, existsSync, ftruncateSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', '..', '..', 'docs', 'evidence', 'issue-125');
mkdirSync(out, { recursive: true });

const BS = String.fromCharCode(92);
const slash = (p) => p.split(BS).join('/');
const demo = 'D:' + BS + 'Plinth-125-demo';
if (existsSync(demo)) {
  console.log(`refusing to run: ${demo} already exists and is not this script's`);
  process.exit(1);
}
const first = demo + BS + 'Plinth';
const nested = demo + BS + 'AI' + BS + 'models' + BS + 'llm';
mkdirSync(first, { recursive: true });
mkdirSync(nested, { recursive: true });

// One model in the demo backend's library, so the move's numbers are real for it: a sparse 12 GiB file takes no disk.
const src = demo + BS + 'import-me';
mkdirSync(src, { recursive: true });
const modelFile = src + BS + 'Qwen3-8B-Q4_K_M.gguf';
const fd = openSync(modelFile, 'w');
ftruncateSync(fd, 12 * 1024 * 1024 * 1024);
closeSync(fd);

// The throwaway profile lives inside the demo folder too, so the card's note about the settings folder shows a path of
// this proof and no machine path is ever committed in a screenshot.
const data = demo + BS + 'profile';
mkdirSync(data, { recursive: true });
// The mock reads settings.json from the profile at start, exactly as the real app does.
writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ ui_language: 'zh-CN', library_root: first, library_roots: [first], library_root_chosen: true }));

const app = await launch({ port: 9371, data });
const { page } = app;
// WebView2 can reload the page once while it settles; a shot is not worth failing on that, so the early calls are retried.
const ev = async (fn, arg) => {
  try { return await page.evaluate(fn, arg); } catch (e) {
    if (!/Execution context was destroyed/.test(e.message)) throw e;
    await page.waitForTimeout(1500);
    return page.evaluate(fn, arg);
  }
};
let problems = 0;
const check = (label, ok, detail = '') => {
  if (!ok) problems += 1;
  console.log(`${ok ? 'ok' : 'FAIL'} ${label}${detail ? ` · ${detail}` : ''}`);
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(2500);
  await ev(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.click('#onb [data-action="onb-skip"]').catch(() => {});
  await page.waitForTimeout(500);

  // Add the nested folder through the same command the card's "Add a folder" button uses, then make it the library by
  // only changing the path: the first folder stays in the list, with its files untouched.
  await ev(async ([p, folder]) => {
    const pl = window.__plinth;
    await pl.api.importFolder(folder, true); // the demo library's one model, so the plan below has real numbers
    await pl.api.libraryRootAdd(p);
    const r = await pl.api.libraryRootActivate(p, 'path');
    pl.S.settings = r.settings; // the card redraws from the store, as the card's own button does
  }, [nested, src]);
  await ev(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(1500);
  await ev(() => { document.getElementById('sec-storage')?.scrollIntoView({ block: 'start' }); });
  await page.waitForTimeout(400);

  await page.locator('#sec-storage').screenshot({ path: path.join(out, '01-storage-card-zh-CN-dark.png') });

  const rows = await page.$$eval('#storage-roots > li', (els) => els.map((e) => e.innerText.replace(/\s+/g, ' ').trim()));
  check('both folders are listed', rows.length >= 2, `${rows.length} rows: ${rows.join(' | ')}`);
  check('the nested folder is active and shown as an absolute path', rows.some((r) => slash(r).includes(slash(nested)) && /正在使用/.test(r)));
  check('the old folder is still listed', rows.some((r) => slash(r).includes(slash(first)) && /用这个文件夹/.test(r)));
  const current = await page.textContent('#storage-current');
  check('the card shows the resolved path of the library', slash(current.trim()) === slash(nested), current);
  check('the card says where the settings live', /设置和日志在另一个文件夹/.test(await page.textContent('#sec-storage')));

  // The two choices: "Use this folder" on the old root offers only-change-the-path and move-the-models with the numbers.
  await page.click('#storage-roots [data-action="storage-use"] >> nth=0');
  await page.waitForTimeout(1500);
  const dlg = page.locator('#dlg-info');
  const dlgText = (await dlg.innerText()).replace(/\s+/g, ' ');
  check('the choice names only-change-the-path', /只改路径/.test(dlgText), dlgText.slice(0, 160));
  check('the choice names move-the-models', /移动模型/.test(dlgText));
  check('the choice shows what the move would take', /1 个文件/.test(dlgText) && /12\.88 GB/.test(dlgText) && /可用/.test(dlgText));
  check('the choice says the old folder stays listed', /原来的文件夹留在列表里/.test(dlgText));
  await dlg.screenshot({ path: path.join(out, '02-two-choices-zh-CN-dark.png') });

  await page.click('#dlg-info [data-action="dlg-close"]').catch(() => {});
  console.log(problems ? `${problems} problem(s)` : `ok: 2 shots in ${out}`);
} finally {
  await app.close();
  // WebView2 lets go of its profile a moment after the window closes: try again before giving up.
  for (let i = 0; i < 10; i++) {
    try { rmSync(demo, { recursive: true, force: true }); break; } catch (e) {
      if (i === 9) console.log(`note: ${demo} could not be removed: ${e.message}`);
      else await new Promise((r) => setTimeout(r, 700));
    }
  }
}
if (problems) process.exit(1);
