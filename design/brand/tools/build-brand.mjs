// Generates every Plinth brand SVG from one set of geometry and the unified tokens.
// Run: node design/brand/tools/build-brand.mjs   (then tools/render.ps1 for PNG/ICO)
// Colours come from design/tokens/tokens.json (Basalt Period). No other palette is used.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const brand = join(here, '..');
const tokens = JSON.parse(readFileSync(join(brand, '..', 'tokens', 'tokens.json'), 'utf8'));
const L = tokens.theme.light;
const D = tokens.theme.dark;
// Badge fills by meaning (same pastels as tokens.json): sage = ready / stable, mist = info, sand = warning, lavender = beta / experimental, rose = error.
const BADGE = { sage: '#BDD0C2', lavender: '#B49BE6', mist: '#CAD6E2', sand: '#E8DAC2', rose: '#E8C4C4' };

const out = (rel, s) => { const p = join(brand, rel); mkdirSync(dirname(p), { recursive: true }); writeFileSync(p, s.trim() + '\n'); };
const svg = (w, h, label, body, extra = '') =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}" role="img" aria-label="${label}"${extra}>\n${body}\n</svg>`;

// ---- Emblem, 512 artboard: a geometric P standing on a plinth -------------------------
// P: stem 64, bowl 60 units thick. Plinth: one wide low block. The 8-unit seam between them,
// where the slab shows through, is the "one black detail line" of the Basalt emblem.
const P512 = 'M158 96H254A100 100 0 0 1 254 296H222V352H158Z M222 156H254A40 40 0 0 1 254 236H222Z';
const emblem512 = ({ p, base, line }) => `
  <path fill="${p}" fill-rule="evenodd" d="${P512}"/>
  <rect x="112" y="360" width="288" height="56" rx="16" fill="${base}"/>`;

const slabGrad = (id, top, mid, low) => `
  <defs><linearGradient id="${id}" x1="1" y1="0" x2="0" y2="1">
    <stop offset="0" stop-color="${top}"/><stop offset=".45" stop-color="${mid}"/><stop offset="1" stop-color="${low}"/>
  </linearGradient></defs>`;

// Slab edition (default): the basalt slab as the icon body, flat two-tone emblem.
const slab = (edge) => `${slabGrad('slab', L['slab-top'], L['slab-mid'], L['slab-low'])}
  <rect width="512" height="512" rx="116" fill="url(#slab)"/>${edge ? `
  <rect x="2" y="2" width="508" height="508" rx="114" fill="none" stroke="${D.hairline}" stroke-width="4"/>` : ''}
${emblem512({ p: L.pebble, base: L['emblem-grey'], line: L['slab-top'] })}`;

// Pebble edition: white stone, ink P. For dark taskbars and dark pages where the slab sinks.
const pebble = () => `
  <rect x="2" y="2" width="508" height="508" rx="114" fill="${L.pebble}" stroke="${L.outline}" stroke-width="4"/>
${emblem512({ p: L.primary, base: L['chart-2'], line: L.pebble })}`;

out('icons/plinth-app-slab.svg', svg(512, 512, 'Plinth app icon, slab edition', slab(false)));
out('icons/plinth-app-slab-edge.svg', svg(512, 512, 'Plinth app icon, slab edition with edge for dark backgrounds', slab(true)));
out('icons/plinth-app-pebble.svg', svg(512, 512, 'Plinth app icon, pebble edition', pebble()));

// ---- Small mark, 32 grid (16 to 32 px): thicker, no detail line ---------------------
const P32 = 'M10 5H17A6.5 6.5 0 0 1 17 18H14V21H10Z M14 9H17A2.5 2.5 0 0 1 17 14H14Z';
const small = (bodyFill, p, base, edge) => `${bodyFill.startsWith('url') ? slabGrad('slab', L['slab-top'], L['slab-mid'], L['slab-low']) : ''}
  <rect x="${edge ? .5 : 0}" y="${edge ? .5 : 0}" width="${edge ? 31 : 32}" height="${edge ? 31 : 32}" rx="${edge ? 6.8 : 7.25}" fill="${bodyFill}"${edge ? ` stroke="${edge}" stroke-width="1"` : ''}/>
  <path fill="${p}" fill-rule="evenodd" transform="translate(-.5 0)" d="${P32}"/>
  <rect x="6" y="22" width="20" height="4" rx="1" fill="${base}"/>`;
