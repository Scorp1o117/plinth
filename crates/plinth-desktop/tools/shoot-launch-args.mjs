// Screenshots for issue #74 (the extra-arguments field) and #78 (the "what is this?" dialog), zh-CN dark, on the
// mock backend: the Parameters field with arguments typed (and the launch command showing them), and the glossary
// dialog open over a param's "这是什么？", then closed with no dim layer left. Also drives the failure path the
// screenshot proves: an invalid value is refused where it was typed.
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/shoot-launch-args.mjs [outDir]     (default crates/plinth-desktop/screenshots/0.1.5/)
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', 'screenshots', '0.1.5');
mkdirSync(out, { recursive: true });

const app = await launch({ port: 9341 });
const { page } = app;
let problems = 0;
const check = (label, ok, detail = '') => { if (!ok) { problems += 1; console.log(`FAIL ${label} ${detail}`); } else console.log(`ok ${label}`); };
try {
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.waitForTimeout(2500);
  // zh-CN + dark (the app's defaults are zh-CN; set the theme explicitly so the shots are dark whatever the OS says)
  await page.evaluate(async (t) => { document.documentElement.dataset.theme = t; }, 'dark');
  await page.click('#onb [data-action="onb-skip"], #onb button:has-text("稍后再说")').catch(() => {});
  await page.waitForTimeout(600);

  // pick the demo model so Parameters has a model (same route the other shoots take)
  await page.evaluate(() => { location.hash = '#/models/find'; });
  await page.waitForTimeout(900);
  await page.fill('#q', 'Qwen2.5-0.5B').catch(() => {});
  await page.click('[data-action="models-search"]').catch(() => {});
  await page.waitForTimeout(800);
  await page.click('[data-action="model-use"] >> nth=0').catch(() => {});
  await page.waitForTimeout(800);

  await page.evaluate(() => { location.hash = '#/prepare/config'; });
  await page.waitForTimeout(1200);

  // type extra arguments: the field + the launch-command preview must show them
  await page.fill('#p-extra_args', '--temp 0.7 -n 512');
  await page.waitForTimeout(600);
  const cmdText = await page.textContent('[data-view="tuning"] .code').catch(() => '');
  check('preview shows the extra arguments', /--temp 0\.7 -n 512/.test(cmdText || ''), JSON.stringify(cmdText));
  await page.screenshot({ path: path.join(out, 'launch-args-zh-dark.png') });

  // an invalid value is refused where it was typed and never reaches the values
  await page.fill('#p-extra_args', '--x a&b');
  await page.waitForTimeout(500);
  const errText = await page.textContent('#extra-err').catch(() => '');
  check('shell character refused in the field', /命令行解释器|shell/i.test(errText || ''), JSON.stringify(errText));
  await page.fill('#p-extra_args', '--temp 0.7 -n 512');
  await page.waitForTimeout(400);

  // the glossary dialog: open it from a param's visible "这是什么？", shoot it, close it, prove no dim layer remains
  await page.evaluate(() => { document.querySelector('[data-view="tuning"] [data-action="term"]')?.click(); });
  await page.waitForTimeout(600);
  const termOpen = await page.evaluate(() => document.getElementById('dlg-term')?.open);
  check('help dialog opened', termOpen === true);
  await page.screenshot({ path: path.join(out, 'help-dialog-zh-dark.png') });
  await page.keyboard.press('Escape');
  await page.waitForTimeout(800);
  const after = await page.evaluate(() => {
    const d = document.getElementById('dlg-term');
    return { open: !!d?.open, anyOpen: !!document.querySelector('dialog[open]') };
  });
  check('Escape closed it and no dialog (dim layer) remains', after.open === false && after.anyOpen === false, JSON.stringify(after));
  await page.screenshot({ path: path.join(out, 'help-dialog-closed-zh-dark.png') });
} finally {
  const errs = app.logs.filter((l) => /pageerror|error/i.test(l) && !/favicon/i.test(l));
  if (errs.length) console.log(errs.join('\n'));
  await app.close();
}
console.log(problems ? `FAILURES: ${problems}` : 'all checks passed');
process.exitCode = problems ? 1 : 0;
