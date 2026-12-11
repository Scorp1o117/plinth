// Evidence for 0.1.8 P0-D (first-run network detection, per-source diagnostics, manual priority): the Settings › Network
// check, its suggested order, the applied result, the all-offline manual paths and the first-run line, at 1600 and at a
// narrow window, Chinese and English, against the demo backend.
//
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/shoot-netdiag-018.mjs [outDir]
//
// Every picture is fixture data: the demo backend answers `network_diagnose` with the reachability profiles of
// docs/network-audit-china-no-vpn.md (PLINTH_MOCK_NET=blocked_github | modelscope | offline | ok) and no request leaves the
// machine. The recommendation shown is the real rule (`plinth_runtime::netdiag::recommend`), the order it writes is the
// real setting of a throwaway profile, and every PASS below is read back from the rendered page.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '..', '..', '..', 'docs', 'evidence', 'network-ux-018');
mkdirSync(out, { recursive: true });

const results = [];
const check = (label, ok, detail = '') => {
  results.push({ label, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}${detail ? `  -- ${detail}` : ''}`);
};

let port = 9401;
/**
 * One throwaway profile (its own settings.json, so the language is the stored setting the whole app starts in), one demo
 * reachability profile, one interface language.
 */
async function run(name, { net = 'blocked_github', lang = 'zh-CN' } = {}) {
  const data = mkdtempSync(path.join(os.tmpdir(), 'plinth-net-'));
  writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ ui_language: lang }));
  const app = await launch({ port: port++, data, env: { PLINTH_MOCK_NET: net } });
  const { page, logs } = app;
  // WebView2 can reload once while it settles; a shot is not worth failing on that, so evaluate is retried.
  const ev = async (fn, arg) => {
    try { return await page.evaluate(fn, arg); } catch (e) {
      if (!/Execution context is destroyed/.test(e.message)) throw e;
      await page.waitForTimeout(1500);
      return page.evaluate(fn, arg);
    }
  };
  const close = async (keep = false) => {
    await app.close(keep);
    if (!keep) try { rmSync(data, { recursive: true, force: true }); } catch { /* ignore */ }
  };
  return { name, page, logs, ev, close };
}

const settings = async (page, ev) => {
  await page.click('#onb [data-action="onb-skip"]').catch(() => {});
  await page.waitForTimeout(400);
  await ev(() => { location.hash = '#/settings'; });
  await page.waitForTimeout(900);
  await ev(() => document.getElementById('h-netdiag')?.scrollIntoView({ block: 'start' }));
  await page.waitForTimeout(300);
};

const runCheck = async (page, ev) => {
  await ev(() => document.querySelector('[data-action="netdiag-run"]')?.click());
  await page.waitForTimeout(2400);
};

const shot = async (page, selector, file) => {
  await page.locator(selector).screenshot({ path: path.join(out, file) });
};

// ---- A: the China profile in Chinese: per-source rows, the mirror/update advice, and the manual fields beside them.
{
  const a = await run('settings-zh');
  const { page, ev } = a;
  try {
    // Tall enough to hold the check card in one picture: the page scrolls inside #main, so an element taller than the
    // window cannot be captured by scrolling the element alone.
    await page.setViewportSize({ width: 1600, height: 1600 });
    await page.waitForTimeout(2400);
    await settings(page, ev);
    await runCheck(page, ev);
    const rows = await ev(() => [...document.querySelectorAll('#sec-netdiag .items li')].map((li) => ({
      name: li.dataset.source,
      state: li.dataset.state,
      url: li.querySelector('.mono[title]')?.getAttribute('title') || '',
    })));
    // Rows are named by host, and github.com appears twice (engine release page, update manifest): the checks find a row
    // by its address, the way the person reads it.
    const state = (url) => rows.filter((r) => r.url === url).map((r) => r.state).join(',');
    check('the check lists the model, engine and update sources', rows.length >= 7, `${rows.length} rows`);
    check('hf-mirror answers and huggingface.co does not', state('https://hf-mirror.com') === 'ok' && state('https://huggingface.co') === 'blocked', JSON.stringify(rows));
    check('the GitHub mirror answers while api.github.com and github.com do not',
      state('https://gh-proxy.com') === 'ok' && state('https://api.github.com') === 'blocked' && state('https://github.com/Scorp1o117/plinth/releases/latest') === 'blocked', JSON.stringify(rows));
    check('both update manifests are shown as unreachable',
      state('https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json') === 'blocked' && state('https://plinth.sc117.org/updates/latest.json') === 'blocked', JSON.stringify(rows));
    const summary = await ev(() => document.getElementById('netdiag-summary')?.innerText || '');
    check('the summary names the mirror and the manual update', /镜像/.test(summary) && /手动更新/.test(summary), summary.replace(/\n/g, ' | '));
    const next = await ev(() => document.getElementById('netdiag-next')?.innerText || '');
    check('the manual way offered is the hand update', /手动更新 Plinth/.test(next), next.replace(/\n/g, ' | '));
    await shot(page, '#sec-netdiag', '01-netdiag-1600-zh-CN.png');

    // The manual override next to it: order, both base lists, the GitHub mirror list, and where the order came from.
    const fields = await ev(() => ({
      mirrors: document.getElementById('s-mirrors')?.value || '',
      order: !!document.querySelector('input[name=source_order]'),
      source: document.getElementById('net-source-line')?.innerText || '',
    }));
    check('the GitHub mirror list is editable here (manual priority)', fields.mirrors.includes('gh-proxy.com'), fields.mirrors);
    check('the order radios and the order source line are on the page', fields.order && /默认/.test(fields.source), fields.source);
    await ev(() => document.getElementById('net-manual')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);
    await shot(page, '#net-manual', '02-manual-1600-zh-CN.png');

    // Narrow: both cards have to fit, with no sideways scroll.
    await page.setViewportSize({ width: 1024, height: 1600 });
    await page.waitForTimeout(700);
    await ev(() => document.getElementById('h-netdiag')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);
    const fit = await ev(() => {
      const card = document.querySelector('#sec-netdiag');
      return { overflow: document.documentElement.scrollWidth - window.innerWidth, card: Math.round(card.getBoundingClientRect().width), win: window.innerWidth };
    });
    check('at 1024 there is no sideways scroll', fit.overflow <= 0, JSON.stringify(fit));
    await shot(page, '#sec-netdiag', '07-netdiag-1024-zh-CN.png');
    const bad = a.logs.filter((l) => /pageerror|\[error\]/i.test(l));
    check('no page error on the Chinese run', !bad.length, bad.join(' | '));
  } finally {
    await a.close();
  }
}

// ---- B: a profile where Hugging Face direct is gone and ModelScope answers: the check suggests an order, and using it
// writes the real setting (and says where the order came from). A later hand edit wins again.
{
  const b = await run('settings-zh-suggested', { net: 'modelscope' });
  const { page, ev } = b;
  try {
    await page.setViewportSize({ width: 1600, height: 1600 });
    await page.waitForTimeout(2400);
    await settings(page, ev);
    await runCheck(page, ev);
    const sug = await ev(() => document.getElementById('netdiag-suggest')?.innerText || '');
    check('with Hugging Face unreachable the check suggests another order', /建议的来源顺序/.test(sug) && /ModelScope 优先/.test(sug), sug.replace(/\n/g, ' | '));
    check('the suggestion says it changes nothing until clicked', /只有你点/.test(sug), '');
    await shot(page, '#sec-netdiag', '03-netdiag-1600-zh-CN-suggested.png');

    await ev(() => document.querySelector('[data-action="netdiag-apply"]')?.click());
    await page.waitForTimeout(1800);
    const after = await ev(() => ({
      order: [...document.querySelectorAll('input[name=source_order]')].find((r) => r.checked)?.value,
      source: document.getElementById('net-source-line')?.innerText || '',
    }));
    check('applying the suggestion saves modelscope_first', after.order === 'modelscope_first', JSON.stringify(after));
    check('the applied order is recorded as the confirmed choice', /网络诊断建议/.test(after.source), after.source);
    const afterSug = await ev(() => !!document.getElementById('netdiag-suggest'));
    const afterNow = await ev(() => document.getElementById('netdiag-order-now')?.innerText || '');
    check('the suggestion block is gone once it is the order', !afterSug && /不需要改动/.test(afterNow), afterNow);
    await shot(page, '#sec-netdiag', '04-netdiag-1600-zh-CN-applied.png');

    // Manual priority: typing the mirror list is the person's own order again, and the page says so.
    await ev(() => {
      const box = document.getElementById('s-mirrors');
      box.value = 'https://gh-proxy.com\nhttps://mirror.example';
      box.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await page.waitForTimeout(1200);
    const manual = await ev(() => ({
      source: document.getElementById('net-source-line')?.innerText || '',
      mirrors: document.getElementById('s-mirrors')?.value || '',
    }));
    check("a hand-edited mirror list is recorded as the person's own choice", /手动设置/.test(manual.source) && manual.mirrors.includes('mirror.example'), JSON.stringify(manual));
    const bad = b.logs.filter((l) => /pageerror|\[error\]/i.test(l));
    check('no page error on the suggestion run', !bad.length, bad.join(' | '));
  } finally {
    await b.close();
  }
}

// ---- C: nothing answers: the manual paths (import a file, copy a link, install an engine, update by hand) are on screen.
{
  const c = await run('settings-zh-offline', { net: 'offline' });
  const { page, ev } = c;
  try {
    await page.setViewportSize({ width: 1600, height: 1600 });
    await page.waitForTimeout(2400);
    await settings(page, ev);
    await runCheck(page, ev);
    const next = await ev(() => document.getElementById('netdiag-next')?.innerText || '');
    const buttons = await ev(() => [...document.querySelectorAll('#netdiag-next [data-next]')].map((x) => x.dataset.next));
    check('all sources down offers every manual way, not a dead end', ['import_model', 'copy_link', 'engine_import', 'manual_update'].every((x) => buttons.includes(x)), JSON.stringify(buttons));
    check('the all-offline summary says the ways below need no network', /不需要网络/.test(await ev(() => document.getElementById('netdiag-summary')?.innerText || '')), next.replace(/\n/g, ' | '));
    await shot(page, '#sec-netdiag', '05-netdiag-1600-zh-CN-offline.png');
  } finally {
    await c.close();
  }
}

// ---- D: English at 1600 and narrow.
{
  const d = await run('settings-en', { lang: 'en' });
  const { page, ev } = d;
  try {
    await page.setViewportSize({ width: 1600, height: 1600 });
    await page.waitForTimeout(2400);
    await settings(page, ev);
    await runCheck(page, ev);
    const text = await ev(() => document.getElementById('sec-netdiag')?.innerText || '');
    check('the English page words the states and hints in English', /Network check/.test(text) && /No answer/.test(text) && /Run the check/.test(text), text.split('\n').slice(0, 6).join(' | '));
    await shot(page, '#sec-netdiag', '06-netdiag-1600-en.png');
    await page.setViewportSize({ width: 1024, height: 1600 });
    await page.waitForTimeout(700);
    await ev(() => document.getElementById('h-netdiag')?.scrollIntoView({ block: 'start' }));
    await page.waitForTimeout(300);
    const overflow = await ev(() => document.documentElement.scrollWidth - window.innerWidth);
    check('at 1024 in English there is no sideways scroll', overflow <= 0, String(overflow));
    await shot(page, '#sec-netdiag', '08-netdiag-1024-en.png');
  } finally {
    await d.close();
  }
}

// ---- E/F: the first-run line on the welcome page, Chinese and English (the check runs beside the wizard).
for (const [lang, file] of [['zh-CN', '09-first-run-1600-zh-CN.png'], ['en', '10-first-run-1600-en.png']]) {
  const f = await run(`first-run-${lang}`, { net: 'modelscope', lang });
  const { page, ev } = f;
  try {
    await page.setViewportSize({ width: 1600, height: 1000 });
    await page.waitForTimeout(3200);
    const line = await ev(() => document.getElementById('onb-net')?.innerText || '');
    const want = lang === 'en' ? /First-start network check/ : /第一次启动的网络检测/;
    check(`the welcome page shows the first-run check (${lang})`, want.test(line), line.replace(/\n/g, ' | '));
    const btn = await ev(() => !!document.querySelector('#onb [data-action="onb-net-use"]'));
    check(`the first-run line offers the suggested order (${lang})`, btn, String(btn));
    await shot(page, '#onb', file);
  } finally {
    await f.close();
  }
}

const failed = results.filter((r) => !r.ok);
writeFileSync(path.join(out, 'proof-netdiag-018.txt'), results.map((r) => `${r.ok ? 'PASS' : 'FAIL'}  ${r.label}${r.detail ? `  -- ${r.detail}` : ''}`).join('\n') + `\n\n${results.length - failed.length}/${results.length} passed\n`);
console.log(`\n${results.length - failed.length}/${results.length} passed; pictures and this log are in ${out}`);
process.exit(failed.length ? 1 : 0);