out('icons/plinth-mark-small-slab.svg', svg(32, 32, 'Plinth small mark, slab', small('url(#slab)', L.pebble, '#8A8B8C', null)));
out('icons/plinth-mark-small-pebble.svg', svg(32, 32, 'Plinth small mark, pebble', small(L.pebble, L.primary, L['chart-2'], L.outline)));

// ---- Tray, 32 grid, currentColor. Idle: outline plinth. Running: filled plinth. ------
// Status is said by filled vs outline, never by colour (DESIGN.md: no green/red).
const PT = 'M7 3H18A7 7 0 0 1 18 17H12V22H7Z M12 8H18A2 2 0 0 1 18 12H12Z';
out('icons/plinth-tray-idle.svg', svg(32, 32, 'Plinth tray icon, idle', `
  <path fill="currentColor" fill-rule="evenodd" d="${PT}"/>
  <rect x="3.75" y="23.75" width="24.5" height="4.5" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.5"/>`));
out('icons/plinth-tray-running.svg', svg(32, 32, 'Plinth tray icon, engine running', `
  <path fill="currentColor" fill-rule="evenodd" d="${PT}"/>
  <rect x="3" y="23" width="26" height="6" rx="2" fill="currentColor"/>`));

// ---- Favicon: slab; on dark browser chrome it gains the night hairline edge --------
out('icons/favicon.svg', svg(32, 32, 'Plinth', `
  <style>.edge{display:none}@media (prefers-color-scheme: dark){.edge{display:inline}}</style>
${small('url(#slab)', L.pebble, '#8A8B8C', null)}
  <rect class="edge" x=".5" y=".5" width="31" height="31" rx="6.8" fill="none" stroke="${D.outline}" stroke-width="1"/>`));

// ---- Wordmark "plinth." -----------------------------------------------------------
// Built from strokes, no font: lowercase, heavy, tight, closed with a full stop, like
// every page title. Units: x-height 36..96, ascender 12, descender 120, stroke 16.
const wordmark = (ink) => `
  <g fill="none" stroke="${ink}" stroke-width="16">
    <path d="M8 36V120"/><circle cx="38" cy="66" r="22"/>
    <path d="M88 12V96"/>
    <path d="M116 36V96"/>
    <path d="M144 36V96M144 66A22 22 0 0 1 188 66V96"/>
    <path d="M222 18V96M204 44H242"/>
    <path d="M260 12V96M260 66A22 22 0 0 1 304 66V96"/>
  </g>
  <g fill="${ink}"><circle cx="116" cy="17" r="9"/><circle cx="332" cy="87" r="10"/></g>`;
const WM_W = 342;

// Same family as the app (tokens.json font.display); the PNGs are rendered with the subset from design/mockups/fonts.
const FONT = `font-family="'Resource Han Rounded','Segoe UI Variable Display','Segoe UI','Microsoft YaHei UI',system-ui,sans-serif"`;
const lockup = (dark) => {
  const ink = dark ? D.ink : L.ink, meta = dark ? D.secondary : L.secondary;
  return svg(536, 168, 'Plinth by SC117', `
  <svg x="0" y="8" width="128" height="128" viewBox="0 0 512 512">${dark ? slab(true) : slab(false)}</svg>
  <g transform="translate(164 6)">${wordmark(ink)}</g>
  <text x="166" y="160" ${FONT} font-size="15" font-weight="600" letter-spacing="3.6" fill="${meta}">LOCAL INFERENCE BASE · BY SC117</text>`);
};
out('lockups/plinth-lockup-light.svg', lockup(false));
out('lockups/plinth-lockup-dark.svg', lockup(true));
out('lockups/plinth-wordmark.svg', svg(WM_W, 128, 'plinth.', `<g transform="translate(0 4)">${wordmark(L.ink)}</g>`));

