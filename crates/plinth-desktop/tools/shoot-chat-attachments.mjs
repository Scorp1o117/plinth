// Issue #239: the chat composer with files attached, in Chinese and the dark theme.
//   node tools/shoot-chat-attachments.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//
// The files go in through the real picker path (the hidden `#chat-file` input), so the page reads them, checks them and
// draws the chips exactly as it does for a person. The second shot stages a PDF, which this stage refuses, to show the
// sentence in the place it appears.
import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '../screenshots/0.1.7');
mkdirSync(out, { recursive: true });
const files = path.join(WORK, 'tmp', 'chat-attachments');
mkdirSync(files, { recursive: true });
// A real icon as the picture (the chip draws the file's own bytes), a short source file, and a PDF this stage refuses.
copyFileSync(path.join(here, '../icons/128x128.png'), path.join(files, 'screenshot.png'));
writeFileSync(path.join(files, 'main.rs'), 'fn main() {\n    println!("hello from the attached file");\n}\n');
writeFileSync(path.join(files, 'scan.pdf'), '%PDF-1.4\n%%EOF\n');

const app = await launch({ port: 9298 });
const { page, logs } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const lang = (l) => page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, l);
const fit = async (label) => { const f = await page.evaluate(FIT); if (f.length) console.log(`FIT ${label}:\n  ${f.join('\n  ')}`); };
const state = () => page.evaluate(async () => (await import('./js/store.js')).S.instance.state);

let problems = 0;
try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(2500);
  await lang('zh-CN');
  await theme('dark');
  await page.waitForTimeout(300);
  if (await page.$('#onb [data-action="onb-skip"]')) { await click('#onb [data-action="onb-skip"]'); await page.waitForTimeout(400); }

  // A model has to be running for the composer: start the demo one the way the Studio page does.
  await go('models/find');
  await page.fill('#q', 'Qwen2.5-0.5B');
  await click('[data-action="models-search"]');
  await page.waitForTimeout(700);
  await click('[data-action="model-use"] >> nth=0');
  await page.waitForTimeout(600);
  await go('prepare');
  await page.waitForTimeout(500);
  const run = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
  if (run) await run.click();
  for (let i = 0; i < 120 && (await state()) !== 'running'; i++) await page.waitForTimeout(500);
  if ((await state()) !== 'running') throw new Error(`the demo model did not start (state ${await state()})`);

  await go('chat');
  await page.waitForTimeout(1200);
  await theme('dark');
  // One picture and one text file, through the same input the attach button opens.
  await page.setInputFiles('#chat-file', [path.join(files, 'screenshot.png'), path.join(files, 'main.rs')]);
  await page.waitForTimeout(900);
  await theme('dark');
  await page.waitForTimeout(300);
  const chips = await page.$$eval('.attach-chip', (els) => els.map((e) => e.innerText.split('\n')[0]));
  console.log(`chips: ${chips.join(' | ')}`);
  if (chips.length !== 2) problems++;
  fit('chat-attachments-zh-CN-dark');
  await page.screenshot({ path: `${out}/chat-attachments-zh-CN-dark.png` });

  // Sent: the message keeps the picture (one copy) and the file's name and size, and the composer is empty again.
  await page.fill('#chat-in', '这两份文件说明了什么？');
  await page.press('#chat-in', 'Enter');
  for (let i = 0; i < 80 && (await page.evaluate(async () => (await import('./js/store.js')).S.chat.busy)); i++) await page.waitForTimeout(250);
  await page.waitForTimeout(400);
  const kept = await page.$$eval('.msg.user .msg-attach .attach-file, .msg.user .msg-attach .msg-attach-img', (els) => els.length);
  console.log(`kept in the message: ${kept}`);
  if (kept !== 2) problems++;
  if (await page.$('.attach-chip')) { problems++; console.log('the composer kept a copy of a sent file'); }
  await theme('dark');
  fit('chat-attachments-message-zh-CN-dark');
  await page.screenshot({ path: `${out}/chat-attachments-message-zh-CN-dark.png` });

  // A file this stage does not send: the composer says why, and the other two stay attached.
  await page.setInputFiles('#chat-file', path.join(files, 'scan.pdf'));
  await page.waitForTimeout(600);
  const why = await page.$eval('.attach-error', (e) => e.innerText.trim()).catch(() => '');
  console.log(`refusal: ${why}`);
  if (!why.includes('scan.pdf')) problems++;
  await theme('dark');
  fit('chat-attachments-unsupported-zh-CN-dark');
  await page.screenshot({ path: `${out}/chat-attachments-unsupported-zh-CN-dark.png` });
  console.log(problems ? `${problems} check(s) did not hold` : 'ok');
} finally {
  const errors = logs.filter((l) => l.includes('pageerror'));
  if (errors.length) console.log(errors.join('\n'));
  await app.close();
}
console.log(`${out}/chat-attachments-zh-CN-dark.png`);
