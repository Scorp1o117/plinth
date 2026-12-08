// Static check of the installer's language strings (issue #36, point 3): after the NSIS template has been rendered into
// target\release\nsis\x64, no language string the compiled setup ships may still contain a placeholder that never gets a
// value, look like one:
//   {{...}}   a handlebars placeholder, meant to be filled in when the template is rendered;
//   [...]     the shape a translator leaves behind when a version or a name is missing (the Chinese "already installed"
//             page in the report read "版本为 [VERSION]", whose real text was tauri's `$ExistingVersionKind`, the word
//             "older", in a Chinese sentence that needs the version number).
// Compile-time defines (${VERSION}, ${PRODUCTNAME}) are not placeholders: makensis fills those in, and a missing define is
// an error there. Run-time variables ($ExistingVersion, $PlinthInstalledVersion) are filled in when the string is shown.
//
// What is checked is the EFFECTIVE table, not the raw files: a LangString defined twice keeps the last definition, which is
// how makensis builds it. Plinth's own installer\strings.nsh is included after tauri's language files, so it can replace a
// string tauri ships (installer\strings.nsh does that for the four `{{product_name}}` messages).
//
// Usage:
//   node tools/check-installer-strings.mjs                     the rendered installer, else the templates (see below)
//   node tools/check-installer-strings.mjs --require-rendered   fail when there is no rendered installer to check
//   node tools/check-installer-strings.mjs --print <prefix>     also print the strings whose name starts with <prefix>
//   node tools/check-installer-strings.mjs --rendered <dir>     another target\release\nsis\x64
// Exit code 0 when nothing is left, 1 when a placeholder is still there, 2 on a usage error.
//
// Without a rendered installer (a checkout that has not been built, for instance CI) the templates in
// crates\plinth-desktop\installer are checked: each file's own strings, without tauri's language files, which are not in
// the checkout. That catches a placeholder in a string Plinth writes; --require-rendered is what the build evidence uses.
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '../../..');
const templatesDir = path.join(here, '../installer');

// ---- arguments
const args = process.argv.slice(2);
const opt = (name, fallback = '') => { const i = args.indexOf(`--${name}`); return i >= 0 && i + 1 < args.length ? args[i + 1] : fallback; };
const has = (name) => args.includes(`--${name}`);
const renderedDir = path.resolve(opt('rendered', path.join(root, 'target/release/nsis/x64')));
const requireRendered = has('require-rendered');
const printPrefix = opt('print', '');
const unknown = args.filter((a, i) => a.startsWith('--') && !['--rendered', '--require-rendered', '--print'].includes(a) && !(i > 0 && ['--rendered', '--print'].includes(args[i - 1])));
if (unknown.length) { console.error(`check-installer-strings: unknown option ${unknown.join(', ')}`); process.exit(2); }

// NSIS's own include directory (MUI2.nsh includes `Win\COM.nsh` and the like from there). The bundler downloads NSIS into
// %LOCALAPPDATA%\tauri\NSIS-<version>; without it those files are simply not read (they are not ours and hold no strings of
// the setup).
const nsisIncludeDirs = (() => {
  const base = process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'tauri') : '';
  if (!base || !existsSync(base)) return [];
  return readdirSync(base).filter((n) => /^NSIS-/.test(n)).map((n) => path.join(base, n, 'Include')).filter((d) => existsSync(d));
})();

