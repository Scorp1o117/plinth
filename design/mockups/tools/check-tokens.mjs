// Fails when a mockup file hard-codes a colour, font size, radius, duration or easing that should come from tokens.css.
// Usage: node tools/check-tokens.mjs
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const files = ['app.css', 'index.src.html', 'app.js'];
// The desktop app's own UI files (everything under ui/ except the staged copies in ui/vendor/).
const ui = join(base, '../../crates/plinth-desktop/ui');
const walk = (d) => readdirSync(d, { withFileTypes: true }).flatMap((e) => (e.name === 'vendor' ? [] : e.isDirectory() ? walk(join(d, e.name)) : /\.(css|js|html)$/.test(e.name) ? [join(d, e.name)] : []));
if (existsSync(ui)) files.push(...walk(ui));
const rules = [
  ['hex colour', /#[0-9a-fA-F]{3,8}\b(?![^<]*<\/(?:title)>)/g, (l) => !/href="#|href='#|url\(#|\$\('#|\$\$\('#|querySelector|getElementById|"#\/|'#\/|`#\/|\bid="|#i-|#main|location\.hash|\{\{i:|`#\$\{|\)\.close|\(`#|'#[a-z-]+'|"#[a-z-]+"|#[a-z][a-z-]*\b/i.test(l) || /#[0-9a-fA-F]{6}\b|#[0-9a-fA-F]{3}\b(?![a-z-])/.test(l.replace(/#[a-z][a-z-]+/gi, (m) => (/^#[0-9a-f]{3,8}$/i.test(m) ? m : '')))],
  ['rgb()/hsl()', /\b(?:rgba?|hsla?)\(/g, () => true],
  ['font-size literal', /font-size\s*:\s*[\d.]+(?:px|rem|em|pt)/g, () => true],
  ['border-radius literal', /border-radius\s*:\s*(?!0\b)[\d.]+(?:px|rem|em|%)/g, () => true],
  ['duration literal', /(?:transition|animation)[^;{}]*?\b[\d.]+m?s\b/g, () => true],
  ['easing literal', /cubic-bezier\(|\bease(?:-in|-out|-in-out)?\b(?!-)/g, (l) => !/\/\*/.test(l)],
  ['named colour', /:\s*(?:white|black|red|green|blue|gray|grey)\s*[;}]/g, () => true],
];
let bad = 0;
for (const f of files) {
  const lines = readFileSync(resolve(base, f), 'utf8').split('\n');
  const shown = f.includes('plinth-desktop') ? 'desktop/' + f.split(/ui[\\/\\\\]/).pop().replace(/\\\\/g, '/') : f;
  lines.forEach((line, i) => {
    for (const [name, re, keep] of rules) {
      re.lastIndex = 0;
      let m;
      while ((m = re.exec(line))) {
        if (name === 'hex colour') { if (!/^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(m[0]) || /^#[a-f]{3,}$/i.test(m[0]) && /#[a-z]+-/.test(line)) continue; if (/[$'"`(]#|href="#|\$\(|#\/|id="/.test(line.slice(Math.max(0, m.index - 3), m.index + 1))) continue; }
        if (!keep(line)) continue;
        if (/PR #\d+/.test(line) && /^#\d+$/.test(m[0])) continue;
        bad++; console.log(`${shown}:${i + 1}  ${name}: ${m[0]}   ${line.trim().slice(0, 90)}`);
      }
    }
  });
}
console.log(bad ? `\n${bad} hard-coded value(s)` : 'check-tokens: ok, no hard-coded colours, font sizes, radii, durations or easings');
process.exit(bad ? 1 : 0);

