// Fails when a stylesheet or a screen animates something it must not, or writes its own timing instead of a token.
//   node scripts/check-motion.mjs
//
// Rules (docs/motion-audit.md, design-director motion guidance):
//   MOTION-001  never `transition: all` — name the properties
//   MOTION-002  never transition or animate a layout property (width, height, top/left/right/bottom, margin, padding,
//               inset, flex*, gap, font-size, line-height, border-width). Two documented exceptions, both transforms of
//               geometry rather than reflow: `grid-template-rows` (the accordion/collapse primitive) and SVG paint
//               (`stroke-dasharray`, `stroke-dashoffset`) for chart draws.
//   MOTION-003  never scale(0)
//   MOTION-004  no duration or easing literal outside a motion token (components read --motion-*, --ease-*, --spring-*)
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const rel = (p) => relative(repo, p).replace(/\\/g, '/');

const walk = (dir, out = []) => {
  if (!existsSync(dir)) return out;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) { if (!['node_modules', 'vendor', 'target', 'screenshots', 'assets', 'fonts'].includes(e.name)) walk(p, out); }
    else if (/\.(css|js|html)$/.test(e.name)) out.push(p);
  }
  return out;
};

// The app UI (the staged copies under ui/vendor are build outputs, skipped by walk) plus the site, plus the shared
// component stylesheet the app is staged from.
const files = [
  join(repo, 'design/mockups/app.css'),
  ...walk(join(repo, 'crates/plinth-desktop/ui')),
  ...walk(join(repo, 'site')),
].filter((f) => !/\.min\.(css|js)$/.test(f));

const LAYOUT = /\b(?:width|height|min-width|min-height|max-width|max-height|top|left|right|bottom|inset|inset-inline(?:-start|-end)?|inset-block(?:-start|-end)?|margin[\w-]*|padding[\w-]*|flex|flex-grow|flex-shrink|flex-basis|gap|row-gap|column-gap|font-size|line-height|border(?:-top|-right|-bottom|-left)?-width|letter-spacing|grid-template-columns)\b/g;
// Named exceptions: a collapse built from grid rows, and SVG dash paint used to draw a line (both are not reflow).
const EXCEPT = /^(?:grid-template-rows|stroke-dasharray|stroke-dashoffset|outline-offset|visibility|background-position)$/;
const TOKEN = /^\s*--(?:motion-(?!ease-standard\b|ease-linear\b)[\w-]+|ease-[\w-]+|spring-[\w-]+|shift-[\w-]+|stagger[\w-]*|press-[\w-]+|scale-in|lift|t-[\w-]+)\s*:/;
const DURATION = /(?:^|[\s,(:])(\d*\.?\d+)(ms|s)\b/;
const EASING = /\b(cubic-bezier|linear)\(|\bease(?:-in|-out|-in-out)?\b(?![\w-])/;

const problems = [];
const flag = (file, line, rule, text) => problems.push({ file, line, rule, text: text.trim().slice(0, 120) });

/** The value part of a transition/animation declaration, or null. */
const motionValue = (decl) => {
  const m = /^(transition(?:-property|-duration|-timing-function)?|animation(?:-name|-duration|-timing-function)?)\s*:\s*(.+)$/i.exec(decl);
  return m ? m[2].replace(/!important/g, '') : null;
};

for (const file of files) {
  const text = readFileSync(file, 'utf8');
  const isCss = file.endsWith('.css');
  const isJs = file.endsWith('.js');
  const lines = text.split('\n');
  lines.forEach((line, i) => {
    const n = i + 1;
    if (isCss) {
      // MOTION-001
      if (/\btransition(?:-property)?\s*:\s*(?:[^;]*,\s*)?all\b/i.test(line)) flag(file, n, 'MOTION-001 transition: all', line);
      const value = motionValue((line.includes('{') ? line.slice(line.indexOf('{') + 1) : line).replace(/}.*$/, '').trim());
      if (value) {
        // MOTION-002: a named layout property inside a transition/animation
        for (const m of value.matchAll(LAYOUT)) if (!EXCEPT.test(m[0])) flag(file, n, `MOTION-002 layout property ${m[0]}`, line);
        // MOTION-004: a literal duration or easing where a token belongs
        const bare = line.replace(/(?:^|[\s(])0(?:ms|s)\b/g, ' '); // `0s`/`0ms` is "no timing", not a timing
        if (DURATION.test(bare) && !TOKEN.test(line)) flag(file, n, 'MOTION-004 duration literal', line);
        if (EASING.test(bare.replace(/--[\w-]+/g, '')) && !TOKEN.test(line)) flag(file, n, 'MOTION-004 easing literal', line);
      }
      // MOTION-004 also covers a keyframe that sets a timing on its own line (rare) — checked above.
      if (/\bscale\(\s*0\s*\)/.test(line)) flag(file, n, 'MOTION-003 scale(0)', line);
      if (/\b(?:animation|transition)[\w-]*\s*:[^;]*\binfinite\b/.test(line) && /(?:^|[^\d])([6-9]|\d\d+)(?:\.\d+)?s\b/.test(line)) flag(file, n, 'loop longer than 5s', line);
    } else if (isJs && !/motion\.js$/.test(file)) {
      // a JS animation writes its timing from a token (js/motion.js is the one place that reads them)
      if (/\b(?:duration|easing|delay)\s*:\s*['"`]?\d/.test(line)) flag(file, n, 'MOTION-004 timing literal in a script', line);
      if (/cubic-bezier\(|linear\(/.test(line) && !/getPropertyValue/.test(line)) flag(file, n, 'MOTION-004 easing literal in a script', line);
      if (/\bscale\(\s*0\s*\)/.test(line)) flag(file, n, 'MOTION-003 scale(0)', line);
    }
  });
  // an animation name may be declared on one line and its timing on another (multi-line transition lists)
  if (isCss) {
    const joined = text.replace(/\n\s*/g, ' ');
    if (/\btransition-property\s*:\s*all\b/i.test(joined)) flag(file, 0, 'MOTION-001 transition-property: all', 'transition-property: all');
  }
}

if (problems.length) {
  for (const p of problems) console.log(`${p.file}:${p.line}  ${p.rule}   ${p.text}`);
  console.log(`\ncheck-motion: ${problems.length} problem(s) in ${files.length} files`);
  process.exit(1);
}
console.log(`check-motion: ok, ${files.length} files animate compositor properties with token timings only`);
