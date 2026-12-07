// Renders the two tray icons (idle: outlined base, running: solid base) from the brand small-slab geometry.
// Colours are read from design/tokens/tokens.json so no hex lives here. Usage: node tools/make-tray.mjs
import { createRequire } from 'node:module';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..', '..');
const require = createRequire(join(root, 'design', 'mockups', 'package.json'));
const { chromium } = require('playwright-core');
const tok = JSON.parse(readFileSync(join(root, 'design', 'tokens', 'tokens.json'), 'utf8'));
const c = tok.theme.light;
const g = (k) => c[k];
const top = g('slab-top'), mid = g('slab-mid'), low = g('slab-low'), pebble = g('on-slab') ?? '#FFFFFF';
const svg = (running) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="64" height="64"><defs><linearGradient id="s" x1="1" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${top}"/><stop offset=".45" stop-color="${mid}"/><stop offset="1" stop-color="${low}"/></linearGradient></defs><rect width="32" height="32" rx="7.25" fill="url(#s)"/><path fill="${pebble}" fill-rule="evenodd" transform="translate(-.5 0)" d="M10 5H17A6.5 6.5 0 0 1 17 18H14V21H10Z M14 9H17A2.5 2.5 0 0 1 17 14H14Z"/>${running ? `<rect x="6" y="22" width="20" height="4" rx="1" fill="${pebble}"/>` : `<rect x="6.75" y="22.75" width="18.5" height="2.5" rx=".75" fill="none" stroke="${pebble}" stroke-width="1.5"/>`}</svg>`;
const exe = ['C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Microsoft/Edge/Application/msedge.exe'].find(existsSync);
const b = await chromium.launch({ executablePath: exe });
const p = await b.newPage({ viewport: { width: 64, height: 64 } });
for (const [name, running] of [['tray-idle', false], ['tray-running', true]]) {
  await p.setContent(`<body style="margin:0;background:transparent">${svg(running)}</body>`);
  const buf = await p.screenshot({ omitBackground: true, clip: { x: 0, y: 0, width: 64, height: 64 } });
  writeFileSync(join(here, '..', 'icons', `${name}.png`), buf);
  console.log(name, buf.length);
}
await b.close();

