// Issue #239: the chat composer sends pictures and text files. This proof drives the built app (mock backend) through
// the three ways a file gets in — the attach button's picker, a drop, a pasted picture — and through what happens after:
// a chip is removed, a file this stage refuses is explained in place, and a sent message keeps its picture and its file
// while the composer lets go of them.
//   node tools/proof-chat-attachments.mjs
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const files = path.join(WORK, 'tmp', 'chat-attachments-proof');
mkdirSync(files, { recursive: true });
// A 1x1 PNG: the smallest real picture, so the page's own FileReader builds the data URL it would send.
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==', 'base64');
writeFileSync(path.join(files, 'shot.png'), PNG);
writeFileSync(path.join(files, 'main.rs'), 'fn main() {}\n');
writeFileSync(path.join(files, 'scan.pdf'), '%PDF-1.4\n');

const app = await launch({ port: 9299 });
const { page, logs } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const state = () => page.evaluate(async () => (await import('./js/store.js')).S.instance.state);
const busy = () => page.evaluate(async () => (await import('./js/store.js')).S.chat.busy);
let problems = 0;
const check = (ok, what) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`); if (!ok) problems++; };

try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(2500);
  // The sentences are checked in Chinese, so the language is set rather than inherited from the machine.
  await page.evaluate(async () => { const m = await import('./js/main.js'); await m.changeLanguage('zh-CN'); });
  await page.waitForTimeout(400);
  if (await page.$('#onb [data-action="onb-skip"]')) { await click('#onb [data-action="onb-skip"]'); await page.waitForTimeout(400); }
  // A running model is what the composer needs; the demo one is started the way the Studio page starts it.
  await go('models/find');
  await page.fill('#q', 'Qwen2.5-0.5B');
  await click('[data-action="models-search"]');
  await page.waitForSelector('[data-action="model-use"]:not([aria-disabled="true"])', { timeout: 20000 });
  await click('[data-action="model-use"] >> nth=0');
  await page.waitForTimeout(600);
  await go('prepare');
  await page.waitForTimeout(500);
  const run = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
  if (run) await run.click();
  for (let i = 0; i < 120 && (await state()) !== 'running'; i++) await page.waitForTimeout(500);
  check((await state()) === 'running', 'the demo model runs');

  await go('chat');
  await page.waitForTimeout(1500); // the capability answer: the composer must know this model can see

  // 1. the attach button opens the picker, and the picture and the text file become chips
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), click('[data-action="chat-attach"]')]);
  await chooser.setFiles([path.join(files, 'shot.png'), path.join(files, 'main.rs')]);
  await page.waitForTimeout(800);
  check((await page.$$('.attach-chip')).length === 2, 'the picker attaches a picture and a text file');
  check((await page.$eval('.attach-chip .attach-thumb', (e) => e.getAttribute('src')).catch(() => '')).startsWith('data:image/png;base64,'), 'the picture chip draws the file it will send');
  check((await page.$eval('.attach-chip:nth-child(2)', (e) => e.innerText)).includes('main.rs'), 'the text chip names the file');

  // 2. the remove button drops one of them
  await click('.attach-chip:nth-child(2) .attach-remove');
  await page.waitForTimeout(300);
  check((await page.$$('.attach-chip')).length === 1, 'the remove button takes one chip away');

  // 3. a drop on the card attaches (the page sees the files because the window does not swallow the drop)
  const dt = await page.evaluateHandle(() => {
    const d = new DataTransfer();
    d.items.add(new File(['# dropped\n'], 'dropped.md', { type: 'text/markdown' }));
    return d;
  });
  await page.dispatchEvent('.chat-card', 'dragover', { dataTransfer: dt });
  await page.dispatchEvent('.chat-card', 'drop', { dataTransfer: dt });
  await page.waitForTimeout(600);
  const names = await page.$$eval('.attach-chip .attach-name', (els) => els.map((e) => e.textContent));
  check(names.includes('dropped.md'), `a dropped file becomes a chip (chips: ${names.join(', ')})`);

  // 4. a pasted picture attaches
  await page.evaluate(() => {
    const d = new DataTransfer();
    const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg=='), (c) => c.charCodeAt(0));
    d.items.add(new File([bytes], 'pasted.png', { type: 'image/png' }));
    document.dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true }));
  });
  await page.waitForTimeout(600);
  check((await page.$$eval('.attach-chip .attach-name', (els) => els.map((e) => e.textContent))).includes('pasted.png'), 'a pasted picture becomes a chip');

  // 5. a PDF is refused in place, and the chips that are fine stay
  await page.setInputFiles('#chat-file', path.join(files, 'scan.pdf'));
  await page.waitForTimeout(500);
  const why = await page.$eval('.attach-error', (e) => e.innerText.trim()).catch(() => '');
  check(why.includes('scan.pdf'), 'a PDF is refused with its name in the sentence');
  check((await page.$$('.attach-chip')).length === 3, 'the refused file took nothing away');

  // 6. sending keeps the attachments in the message and empties the composer
  await page.fill('#chat-in', '看看这些文件');
  await page.press('#chat-in', 'Enter');
  for (let i = 0; i < 80 && (await busy()); i++) await page.waitForTimeout(250);
  await page.waitForTimeout(500);
  const inMessage = await page.$$eval('.msg.user .msg-attach .msg-attach-img, .msg.user .msg-attach .attach-file', (els) => els.length);
  check(inMessage === 3, 'the sent message shows the pictures and the file');
  check((await page.$$('.attach-chip')).length === 0, 'the composer holds no second copy after sending');
  // the picture the message draws is the same data URL it sends: one copy, not a thumbnail next to the bytes
  const once = await page.evaluate(async () => {
    const m = (await import('./js/store.js')).S.chat.messages[0];
    const urls = m.attachments.filter((a) => a.kind === 'image').map((a) => a.url);
    const shown = [...document.querySelectorAll('.msg.user .msg-attach-img')].map((e) => e.getAttribute('src'));
    return { urls: urls.length, shown: shown.length, same: shown.length === urls.length && shown.every((s, i) => s === urls[i]) };
  });
  check(once.urls === 2 && once.same, 'the message draws the picture from the same data URL it sends (no second copy)');

  // 8. clearing the conversation throws the files away with it
  await click('[data-action="chat-clear"]');
  await page.waitForTimeout(500);
  check((await page.evaluate(async () => (await import('./js/store.js')).S.chat.messages.length)) === 0, 'clear empties the conversation');
  check((await page.evaluate(async () => ((await import('./js/store.js')).S.chat.attachments || []).length)) === 0, 'clear leaves no staged file');

  // 8. a text-only model refuses a picture with the sentence that says what to do, and says why before that
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.setSettings({ mock_vision: false }); });
  // the capability is asked once per running model, so the page is reloaded for the new answer
  await page.reload();
  await page.waitForTimeout(3000);
  await go('chat');
  await page.waitForTimeout(1200);
  const hint = await page.$eval('.attach-hint', (e) => e.innerText.trim()).catch(() => '');
  check(hint.includes('看图模型'), `a text-only model says so above the composer (${hint})`);
  await page.setInputFiles('#chat-file', path.join(files, 'shot.png'));
  await page.waitForTimeout(500);
  const noEyes = await page.$eval('.attach-error', (e) => e.innerText.trim()).catch(() => '');
  check(noEyes.includes('看图模型'), `the picture is refused with the way out (${noEyes})`);
  check((await page.$$('.attach-chip')).length === 0, 'nothing was attached to a model that cannot see');


  const errors = logs.filter((l) => l.includes('pageerror'));
  check(errors.length === 0, `no page errors${errors.length ? `: ${errors[0]}` : ''}`);
} finally {
  await app.close();
}
console.log(problems ? `${problems} check(s) failed` : 'all checks passed');
process.exitCode = problems ? 1 : 0;
