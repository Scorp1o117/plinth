// Builds index.html from index.src.html: expands {{i:name [sm]}} into inline SVG and inlines the generated icon sprite
// (an external <use href="sprite.svg#..."> is blocked on file://). Usage: node tools/sync.mjs
import { readFileSync, writeFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const sprite = readFileSync(join(base, '..', 'icons', 'sprite.svg'), 'utf8').trim();
let html = readFileSync(join(base, 'index.src.html'), 'utf8');
const ids = new Set([...sprite.matchAll(/id="i-([a-z-]+)"/g)].map(m => m[1]));
html = html.replace(/\{\{i:([a-z-]+)( sm)?\}\}/g, (_, n, sm) => {
  if (!ids.has(n)) throw new Error(`unknown icon ${n}`);
  return `<svg class="icon${sm ? ' sm' : ''}" aria-hidden="true" focusable="false"><use href="#i-${n}"/></svg>`;
});
html = html.replace(/<!--sprite:start-->[\s\S]*?<!--sprite:end-->/, `<!--sprite:start-->\n${sprite}\n<!--sprite:end-->`);
writeFileSync(join(base, 'index.html'), html);
console.log('index.html written', html.length, 'bytes,', ids.size, 'icons in sprite');
