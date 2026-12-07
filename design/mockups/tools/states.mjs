// Behaviour assertions for the mockup, run in a real browser. Usage: node tools/states.mjs
import { chromium } from 'playwright-core';
import { existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const file = pathToFileURL(join(base, 'index.html')).href;
const exe = process.env.DD_BROWSER_PATH || ['C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Microsoft/Edge/Application/msedge.exe'].find(existsSync);
const browser = await chromium.launch({ executablePath: exe, headless: true });
let pass = 0, fail = 0;
const ok = (c, m) => { if (c) pass++; else { fail++; console.log('FAIL', m); } };
const open = async (hash = 'studio', q = '?still', ctxOpts = {}) => {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, ...ctxOpts });
  await ctx.grantPermissions(['clipboard-read', 'clipboard-write']).catch(() => {});
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  await page.goto(`${file}${q}#/${hash}`); await page.waitForTimeout(250);
  return { page, ctx, errors };
};
const txt = (page, s) => page.locator(s).first().innerText();

// 1. start / stop state machine and single instance
{
  const { page, ctx, errors } = await open('studio', '?state=stopped');
  ok((await page.getAttribute('#slab', 'data-state')) === 'stopped', 'slab starts stopped');
  await page.click('#slab-main', { force: true });
  ok((await page.getAttribute('#slab', 'data-state')) === 'starting', 'click start -> starting');
  ok(await page.isDisabled('#slab-main'), 'primary disabled while starting');
  await page.waitForTimeout(1700);
  ok((await page.getAttribute('#slab', 'data-state')) === 'running', 'starting -> running');
  ok((await txt(page, '#status-text')).includes('运行中'), 'status pill shows running');
  await page.click('#slab-main', { force: true });
  ok((await page.getAttribute('#slab', 'data-state')) === 'stopping', 'click stop -> stopping');
  await page.waitForTimeout(1300);
  ok((await page.getAttribute('#slab', 'data-state')) === 'stopped', 'stopping -> stopped');
  // test API only while running
  await page.click('#slab-test', { force: true });
  ok(await page.locator('#slab-test').evaluate((e) => e.classList.contains('shake')), 'test API while stopped shakes');
  // basalt blocked during conversion
  await page.click('[data-eng=basalt][data-action=select-engine]');
  ok((await txt(page, '#slab-title')).includes('转换'), 'basalt headline mentions conversion');
  await page.click('#slab-main', { force: true });
  ok((await page.getAttribute('#slab', 'data-state')) === 'stopped', 'basalt does not start while converting');
  // polystrata hardware incompatible
  await page.click('[data-eng=polystrata][data-action=select-engine]');
  ok((await txt(page, '#alerts')).includes('硬件不兼容'), 'polystrata raises hardware alert');
  // stale cache blocks start and rebuild completes
  await page.click('[data-eng=strata-gguf][data-action=select-engine]');
  ok((await txt(page, '#alerts')).includes('缓存过期'), 'stale alert present');
  await page.click('#slab-main', { force: true });
  await page.waitForTimeout(350);
  ok(page.url().endsWith('#/tuning'), 'blocked start jumps to the stale panel');
  ok((await txt(page, '#stale-panel')).includes('源权重已变更'), 'stale panel text');
  await page.click('[data-action=rebuild]');
  ok((await txt(page, '#stale-panel')).includes('正在重建'), 'rebuild starts');
  await page.evaluate(() => { S.rebuild = 96; });
  await page.waitForTimeout(2200);
  ok((await txt(page, '#stale-panel')).includes('缓存与源权重一致'), 'rebuild finishes -> fresh');
  await page.click('#btn-start'); await page.waitForTimeout(1800);
  ok((await page.getAttribute('#slab', 'data-state')) === 'running', 'fresh cache can start');
  ok(await page.locator('#lock-banner').isVisible(), 'lock banner shown while running');
  ok(await page.locator('#f-port').isDisabled(), 'fields disabled while running');
  ok(errors.length === 0, 'no console errors: ' + errors.join(' | '));
  await ctx.close();
}

