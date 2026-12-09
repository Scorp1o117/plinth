// Builds ui/modelfamilies/sprite.svg: the bundled subset of LobeHub's lobe-icons (MIT) that issue #69 asks
// for - one monochrome mark per model family Plinth's cards and library already know, plus the neutral
// fallback. Run it once when the subset changes; the sprite is committed, so a release build never needs
// this script or the network. The sources are not vendored: each mark is reduced to its path data here.
//
//   node tools/build-family-icons.mjs <lobe-icons checkout>   (defaults to $LOBE_ICONS or /tmp/lobe-icons)
//
// What it does to each source svg (packages/static-svg/icons/<name>.svg, 24x24, fill=currentColor):
//   * keeps only the <path> elements (fill-rule/clip-rule included), on a 24x24 viewBox;
//   * wraps them in <symbol id="fam-<family>"> with fill="currentColor", so the page colours the mark.
// The fallback `fam-unknown` is Plinth's own glyph, drawn in the house style (a rounded tile and a dot).
//
// ui/js/modelfamily.js owns the family -> source table (FAMILY_SOURCE); this script reads it, so the
// sprite and the mapper cannot drift apart. It fails if a source file is missing or carries no path.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const desktop = join(here, '..');
const lobeRoot = process.argv[2] || process.env.LOBE_ICONS || '/tmp/lobe-icons';
const iconsDir = join(lobeRoot, 'packages/static-svg/icons');
const outDir = join(desktop, 'ui/modelfamilies');
const commit = (process.env.LOBE_ICONS_COMMIT || '').trim();

const mapper = readFileSync(join(desktop, 'ui/js/modelfamily.js'), 'utf8');
const table = mapper.slice(mapper.indexOf('FAMILY_SOURCE = {'), mapper.indexOf('};', mapper.indexOf('FAMILY_SOURCE = {')));
const sources = {};
for (const m of table.matchAll(/(\w[\w-]*|'[^']+')\s*:\s*'([^']*)'/g)) {
  const family = m[1].startsWith("'") ? m[1].slice(1, -1) : m[1];
  sources[family] = m[2];
}
if (!Object.keys(sources).length) throw new Error('could not read FAMILY_SOURCE from ui/js/modelfamily.js');

const round = (n) => {
  const v = Math.round(n * 1000) / 1000;
  return Object.is(v, -0) ? 0 : v;
};
/** One source path's `d`, with a 0.5px inset applied on every side (the mark must never touch the tile edge
 *  at thumbnail size; the scale is (24-1)/24 about the centre). Coordinates are rounded to 3 decimals. */
function insetPath(d) {
  const k = 23 / 24, c = 12;
  const mapped = (x, y) => [round(c + (x - c) * k), round(c + (y - c) * k)];
  // Tokenise commands and numbers. Arc flags are single digits that may run into the following
  // coordinate (`1.208` after a flag `1`), so a plain number regex would swallow them; walk the
  // string and read arc parameters explicitly instead.
  const isCmd = (ch) => /[MmLlHhVvCcSsQqTtAaZz]/.test(ch);
  const tokens = [];
  let i = 0;
  while (i < d.length) {
    const ch = d[i];
    if (isCmd(ch)) { tokens.push(ch); i++; continue; }
    if (/[0-9+\-.]/.test(ch)) {
      let j = i, dot = false;
      if (d[j] === '+' || d[j] === '-') j++;
      // A second dot ends the number (`12.819.728` is two numbers); a run like `011.208` after arc
      // flags is read by the arc branch below, which consumes its seven parameters explicitly.
      while (j < d.length && /[0-9.]/.test(d[j])) { if (d[j] === '.') { if (dot) break; dot = true; } j++; }
      if (j < d.length && /[eE]/.test(d[j])) { j++; if (d[j] === '+' || d[j] === '-') j++; while (j < d.length && /[0-9]/.test(d[j])) j++; }
      tokens.push(d.slice(i, j)); i = j; continue;
    }
    i++; // separators
  }
  // Rebuild command by command: every parameter group is emitted with its own spaces, so two numbers
  // can never fuse into one (`5.14911.5` would parse as 5.149 and 11.5 only by luck of the dots).
  let s = '', cmd = '';
  const numAt = (t) => parseFloat(t);
  const pt = (x, y, rel) => (rel ? `${round(x * k)} ${round(y * k)}` : mapped(x, y).join(' '));
  for (let t = 0; t < tokens.length;) {
    const tok = tokens[t];
    if (isCmd(tok)) { cmd = tok; s += tok; t++; continue; }
    const upper = cmd.toUpperCase();
    const rel = cmd === cmd.toLowerCase() && upper !== 'Z';
    if (upper === 'H') {
      const x = numAt(tok);
      s += ' ' + (rel ? round(x * k) : round(c + (x - c) * k)); t++;
    } else if (upper === 'V') {
      const y = numAt(tok);
      s += ' ' + (rel ? round(y * k) : round(c + (y - c) * k)); t++;
    } else if (upper === 'A') {
      // rx ry rot large-arc sweep x y. The flags are single digits and may run into the next number
      // (`0 011.208` is flags 0,1 then x=1.208), so read the two flags as characters, not numbers.
      const rx = round(numAt(tok) * k), ry = round(numAt(tokens[t + 1]) * k);
      const rot = tokens[t + 2];
      const flags = String(tokens[t + 3]);
      let laf, sw, ti;
      if (flags.length >= 2 && /^\d\d/.test(flags)) { laf = flags[0]; sw = flags[1]; ti = t + 4; if (flags.slice(2)) tokens.splice(ti, 0, flags.slice(2)); }
      else { [laf, sw] = [tokens[t + 3], tokens[t + 4]]; ti = t + 5; }
      const x = numAt(tokens[ti]), y = numAt(tokens[ti + 1]);
      s += ` ${rx} ${ry} ${rot} ${laf} ${sw} ${pt(x, y, rel)}`; t = ti + 2;
    } else if (upper === 'Z') {
      s += tok; t++;
    } else if (upper === 'C') {
      s += ' ' + [0, 2, 4].map((o) => pt(numAt(tokens[t + o]), numAt(tokens[t + o + 1]), rel)).join(' '); t += 6;
    } else if (upper === 'S' || upper === 'Q') {
      s += ' ' + [0, 2].map((o) => pt(numAt(tokens[t + o]), numAt(tokens[t + o + 1]), rel)).join(' '); t += 4;
    } else { // M L T
      s += ' ' + pt(numAt(tok), numAt(tokens[t + 1]), rel); t += 2;
    }
  }
  return s.replace(/\s+/g, ' ').trim();
}

function pathsOf(file) {
  const svg = readFileSync(file, 'utf8');
  const paths = [...svg.matchAll(/<path\b[^>]*>/g)].map((m) => m[0]);
  if (!paths.length) throw new Error(`${file}: no <path> elements`);
  return paths.map((tag) => {
    const d = / d="([^"]+)"/.exec(tag)?.[1];
    if (!d) throw new Error(`${file}: a <path> without d`);
    const extra = [...tag.matchAll(/\b(fill-rule|clip-rule)="([^"]+)"/g)].map((m) => ` ${m[1]}="${m[2]}"`).join('');
    return `<path d="${insetPath(d)}"${extra}/>`;
  }).join('');
}

