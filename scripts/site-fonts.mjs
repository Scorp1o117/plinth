// Subset Resource Han Rounded to the characters the website uses.
//
//   node scripts/site-fonts.mjs --check            every character on the site is in the subset
//   node scripts/site-fonts.mjs <folder with ttf>  rebuild site/assets/fonts/*.woff2
//
// The folder holds ResourceHanRoundedCN-{Regular,Medium,Bold}.ttf from
// https://github.com/CyanoHao/Resource-Han-Rounded. Rebuilding needs `uvx` (it runs fonttools).
import { execFile } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';

const FONTS = 'site/assets/fonts';
const LIST = join(FONTS, 'charset.txt');
const sources = ['site/index.html', 'site/404.html', 'site/app.js',
  ...readdirSync('site/js').map(f => join('site/js', f))];

const used = new Set();
for (let c = 0x20; c < 0x7f; c++) used.add(String.fromCodePoint(c));
for (const c of '，。、；：？！（）「」《》…—·×→') used.add(c);
for (const file of sources) for (const c of readFileSync(file, 'utf8')) if (c > '\x7f') used.add(c);

const arg = process.argv[2];
if (arg === '--check') {
  const have = new Set(readFileSync(LIST, 'utf8'));
  const missing = [...used].filter(c => !have.has(c));
  if (missing.length) {
    console.error('Not in the site fonts, rebuild them: ' + missing.join(''));
    process.exit(1);
  }
  console.log(used.size + ' characters, all in the subset');
} else if (arg) {
  const tmp = mkdtempSync(join(tmpdir(), 'plinth-fonts-'));
  const list = join(tmp, 'charset.txt');
  const text = [...used].sort().join('');
  writeFileSync(list, text);
  await Promise.all(['Regular', 'Medium', 'Bold'].map(weight => promisify(execFile)('uvx', [
    '--from', 'fonttools[woff]', 'pyftsubset', join(arg, `ResourceHanRoundedCN-${weight}.ttf`),
    '--text-file=' + list, '--flavor=woff2', '--layout-features=kern,liga,palt,locl',
    '--no-hinting', '--output-file=' + join(FONTS, `rhr-${weight.toLowerCase()}.woff2`)
  ])));
  writeFileSync(LIST, text);
  rmSync(tmp, { recursive: true });
  console.log(used.size + ' characters');
} else {
  console.error('Usage: node scripts/site-fonts.mjs --check | <folder with ttf>');
  process.exit(64);
}
