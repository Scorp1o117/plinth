// Issue #70: a progress tick must move the bar in place, not rebuild the screen. Rebuilding the page (innerHTML swap)
// restarted every CSS animation on the screen on each poll. This pins the in-place patcher: the same element object the
// page already holds gets new `data-p` / `--p` / `aria-valuenow` and text, and a bar that is not on the page reports
// false so the caller redraws once. The `patchBar`/`patchText` bodies are read out of util.js and run against a fake
// element, the way the card-pack tests import a no-DOM module: util.js itself needs a window, so its two small
// functions (and the pure `progressParts` they are built on) are extracted here and driven directly.
// Run: node --test tools/test-progress-patch.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/util.js'), 'utf8');

/** The source of one exported function in util.js, from its `export function name` to its closing brace. */
function fnSource(name) {
  const start = source.indexOf(`export function ${name}`);
  assert.ok(start >= 0, `util.js exports ${name}`);
  const body = source.slice(start);
  const end = body.indexOf('\n}\r\n') >= 0 ? body.indexOf('\n}\r\n') : body.indexOf('\n}\n');
  assert.ok(end > 0, `${name} ends`);
  return body.slice(0, end + 4);
}

// `setVar` is a one-liner the patcher uses; give the extracted bodies the same helper the module has.
const setVarSrc = source.slice(source.indexOf('export const setVar'), source.indexOf(';', source.indexOf('export const setVar')) + 1);
const patched = [
  setVarSrc.replace('export const', 'const'),
  fnSource('progressParts'),
  fnSource('patchBar'),
  fnSource('patchText'),
].join('\n');
const { progressParts, patchBar, patchText } = await import('data:text/javascript;base64,' + Buffer.from(patched).toString('base64'));

/** A fake progress-bar element: just the surface `patchBar` touches, recording every write. */
function fakeBar() {
  const el = {
    dataset: { p: '0.000' },
    attrs: { 'aria-valuenow': '0' },
    vars: {},
    style: { setProperty(k, v) { el.vars[k] = String(v); } },
    setAttribute(k, v) { el.attrs[k] = String(v); },
    textContent: '',
  };
  return el;
}

test('progressParts rounds like the markup does', () => {
  assert.deepEqual(progressParts(0), { p: 0, data: '0.000', now: '0' });
  assert.deepEqual(progressParts(0.5), { p: 0.5, data: '0.500', now: '50' });
  assert.deepEqual(progressParts(0.1234), { p: 0.1234, data: '0.123', now: '12' });
  assert.deepEqual(progressParts(2), { p: 1, data: '1.000', now: '100' }, 'clamped above 1');
  assert.deepEqual(progressParts(-1), { p: 0, data: '0.000', now: '0' }, 'clamped below 0');
  assert.deepEqual(progressParts(undefined), { p: 0, data: '0.000', now: '0' });
  assert.deepEqual(progressParts('0.25'), { p: 0.25, data: '0.250', now: '25' });
});

test('patchBar moves the same element in place: data-p, --p and aria-valuenow, no replacement', () => {
  const bar = fakeBar();
  const sameObject = bar;
  assert.equal(patchBar(bar, 0.25), true);
  assert.equal(bar, sameObject, 'the element object is untouched (not replaced)');
  assert.equal(bar.dataset.p, '0.250');
  assert.equal(bar.vars['--p'], '0.250');
  assert.equal(bar.attrs['aria-valuenow'], '25');
  // a later tick moves the very same element again
  assert.equal(patchBar(bar, 0.75), true);
  assert.equal(bar, sameObject);
  assert.equal(bar.dataset.p, '0.750');
  assert.equal(bar.vars['--p'], '0.750');
  assert.equal(bar.attrs['aria-valuenow'], '75');
});

test('patchBar reports false when the bar is not on the page, so the caller redraws once', () => {
  assert.equal(patchBar(null, 0.5), false);
  assert.equal(patchBar(undefined, 0.5), false);
});

test('patchText writes only when the text changed', () => {
  const el = { textContent: 'old' };
  patchText(el, 'old');
  assert.equal(el.textContent, 'old');
  patchText(el, 'new');
  assert.equal(el.textContent, 'new');
  patchText(null, 'new'); // no crash on a missing element
});

test('the screens patch in place on a tick instead of rebuilding (issue #70)', () => {
  // The prepare screen: a running tick patches, a shape change redraws.
  const prepare = readFileSync(path.join(ui, 'js/screens/prepare.js'), 'utf8');
  assert.match(prepare, /export function patchRun/, 'prepare exports the in-place patcher');
  assert.match(prepare, /patchRun\(el\(\), run, S\.planRead\)/, 'a run tick tries the patch first');
  assert.match(prepare, /id="prep-dl-bar"/, 'the download bar has a stable id to patch');
  assert.match(prepare, /id="prep-cv-bar"/, 'the conversion bar has a stable id to patch');
  assert.match(prepare, /id="prep-read-bar"/, 'the plan-read bar has a stable id to patch');

  // The engines page install list: a tick patches its row's bar and message.
  const engines = readFileSync(path.join(ui, 'js/screens/engines.js'), 'utf8');
  assert.match(engines, /eng-bar-\$\{e\.id\}/, 'each install row bar is addressable');
  assert.match(engines, /patchBar\(bar, et\.pct\)/, 'an install tick patches in place');

  // The guide leaves progress rendering to the original page.
  const onboarding = readFileSync(path.join(ui, 'js/onboarding.js'), 'utf8');
  assert.doesNotMatch(onboarding, /runBlock\(|patchRun\(/, 'the guide uses the actual download page without duplicating its progress UI');

  // Settings: the update download bar and the engine-updates card patch in place.
  const settings = readFileSync(path.join(ui, 'js/screens/settings.js'), 'utf8');
  assert.match(settings, /upd-dl-bar/, 'the update bar is addressable');
  assert.match(settings, /patchBar\(bar, S\.update\.pct\)/, 'an update tick patches in place');
  const engupd = readFileSync(path.join(ui, 'js/engupd.js'), 'utf8');
  assert.match(engupd, /engupd-bar/, 'the engine-update bar is addressable');
  assert.match(engupd, /patchBar\(bar, p\.pct\)/, 'an engine-update tick patches in place');

  // Benchmarks (hub panel, workspace and monitor reuse it) and the MTP notice patch in place.
  const hub = readFileSync(path.join(ui, 'js/hub.js'), 'utf8');
  assert.match(hub, /export function patchBench/, 'hub exports the bench patcher');
  const monitor = readFileSync(path.join(ui, 'js/screens/monitor.js'), 'utf8');
  assert.match(monitor, /M\.tab === 'bench' \? 'mon-bench-full' : 'mon-bench'/, 'the monitor chooses the visible benchmark surface');
  assert.match(monitor, /patchBench\(document, id\)/, 'the monitor patches its bench bar in place');
  assert.match(monitor, /benchPanel\('mon-bench', true\)/, 'the overview keeps its compact benchmark copy');
  assert.match(monitor, /benchPanel\('mon-bench-full'\)/, 'the benchmark tab uses a distinct id prefix');
  const models = readFileSync(path.join(ui, 'js/screens/models.js'), 'utf8');
  assert.match(models, /patchBar\(bar, M\.mtpTask\.pct\)/, 'an MTP tick patches in place');
});