// 2. copy feedback, theme cycle, accordion, dialog
{
  const { page, ctx, errors } = await open('studio');
  await page.click('[data-action=copy]');
  ok((await txt(page, '[data-action=copy].copied')).includes('已复制'), 'copy button shows 已复制');
  ok((await page.locator('.toast').count()) >= 1, 'copy toast');
  await page.waitForTimeout(1800);
  ok((await page.locator('[data-action=copy].copied').count()) === 0, 'copy state resets');
  await page.click('#btn-theme');
  ok((await page.getAttribute('html', 'data-theme')) === 'light', 'theme cycle -> light');
  await page.click('#btn-theme');
  ok((await page.getAttribute('html', 'data-theme')) === 'dark', 'theme cycle -> dark');
  await page.click('#btn-theme');
  ok((await page.getAttribute('html', 'data-theme')) === null, 'theme cycle -> system');
  await page.goto(`${file}?still#/prepare`); await page.waitForTimeout(200);
  await page.click('[data-action=acc]');
  ok((await page.getAttribute('[data-action=acc]', 'aria-expanded')) === 'true', 'accordion expands');
  ok(await page.locator('#adv-install.open').count() === 1, 'accordion body open');
  await page.goto(`${file}?still#/assets`); await page.waitForTimeout(200);
  await page.click('button[data-action=missing]');
  ok(await page.locator('#dlg-missing').evaluate((d) => d.open), 'dialog opens');
  await page.keyboard.press('Escape');
  ok(!(await page.locator('#dlg-missing').evaluate((d) => d.open)), 'dialog closes with Escape');
  ok(errors.length === 0, 'no console errors (2): ' + errors.join(' | '));
  await ctx.close();
}

// 3. parameters: recommend, dirty, save, invalid JSON, estimate, locked state
{
  const { page, ctx, errors } = await open('tuning', '?still&state=stopped');
  ok((await txt(page, '#param-state')).includes('已保存'), 'starts saved');
  await page.click('[data-action=apply-rec]');
  ok((await txt(page, '#param-state')).includes('未保存'), 'apply recommended -> unsaved');
  ok((await txt(page, '#argv')).includes('--kv int8'), 'preview contains --kv int8');
  await page.click('#btn-save');
  ok((await txt(page, '#param-state')).includes('已保存'), 'save -> saved');
  await page.fill('#f-ovr', '{ bad');
  await page.click('#btn-save');
  ok(await page.locator('#f-ovr').evaluate((e) => e.classList.contains('bad')), 'invalid JSON marks the field');
  await page.fill('#f-ovr', '{}');
  await page.fill('#f-ctx', '32768');
  await page.selectOption('#p-kv', 'f16');
  await page.fill('#p-reserve', '4096');
  ok((await txt(page, '#est-chip')).includes('紧张') || (await txt(page, '#est-chip')).includes('超出'), 'estimate chip warns with big reserve: ' + (await txt(page, '#est-chip')));
  await page.fill('#adv-search', 'rope');
  ok((await page.locator('#adv-pick option').count()) <= 1, 'advanced search filters');
  await page.fill('#adv-search', 'batch'); await page.click('[data-action=adv-add]');
  ok((await txt(page, '#argv')).includes('--batch-size'), 'added advanced param appears in preview');
  await page.click('[data-action=adv-del][data-i="0"]');
  ok(!(await txt(page, '#argv')).includes('rope-scaling'), 'removed advanced param leaves preview');
  await page.click('[data-action=tab][data-eng=llama]');
  ok(await page.locator('#f-ngl').isVisible(), 'llama shows GPU layers');
  await page.click('[data-action=tab][data-eng=strata-native]');
  ok(!(await page.locator('#f-ngl').isVisible()), 'strata hides GPU layers');
  ok(errors.length === 0, 'no console errors (3): ' + errors.join(' | '));
  await ctx.close();
}

