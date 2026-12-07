// Fails when the UI refers to an icon that is not in design/icons/sprite.svg (a missing symbol renders as nothing:
// that is how the rail lost its 设置 and 反馈 icons). Also fails when the committed sprite is older than build-icons.mjs
// (run `node design/icons/build-icons.mjs` and commit the result).
// Scans `#i-name` references ico('name'...) calls and icon: 'name' fields in the mockups and the desktop UI. Icon names held in
// variables are not seen; keep those in one table next to the code that uses them.
// Usage: node tools/check-icons.mjs
import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(base, '..', '..');
const skipDir = new Set(['vendor', 'node_modules', 'screenshots', 'target', 'tools']);
const walk = (d) => (existsSync(d) ? readdirSync(d).flatMap((n) => { const p = join(d, n); return statSync(p).isDirectory() ? (skipDir.has(n) ? [] : walk(p)) : /\.(js|mjs|html)$/.test(n) ? [p] : []; }) : []);
const sprite = readFileSync(join(repo, 'design/icons/sprite.svg'), 'utf8');
const have = new Set([...sprite.matchAll(/<symbol id="i-([^"]+)"/g)].map((m) => m[1]));
const files = [join(base, 'app.js'), join(base, 'index.src.html'), ...walk(join(repo, 'crates/plinth-desktop/ui'))];
let bad = 0;
for (const f of files) {
  readFileSync(f, 'utf8').split(/\r?\n/).forEach((line, i) => {
    for (const m of line.matchAll(/#i-([a-z0-9-]+)|\bico\(\s*['"`]([a-z0-9-]+)['"`]|\bicon:\s*['"]([a-z0-9-]+)['"]/g)) {
      const n = m[1] || m[2] || m[3];
      if (!have.has(n)) { bad++; console.log(`${f.slice(repo.length + 1)}:${i + 1}: icon "${n}" is not in the sprite`); }
    }
  });
}
// the committed sprite must be what the generator writes today
const gen = join(repo, 'design/icons/build-icons.mjs');
const src = readFileSync(gen, 'utf8');
const declared = [...src.matchAll(/^\s*\['([a-z0-9-]+)',\s*'[a-z]+',/gm)].map((m) => m[1]);
for (const n of declared) if (!have.has(n)) { bad++; console.log(`build-icons.mjs declares "${n}" but sprite.svg lacks it: rebuild the sprite`); }
console.log(bad ? `check-icons: ${bad} problem(s)` : `check-icons: ok (${have.size} symbols, ${files.length} files)`);
process.exit(bad ? 1 : 0);