// ---- Social banner 1280x640: fog paper, one slab, white pebbles, pastel pills -------
// A full pill (rx = half the height), right-aligned at x + w, filled by meaning, ink text.
const pill = (right, y, fill, label, w) => `
  <g transform="translate(${right - w} ${y})">
    <rect width="${w}" height="24" rx="12" fill="${fill}"/>
    <text x="${w / 2 + 1}" y="16" text-anchor="middle" ${FONT} font-size="10.5" font-weight="700" letter-spacing="2" fill="${L.ink}">${label}</text>
  </g>`;
const engine = (x, y, name, meta, badge, label, tagW) => `
  <rect x="${x}" y="${y}" width="292" height="100" rx="26" fill="${L.pebble}"/>
  <text x="${x + 24}" y="${y + 46}" ${FONT} font-size="21" font-weight="700" letter-spacing="-.3" fill="${L.ink}">${name}</text>
  <text x="${x + 24}" y="${y + 74}" ${FONT} font-size="15" fill="${L.secondary}">${meta}</text>${pill(x + 292 - 24, y + 18, BADGE[badge], label, tagW)}`;
const chip = (x, w, label) => `
  <rect x="${x}" y="540" width="${w}" height="40" rx="20" fill="none" stroke="${L.outline}" stroke-width="1.5"/>
  <text x="${x + w / 2}" y="565.5" text-anchor="middle" ${FONT} font-size="15" fill="${L.text}">${label}</text>`;

out('lockups/github-social-banner.svg', svg(1280, 640, 'Plinth: one-click local LLM inference for Windows', `${slabGrad('slab', L['slab-top'], L['slab-mid'], L['slab-low'])}
  <rect width="1280" height="640" fill="${L.paper}"/>
  <rect x="56" y="56" width="512" height="528" rx="34" fill="url(#slab)"/>
  <g transform="translate(312 196) scale(.5) translate(-256 -256)">${emblem512({ p: L.pebble, base: L['emblem-grey'], line: L['slab-top'] })}</g>
  <text x="312" y="324" text-anchor="middle" ${FONT} font-size="13" font-weight="600" letter-spacing="3.6" fill="${L['on-slab-meta']}">LOCAL INFERENCE · BY SC117</text>
  <text x="312" y="378" text-anchor="middle" ${FONT} font-size="34" font-weight="700" letter-spacing="-.6" fill="${L['on-slab']}">one base for every</text>
  <text x="312" y="418" text-anchor="middle" ${FONT} font-size="34" font-weight="700" letter-spacing="-.6" fill="${L['on-slab']}">local engine.</text>
  <rect x="192" y="468" width="240" height="56" rx="28" fill="${L['slab-button']}"/>
  <text x="312" y="502" text-anchor="middle" ${FONT} font-size="17" font-weight="600" fill="${L['slab-button-ink']}">Apache-2.0 · open source</text>

  <text x="624" y="100" ${FONT} font-size="13" font-weight="600" letter-spacing="3.6" fill="${L.secondary}">PLINTH BY SC117</text>
  <g transform="translate(622 118) scale(.82)">${wordmark(L.ink)}</g>
  <text x="624" y="262" ${FONT} font-size="21" fill="${L.secondary}">One-click local LLM inference for Windows.</text>
${engine(624, 300, 'llama.cpp', 'GGUF, read directly', 'sage', 'STABLE', 78)}
${engine(932, 300, 'Strata', 'Native pack', 'mist', 'NATIVE', 78)}
${engine(624, 416, 'PolyStrata', 'Dual-shard, read directly', 'lavender', 'BETA', 60)}
${engine(932, 416, 'Basalt', '.basalt converted pack', 'lavender', 'LAB', 54)}
${chip(624, 196, 'Content-addressed dedup')}
${chip(830, 176, 'Fingerprinted cache')}
${chip(1016, 208, 'OpenAI + Anthropic API')}`));

console.log('brand SVGs written to', brand);
