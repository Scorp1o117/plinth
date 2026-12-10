// Issue #88: while an engine installs, a progress tick must neither remount the engine rows nor move them.
// #70 (PR #82) made the tick patch the bar in place, but a residue remained on the Studio page: any whole-page
// redraw that still happened during the install (the finish, a refresh, an instance event) went through
// `flip()`, which animates every engine row from its old place — with the install panel changing height as the
// backend names each file, that is the overlap in the screenshots, replayed on every redraw.
// These tests pin both halves: the tick still takes the in-place patch and never reaches `render()`, and the
// redraw during an install paints without FLIP. (A first cut also reserved a line of height for the install
// text; measured in a real browser it changed nothing — the line already wraps inside its own row, below the
// engine list — so it was dropped rather than kept as decoration.)
// Run: node --test tools/test-engine-install-stability.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const workspace = readFileSync(path.join(ui, 'js/screens/workspace.js'), 'utf8');

test('a running install tick patches the bar and the message in place, never a re-render (issues #70, #88)', () => {
  const start = workspace.indexOf("if (what === 'engine')");
  assert.ok(start >= 0, 'workspace update handles engine events');
  const branch = workspace.slice(start, workspace.indexOf("if (what === 'bench')", start));
  assert.match(branch, /patchBar\(bar, et\.pct\)/, 'the tick moves the existing bar');
  assert.match(branch, /patchText\(document\.getElementById\(`eng-msg-\$\{et\.engine\}`\)/, 'the tick rewrites only the message text');
  assert.match(branch, /return;\s*\n\s*\}\s*\n\s*\}\s*\n\s*render\(\);/, 'a patched tick returns; render is only the fallback');
});

test('while an install is running the page paints without FLIP, so no row travels (issue #88)', () => {
  assert.match(workspace, /const paint = \(\) => \{/, 'the page markup is one paint function');
  assert.match(workspace, /if \(S\.engineTask\?\.state === 'running' \|\| S\.foundUse\?\.state === 'running'\) paint\(\);/, 'a running install or start-up test paints directly, with no FLIP');
  assert.match(workspace, /else flip\(el\(\), '\.engine-list \.row', 'data-eng', paint\);/, 'the reorder swoop stays for when nothing installs');
});
