// Every dialog is bounded by the window and keeps its footer buttons on screen (issue #23: at 200% Windows display
// scaling the "continue download" confirm was taller than the window and its title and buttons landed outside it).
// This checks the CSS invariants only: no webview, no launch, no build.
// Run: node --test tools/test-dialog-bounds.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const read = (p) => readFileSync(path.join(ui, p), 'utf8');
const VENDOR_MOCKUP = 'vendor/mockup.css';
/** `ui/vendor/mockup.css` is not in the tree: build.rs copies it from `design/mockups/app.css` and `ui/vendor/` is
git-ignored, so on a clean checkout (and in CI) only the source exists. Reading the source, which the staging
copies byte for byte, is what makes this test run without a build and without a stale staged copy. */
const stage = (p) => (p === VENDOR_MOCKUP ? readFileSync(path.join(here, '..', '..', '..', 'design', 'mockups', 'app.css'), 'utf8') : read(p));

/** The rule blocks of a stylesheet, shallowest first: [{ context, selector, decls: Map }]. Comments are dropped; an at-rule
 *  is the context of the blocks inside it, so a `@media`-only rule is still seen and can be told apart. */
function rules(css) {
  const out = [];
  const open = [];
  let buf = '';
  for (const ch of css.replace(/\/\*[\s\S]*?\*\//g, '')) {
    if (ch === '{') { open.push(buf.trim()); buf = ''; continue; }
    if (ch === '}') {
      const selector = open.pop();
      if (buf.trim() && !buf.includes('{')) {
        const decls = new Map();
        for (const part of buf.split(';')) {
          const i = part.indexOf(':');
          if (i > 0) decls.set(part.slice(0, i).trim(), part.slice(i + 1).trim());
        }
        out.push({ context: open.join(' || '), selector, decls });
      }
      buf = '';
      continue;
    }
    buf += ch;
  }
  return out;
}

/** Selectors that apply to every dialog (no id, no class in the compound: `dialog`, `dialog:modal`, `dialog[open]`). */
const isBaseDialog = (s) => s.split(',').map((x) => x.trim()).some((x) => /^dialog(:[a-z-]+|\[[^\]]+\])*$/.test(x));
const dialogRules = (file) => rules(stage(file)).filter((r) => r.selector.split(',').some((s) => /(^|\s)dialog\b/.test(s)));

test('desktop.css bounds the height of every dialog, from the window it is in', () => {
  const bounded = dialogRules('css/desktop.css').filter((r) => isBaseDialog(r.selector) && r.decls.has('max-height') && !r.context);
  assert.ok(bounded.length, 'no unconditioned `dialog { max-height: … }` in css/desktop.css: a tall dialog can grow past the window');
  for (const r of bounded) {
    assert.match(r.decls.get('max-height'), /100vh/, `dialog max-height is ${r.decls.get('max-height')}, it must follow the window height`);
  }
});

test('no later rule unbounds a dialog: nothing sets max-height none, 100% or a bigger viewport share', () => {
  const bad = [];
  for (const file of [VENDOR_MOCKUP, 'css/desktop.css']) {
    for (const r of dialogRules(file)) {
      const max = r.decls.get('max-height');
      // #onb is a deliberate full-window modal: it is allowed to be exactly the window, not taller
      const onb = r.selector.includes('.onb') || r.selector.includes('#onb');
      if (max != null && (/none|initial|unset|revert/i.test(max) || (!onb && /^\d+vh$/.test(max) && parseFloat(max) > 100))) bad.push(`${file} ${r.selector} { max-height: ${max} }`);
      if (/visible/.test(r.decls.get('overflow') || '') && isBaseDialog(r.selector) && !onb) bad.push(`${file} ${r.selector} { overflow: visible }`);
    }
  }
  assert.deepEqual(bad, [], 'a dialog may not be unbounded again');
});

test('the footer of a dialog stays at the bottom edge while the body scrolls', () => {
  const foot = dialogRules('css/desktop.css').filter((r) => /dialog\s+\.foot/.test(r.selector));
  assert.ok(foot.length, 'no `dialog .foot` rule in css/desktop.css: the buttons scroll out of the window with the body');
  const sticky = foot.find((r) => r.decls.get('position') === 'sticky');
  assert.ok(sticky, 'the dialog footer is not sticky, so it leaves the window when the body is tall');
  assert.match(sticky.decls.get('inset-block-end') || '', /^0\b/, 'a sticky footer needs inset-block-end: 0 to sit on the bottom edge');
  assert.match(sticky.decls.get('background') || '', /var\(--color-/, 'a sticky footer needs the dialog background, or the body shows through it');
});

test('a dialog body wraps long paths and URLs instead of widening the dialog', () => {
  const body = dialogRules('css/desktop.css').filter((r) => /dialog\s+(\.in|#dlg-\w+\s+\.\w+)/.test(r.selector));
  const wraps = body.some((r) => r.decls.get('overflow-wrap') === 'anywhere' || r.decls.get('word-break') === 'break-all');
  assert.ok(wraps, 'no dialog body sets overflow-wrap: anywhere: a path or a URL pushes the dialog wider than the window');
  // the same for a size/value row, which is a two-column grid: a bare 1fr can be wider than its column
  const kv = dialogRules('css/desktop.css').find((r) => /dialog\s+\.in\s+\.kv$/.test(r.selector));
  if (kv) assert.match(kv.decls.get('grid-template-columns') || '', /minmax\(0,\s*1fr\)/, 'a dialog .kv column must be minmax(0, 1fr), not 1fr');
});

test('every dialog in index.html is either the full-window onboarding one or covered by the base rule', () => {
  const html = read('index.html');
  const ids = [...html.matchAll(/<dialog\b[^>]*\bid="([^"]+)"[^>]*>/g)].map((m) => ({ id: m[1], tag: m[0] }));
  assert.ok(ids.length >= 5, `only ${ids.length} dialogs found in ui/index.html, the markup moved and this test no longer sees it`);
  const onboarding = ids.filter((d) => /class="[^"]*\bonb\b/.test(d.tag)).map((d) => d.id);
  assert.deepEqual(onboarding, ['onb'], 'the onboarding dialog is the one dialog with its own full-window rule');
  // a rule aimed at one dialog id may tighten the bound, never lift it
  const lifted = dialogRules('css/desktop.css').filter((r) => ids.some((d) => r.selector.includes(`#${d.id}`)) && /(none|initial|unset|revert)/i.test(r.decls.get('max-height') || ''));
  assert.deepEqual(lifted.map((r) => r.selector), [], 'no dialog id may be given an unbounded height');
});