// 3b. headings focused by script after navigation draw no ring; controls keep theirs
{
  const { page, ctx } = await open('studio');
  await page.keyboard.press('Tab');
  await page.evaluate(() => { location.hash = '#/prepare'; }); await page.waitForTimeout(300);
  const h = await page.evaluate(() => { const e = document.activeElement; const cs = getComputedStyle(e); return { id: e.id, outline: cs.outlineStyle }; });
  ok(h.id === 'h-prepare' && h.outline === 'none', 'focused page title has no outline (' + JSON.stringify(h) + ')');
  await page.evaluate(() => { location.hash = '#/logs'; }); await page.waitForTimeout(300);
  ok((await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle)) === 'none', 'logs title has no outline');
  await page.keyboard.press('Tab');
  ok((await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle)) === 'solid', 'a control reached with Tab keeps the ring');
  await ctx.close();
}

// 3c. brand mark: rail slab mark and studio emblem
{
  const { page, ctx } = await open('studio', '?state=stopped');
  ok((await page.locator('.rail .emblem-sm .p').count()) === 1 && (await page.locator('#slab .emblem .e1, #slab .emblem .e2').count()) === 2, 'new brand shapes present');
  ok((await page.locator('link[rel=icon][href$="favicon.svg"]').count()) === 1, 'favicon link present');
  const base0 = await page.evaluate(() => getComputedStyle(document.querySelector('#slab .emblem .e2')).fill);
  await page.click('#slab-main', { force: true });
  ok((await page.locator('#slab .emblem.bump').count()) === 1, 'emblem answers a state change');
  await page.waitForTimeout(1700);
  const base1 = await page.evaluate(() => getComputedStyle(document.querySelector('#slab .emblem .e2')).fill);
  ok(base0 !== base1, 'plinth base changes colour when running');
  await ctx.close();
}

// 4. prepare flow: failure with official source then success
{
  const { page, ctx, errors } = await open('prepare');
  await page.selectOption('#route', 'llama');
  await page.check('input[name=src][value=official]');
  await page.click('#btn-install');
  await page.waitForTimeout(2800);
  ok((await txt(page, '#install-status')).includes('下载失败'), 'official source fails with recovery text');
  ok((await page.locator('#stages .stage.fail[aria-current=step]').count()) === 1 && (await page.locator('#stages .stage.done').count()) === 1, 'failed stage is marked, earlier step done');
  await page.check('input[name=src][value=mirror]', { force: true });
  await page.click('#btn-install');
  await page.waitForTimeout(4300);
  ok((await txt(page, '#install-status')).includes('完成'), 'install completes on mirror');
  ok((await page.locator('#stages .stage.done').count()) === 4 && (await page.locator('#stages [aria-current=step]').count()) === 0, 'all four steps done at the end');
  await page.click('[data-action=mirror]');
  ok((await txt(page, '[data-job=dl]')).includes('huggingface.co'), 'mirror switches');
  await page.click('[data-job=dl] [data-action=dl-toggle]');
  ok((await txt(page, '[data-job=dl]')).includes('已暂停'), 'download pauses');
  await page.click('[data-job=dl] [data-action=dl-toggle]');
  ok((await txt(page, '[data-job=dl]')).includes('下载中'), 'download resumes');
  ok(errors.length === 0, 'no console errors (4): ' + errors.join(' | '));
  await ctx.close();
}

// 5. reduced motion keeps feedback but drops movement
{
  const { page, ctx } = await open('studio', '?still', { reducedMotion: 'reduce' });
  const r = await page.evaluate(() => { const s = getComputedStyle(document.documentElement); const b = getComputedStyle(document.querySelector('.btn')); return { scale: s.getPropertyValue('--motion-press-scale').trim(), shift: s.getPropertyValue('--motion-shift-md').trim(), shake: s.getPropertyValue('--motion-shake-shift').trim(), press: s.getPropertyValue('--motion-press-opacity').trim(), dur: b.transitionDuration }; });
  ok(r.scale === '1' && r.shift === '0px' && r.shake === '0px', 'reduced motion zeroes movement tokens ' + JSON.stringify(r));
  ok(r.press === '0.7' && r.dur !== '0s', 'reduced motion keeps opacity feedback and transitions ' + JSON.stringify(r));
  await ctx.close();
}
await browser.close();
console.log(`states: ${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);



