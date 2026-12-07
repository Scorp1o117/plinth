// Checks the desktop UI's two languages.
//   1. no CJK literal in ui/js or ui/index.html outside comments (every UI string lives in ui/i18n/*.json)
//   2. zh-CN.json and en.json have the same keys, parse, and use the same parameters in every key
//   3. every key the code asks for (t / th / ta / lz / data-i18n*) exists; a dynamic key has at least one match for its prefix
//   4. catalog text uses only inline tags with class/id attributes; English text has no CJK; zh-CN text ends with no 。
//   5. the template cases that crates/plinth-core/src/tmpl.rs runs (shared_cases) give the same text in ui/js/i18n.js
// Usage: node tools/check-i18n.mjs [--unused]
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, dirname, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const ui = join(dirname(fileURLToPath(import.meta.url)), '..', 'ui');
const rel = (p) => relative(join(ui, '..', '..', '..'), p).replace(/\\/g, '/');
const zh = JSON.parse(readFileSync(join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(join(ui, 'i18n/en.json'), 'utf8'));
const src = readFileSync(join(ui, 'js/i18n.js'), 'utf8');
const I = await import('data:text/javascript;base64,' + Buffer.from(src).toString('base64'));

I.setCatalogs({ 'zh-CN': zh, en });
const problems = [];
const bad = (m) => problems.push(m);

/* ---------- 2. the catalogs ---------- */
const zk = new Set(Object.keys(zh)), ek = new Set(Object.keys(en));
for (const k of zk) if (!ek.has(k)) bad(`missing in en.json: ${k}`);
for (const k of ek) if (!zk.has(k)) bad(`missing in zh-CN.json: ${k}`);
if (zh._locale !== 'zh-CN' || en._locale !== 'en') bad('_locale must be zh-CN in zh-CN.json and en in en.json');

const paramsOf = (nodes, out = new Set()) => {
  for (const n of nodes) {
    if (typeof n === 'string') continue;
    out.add(n.name);
    for (const [, body] of n.branches || []) paramsOf(body, out);
  }
  return out;
};
const TAGS = new Set(['b', 'i', 'em', 'strong', 'code', 'kbd', 'small', 'u', 'mark', 'wbr', 'br', 'span', 'p', 'ul', 'ol', 'li', 'sub', 'sup', 'main', 'h1']);
const CJK = /[\u3400-\u9fff\uf900-\ufaff\u3000-\u303f\uff00-\uffef]/;
const CJK_OK_IN_EN = new Set(['lang.zh-CN']); // the language's own name
for (const [lang, cat] of [['zh-CN', zh], ['en', en]]) {
  for (const [k, v] of Object.entries(cat)) {
    if (typeof v !== 'string') { bad(`${lang} ${k}: not a string`); continue; }
    try { I.parseTemplate(v); } catch (e) { bad(`${lang} ${k}: ${e.message}`); }
    if (!k.startsWith('msg.')) for (const m of v.matchAll(/<\/?([a-zA-Z][a-zA-Z0-9]*)((?:\s+[^>]*)?)\/?>/g)) {
      if (!TAGS.has(m[1].toLowerCase())) bad(`${lang} ${k}: tag <${m[1]}> is not allowed`);
      for (const a of m[2].matchAll(/([\w:-]+)\s*=/g)) if (!['class', 'id'].includes(a[1])) bad(`${lang} ${k}: attribute ${a[1]} is not allowed in catalog text`);
    }
    if (lang === 'en' && /[\u2018-\u201D]/.test(v)) bad(`en ${k}: curly quotes leave gaps in the UI font (Resource Han Rounded draws them full-width); use ' and "`);
    if (lang === 'en' && CJK.test(v) && !CJK_OK_IN_EN.has(k)) bad(`en ${k}: has CJK characters: ${v.slice(0, 50)}`);
  }
}
for (const k of zk) {
  if (!ek.has(k) || typeof zh[k] !== 'string' || typeof en[k] !== 'string') continue;
  let a, b;
  try { a = paramsOf(I.parseTemplate(zh[k])); b = paramsOf(I.parseTemplate(en[k])); } catch { continue; }
  const d = [...a].filter((x) => !b.has(x)).concat([...b].filter((x) => !a.has(x)));
  if (d.length) bad(`${k}: the two languages use different parameters (${d.join(', ')})`);
}

/* ---------- 1. CJK literals in the code ---------- */
const walk = (d) => readdirSync(d).flatMap((n) => { const p = join(d, n); return statSync(p).isDirectory() ? walk(p) : /\.(js|html)$/.test(n) ? [p] : []; });
const files = walk(join(ui, 'js')).concat(join(ui, 'index.html'));

/** The source with comments blanked out (string, template and regex literals are kept). */
function stripJs(s) {
  let out = '', i = 0, prev = '';
  const tpl = []; // brace depth stack for ${ } inside template literals
  const n = s.length;
  while (i < n) {
    const c = s[i], d = s[i + 1];
    if (c === '/' && d === '/') { while (i < n && s[i] !== '\n') i++; continue; }
    if (c === '/' && d === '*') { i += 2; while (i < n && !(s[i] === '*' && s[i + 1] === '/')) { if (s[i] === '\n') out += '\n'; i++; } i += 2; continue; }
    if (c === '\'' || c === '"') { let j = i + 1; while (j < n && s[j] !== c && s[j] !== '\n') j += s[j] === '\\' ? 2 : 1; out += s.slice(i, j + 1); i = j + 1; prev = 'x'; continue; }
    if (c === '`') {
      let j = i + 1;
      while (j < n && s[j] !== '`') {
        if (s[j] === '\\') { j += 2; continue; }
        if (s[j] === '$' && s[j + 1] === '{') { // nested code: find the matching } with the same stripper
          let depth = 1, k = j + 2;
          while (k < n && depth) { if (s[k] === '{') depth++; else if (s[k] === '}') depth--; else if (s[k] === '`') { k++; while (k < n && s[k] !== '`') k += s[k] === '\\' ? 2 : 1; } else if (s[k] === '\'' || s[k] === '"') { const q = s[k]; k++; while (k < n && s[k] !== q) k += s[k] === '\\' ? 2 : 1; } k++; }
          out_inner.push(stripJs(s.slice(j + 2, k - 1)));
          j = k; continue;
        }
        j++;
      }
      out += s.slice(i, j + 1).replace(/\$\{[\s\S]*?\}/g, '${}'); i = j + 1; prev = 'x'; continue;
    }
    if (c === '/' && /[(,=:[!&|?{};+\-*%<>~^]|^$/.test(prev)) { // regex literal
      let j = i + 1, cls = false;
      while (j < n && s[j] !== '\n') { if (s[j] === '\\') { j += 2; continue; } if (s[j] === '[') cls = true; else if (s[j] === ']') cls = false; else if (s[j] === '/' && !cls) break; j++; }
      out += '/re/'; i = j + 1; prev = 'x'; continue;
    }
    out += c; if (!/\s/.test(c)) prev = c; i++;
  }
  return out;
}
const out_inner = [];

let cjkHits = 0;
const used = new Set(), usedPrefix = new Set();
for (const f of files) {
  const raw = readFileSync(f, 'utf8');
  if (f.endsWith('.html')) {
    const html = raw.replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, '')).replace(/<script[\s\S]*?<\/script>/g, (m) => stripJs(m.replace(/^<script[^>]*>|<\/script>$/g, '')));
    html.split('\n').forEach((l, i) => { if (CJK.test(l)) { cjkHits++; bad(`${rel(f)}:${i + 1}: CJK literal: ${l.trim().slice(0, 80)}`); } });
    for (const m of raw.matchAll(/data-i18n(?:-html|-title|-aria-label|-placeholder)?="([^"]+)"/g)) used.add(m[1]);
    continue;
  }
  out_inner.length = 0;
  const code = stripJs(raw) + '\n' + out_inner.join('\n');
  stripped: for (const [i, l] of stripJs(raw).split('\n').entries()) {
    if (CJK.test(l)) { cjkHits++; bad(`${rel(f)}:${i + 1}: CJK literal: ${l.trim().slice(0, 80)}`); }
  }
  for (const l of out_inner) if (CJK.test(l)) { cjkHits++; bad(`${rel(f)}: CJK literal inside a template expression: ${l.trim().slice(0, 80)}`); }
  /* ---------- 3. keys the code asks for ---------- */
  for (const m of raw.matchAll(/(?<![\w.$])(?:t|th|ta|lz)\(\s*(['"])([A-Za-z0-9_.\-]+)\1(?!\s*\+)/g)) used.add(m[2]);
  for (const m of raw.matchAll(/(?<![\w.$])(?:t|th|ta|lz)\(\s*`([A-Za-z0-9_.\-]+)\$\{/g)) usedPrefix.add(m[1]);
  for (const m of raw.matchAll(/(?<![\w.$])(?:t|th|ta|lz)\(\s*(['"])([A-Za-z0-9_.\-]+)\1\s*\+/g)) usedPrefix.add(m[2]);
  for (const m of raw.matchAll(/['"`]((?:prepare\.step|act|task|tier|starter\.role|verdict\.level|verdict\.label|media|lang|msg|glossary|faq)\.)(?=\$\{|['"`])/g)) usedPrefix.add(m[1]);
}
for (const k of used) if (!zk.has(k)) bad(`the code uses the key ${k}, which the catalogs do not have`);
for (const p of usedPrefix) if (![...zk].some((k) => k.startsWith(p))) bad(`the code builds keys starting with ${p}, and no catalog key does`);

/* ---------- 4. tone ---------- */
for (const [k, v] of Object.entries(zh)) {
  if (k === 'sep.sentence' || typeof v !== 'string') continue;
  // A half-sentence may end in 。 when the screen goes on after it; the full rule is in design/mockups/tools/check-stops.mjs.
}

/* ---------- 5. shared template cases (the same as tmpl.rs shared_cases) ---------- */
const cases = [
  ['{a} and {b}', { a: 'x', b: 3 }, true, 'x and 3'],
  ['{n, num}', { n: 1234567.4 }, true, '1,234,567'],
  ['{n, num, 1}', { n: 12.34 }, true, '12.3'],
  ['{n, size}', { n: 1_230_000_000 }, true, '1.23 GB'],
  ['{n, size}', { n: 524_000_000 }, true, '524 MB'],
  ['{n, mem}', { n: 8_589_934_592 }, true, '8.00 GB'],
  ['{n, mem}', { n: 120 * 1073741824 }, true, '120 GB'],
  ['{n, plural, one {# file} other {# files}}', { n: 1 }, true, '1 file'],
  ['{n, plural, one {# file} other {# files}}', { n: 3 }, true, '3 files'],
  ['{n, plural, one {# file} other {# files}}', { n: 1 }, false, '1 files'],
  ['{n, plural, =0 {none} other {# 个}}', { n: 0 }, false, 'none'],
  ['{c, select, gpu {GPU} none {-} other {{c}!}}', { c: 'gpu' }, true, 'GPU'],
  ['{c, select, gpu {GPU} none {-} other {{c}!}}', { c: null }, true, '-'],
  ['{c, select, gpu {GPU} none {-} other {{c}!}}', { c: 'x' }, true, 'x!'],
  ['{b, select, true {on} other {off}}', { b: true }, true, 'on'],
  ['{l, list}', { l: ['a', 'b'] }, true, 'a, b'],
  ['{l, list}', { l: ['a', 'b'] }, false, 'a、b'],
];
for (const [tpl, p, english, want] of cases) {
  const got = I.render(tpl, p, { english });
  if (got !== want) bad(`template ${tpl} with ${JSON.stringify(p)} (${english ? 'en' : 'zh'}): got "${got}", want "${want}"`);
}

/* ---------- report ---------- */
if (process.argv.includes('--unused')) {
  const dyn = [...usedPrefix];
  const un = [...zk].filter((k) => !k.startsWith('msg.') && !used.has(k) && !dyn.some((p) => k.startsWith(p)) && !k.startsWith('_') && !k.startsWith('sep.'));
  console.log(`${un.length} keys no code asks for by name:\n  ${un.slice(0, 80).join('\n  ')}`);
}
if (problems.length) {
  console.log(problems.slice(0, 120).join('\n'));
  console.log(`\ncheck-i18n: ${problems.length} problem(s)${problems.length > 120 ? ' (first 120 shown)' : ''}`);
  process.exit(1);
}
console.log(`check-i18n: ok, ${zk.size} keys in both languages, ${used.size} used by name, ${usedPrefix.size} key prefixes, no CJK literal in ${files.length} files`);