const UNKNOWN = '<rect x="3.5" y="3.5" width="17" height="17" rx="4.5"/><path d="M12 16v.01" fill="none" stroke="var(--color-paper, #fff)" class="k"/>';

const symbols = [];
for (const [family, source] of Object.entries(sources)) {
  if (!source) {
    symbols.push(`<symbol id="fam-${family}" viewBox="0 0 24 24">${UNKNOWN}</symbol>`);
    continue;
  }
  symbols.push(`<symbol id="fam-${family}" viewBox="0 0 24 24">${pathsOf(join(iconsDir, `${source}.svg`))}</symbol>`);
}

mkdirSync(outDir, { recursive: true });
const header = [
  '<!-- Model family marks (issue #69): a subset of LobeHub lobe-icons (MIT), reduced to path data on a',
  '     24x24 viewBox and recoloured with currentColor. Source files live in upstream\'s',
  '     packages/static-svg/icons/; the per-family source names are in ui/js/modelfamily.js (FAMILY_SOURCE).',
  '     Rebuild: node tools/build-family-icons.mjs <lobe-icons checkout>. The full MIT notice is in',
  '     NOTICE.txt next to this file; the same text is in licenses/THIRD-PARTY-NOTICES.txt. -->',
  commit ? `<!-- lobe-icons commit ${commit} -->` : '',
].filter(Boolean).join('\n');
writeFileSync(join(outDir, 'sprite.svg'), `${header}\n<svg xmlns="http://www.w3.org/2000/svg" style="display:none" aria-hidden="true">\n${symbols.join('\n')}\n</svg>\n`);
console.log(`${symbols.length} family symbols -> ${join(outDir, 'sprite.svg')}`);