const HANDLEBARS = /\{\{[^{}]*\}\}/g;
const BRACKETS = /\[[A-Za-z_][A-Za-z0-9_ .-]*\]/g;
const LANGSTRING = /^\s*LangString\s+("?)([A-Za-z0-9_]+)\1\s+(\S+)\s+"(.*)"\s*$/;

/** The strings of one file, in the order makensis reads them. */
function stringsIn(file) {
  const text = readFileSync(file, 'utf8').replace(/^\uFEFF/, '');
  const out = [];
  text.split(/\r?\n/).forEach((line, i) => {
    const m = LANGSTRING.exec(line);
    if (m) out.push({ name: m[2], lang: m[3], text: m[4], file, line: i + 1 });
  });
  return out;
}

/** Reads installer.nsi and every file it `!include`s, in order, and returns the effective LangString table. */
function effectiveTable() {
  const nsi = path.join(renderedDir, 'installer.nsi');
  const nsiText = readFileSync(nsi, 'utf8').replace(/^\uFEFF/, '');
  const tauriDir = (/^!define\s+TAURIDIR\s+"([^"]*)"/m.exec(nsiText) || [])[1] || '';
  const table = new Map();
  const languages = [];
  const files = new Set();
  const missing = new Set();
  const defines = new Map();
  let currentLanguage = ''; // `LangString name 0` means the language inserted last

  const walk = (file, depth) => {
    if (depth > 8 || !existsSync(file) || !statSync(file).isFile()) return;
    const real = path.resolve(file);
    if (files.has(real)) return; // a file included twice keeps its first position
    files.add(real);
    const text = readFileSync(real, 'utf8').replace(/^\uFEFF/, '');
    text.split(/\r?\n/).forEach((line, i) => {
      if (/^\s*;/.test(line)) return;
      const def = /^\s*!define\s+([A-Za-z0-9_]+)\s+"([^"]*)"/.exec(line);
      if (def) { defines.set(def[1], def[2]); return; }
      const inc = /^\s*!include\s+"([^"]+)"/.exec(line);
      if (inc) {
        const raw = inc[1].replace(/\$\{TAURIDIR\}/g, tauriDir).replace(/\$\{NSISDIR\}/g, '');
        const target = path.isAbsolute(raw) ? raw : path.join(path.dirname(real), raw);
        const target2 = !existsSync(target) && !path.isAbsolute(raw) ? nsisIncludeDirs.map((d) => path.join(d, raw)).find((p) => existsSync(p)) : '';
        if (target2) walk(target2, depth + 1);
        else if (existsSync(target)) walk(target, depth + 1);
        else missing.add(raw);
        return;
      }
      const lang = /^\s*!insertmacro\s+MUI_LANGUAGE\s+"([^"]+)"/.exec(line);
      if (lang) { currentLanguage = lang[1]; languages.push(lang[1]); return; }
      const m = LANGSTRING.exec(line);
      if (!m) return;
      const langName = /^[0-9]+$/.test(m[3]) ? currentLanguage : m[3].replace(/^\$\{LANG_/, '').replace(/\}$/, '');
      table.set(`${m[2]}\u0000${langName}`, { name: m[2], lang: langName || m[3], text: m[4], file: real, line: i + 1 });
    });
  };
  walk(nsi, 0);
  return { table, languages, files, missing, defines };
}

/** Every template file's own strings (no rendered installer: no tauri language files to merge with). */
function templateTable() {
  const table = new Map();
  const files = new Set();
  if (!existsSync(templatesDir)) return { table, languages: [], files, missing: new Set(), defines: new Map() };
  for (const f of readdirSync(templatesDir).filter((n) => /\.nsh?$/.test(n))) {
    const file = path.join(templatesDir, f);
    files.add(file);
    // a template .nsi has handlebars blocks of its own; only its LangStrings are read, and it has none of its own
    for (const s of stringsIn(file)) {
      const lang = /^[0-9]+$/.test(s.lang) ? `#${s.lang}` : s.lang.replace(/^\$\{LANG_/, '').replace(/\}$/, '');
      table.set(`${s.name}\u0000${lang}`, { ...s, lang });
    }
  }
  return { table, languages: [...new Set([...table.values()].map((s) => s.lang))], files, missing: new Set(), defines: new Map() };
}

// ---- run
const rendered = existsSync(path.join(renderedDir, 'installer.nsi'));
if (!rendered && requireRendered) {
  console.error(`check-installer-strings: no rendered installer at ${renderedDir} (build it first: scripts\\release-build.ps1)`);
  process.exit(2);
}
const { table, languages, files, missing, defines } = rendered ? effectiveTable() : templateTable();
const where = rendered ? path.relative(root, path.join(renderedDir, 'installer.nsi')) : path.relative(root, templatesDir);
// What makensis fills in when it compiles the string (`${VERSION}` and the like), so a printout reads as the setup shows it.
const fill = (s) => s.replace(/\$\{([A-Za-z0-9_]+)\}/g, (m, name) => (defines.has(name) ? defines.get(name) : m));

const problems = [];
for (const s of table.values()) {
  for (const token of [...(s.text.match(HANDLEBARS) || []), ...(s.text.match(BRACKETS) || [])]) {
    problems.push({ ...s, token });
  }
}

console.log(`check-installer-strings: ${rendered ? 'rendered installer' : 'installer templates'}: ${where}`);
console.log(`  files read: ${files.size}${missing.size ? ` (missing and skipped: ${[...missing].join(', ')})` : ''}`);
console.log(`  languages: ${languages.length ? languages.join(', ') : '(none declared)'}`);
console.log(`  language strings (effective, last definition wins): ${table.size}`);

if (printPrefix) {
  const names = [...new Set([...table.values()].map((s) => s.name))].filter((n) => n.startsWith(printPrefix));
  for (const name of names) {
    console.log(`  ${name}:`);
    for (const s of [...table.values()].filter((x) => x.name === name)) {
      console.log(`    [${s.lang}] ${fill(s.text)}`);
    }
  }
}

if (problems.length) {
  console.error(`\n${problems.length} unsubstituted placeholder${problems.length === 1 ? '' : 's'}:`);
  for (const p of problems) {
    console.error(`  ${path.relative(root, p.file)}:${p.line}  ${p.name} [${p.lang}]: ${p.token}  --  ${fill(p.text)}`);
  }
  process.exit(1);
}
console.log(`  no unsubstituted {{...}} or [...] placeholder in any language string`);
process.exit(0);
