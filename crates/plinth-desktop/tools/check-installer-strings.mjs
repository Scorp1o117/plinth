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

// ---- the non-interactive downgrade refusal (issue #36, review point 1)
//
// A silent setup (`/S`) runs no page functions, so the refusal has to be in `.onInit`, and it must not sit inside
// an `!if "${ALLOWDOWNGRADES}"` block (tauri's default is true, which is how a `/S` run could replace a newer
// Plinth). This is checked on the same file the strings are read from: the rendered installer, or the template.
const nsiFile = rendered ? path.join(renderedDir, 'installer.nsi') : path.join(templatesDir, 'installer.nsi');
const onInitProblems = [];
{
  const rel = path.relative(root, nsiFile);
  if (!existsSync(nsiFile)) {
    onInitProblems.push(`${rel}: not found, so the non-interactive downgrade refusal cannot be checked`);
  } else {
    const lines = readFileSync(nsiFile, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
    const start = lines.findIndex((l) => /^\s*Function\s+\.onInit\s*$/.test(l));
    const end = start < 0 ? -1 : lines.findIndex((l, i) => i > start && /^\s*FunctionEnd\s*$/.test(l));
    if (start < 0 || end < 0) {
      onInitProblems.push(`${rel}: no Function .onInit to check`);
    } else {
      const body = lines.slice(start, end + 1);
      // Preprocessor conditionals active at each line; `!else` keeps the level and adds its own expression.
      const active = [];
      const depth = [];
      for (const line of body) {
        const t = line.trim();
        if (/^;/.test(t)) { depth.push([...active]); continue; }
        if (/^!(ifdef|ifndef|ifmacrodef|if)\b/.test(t)) {
          active.push(t);
          depth.push([...active]);
          continue;
        }
        if (/^!elseif\b/.test(t)) { if (active.length) active[active.length - 1] = t; depth.push([...active]); continue; }
        if (/^!else\b/.test(t)) { depth.push([...active]); continue; }
        if (/^!endif\b/.test(t)) { active.pop(); depth.push([...active]); continue; }
        depth.push([...active]);
      }
      const at = body.findIndex((l) => /\$\{If\}\s+\$VersionCompareResult\s*=\s*-1/.test(l));
      if (at < 0) {
        onInitProblems.push(`${rel}: .onInit has no \${If} \$VersionCompareResult = -1 branch`);
      } else {
        const near = body.slice(at, at + 12).join('\n');
        if (!/SetErrorLevel\s+1\b/.test(near) || !/^\s*Quit\s*$/m.test(near)) {
          onInitProblems.push(`${rel}:${start + at + 1}: the -1 branch does not stop the setup (SetErrorLevel 1 and Quit)`);
        }
        const conditions = depth[at] || [];
        const guarded = conditions.filter((c) => /ALLOWDOWNGRADES/.test(c));
        if (guarded.length) {
          onInitProblems.push(`${rel}:${start + at + 1}: the downgrade refusal is inside a preprocessor conditional (${guarded.join(' / ')}); silent runs would replace a newer installation when it is off`);
        }
        // /S, /P and /P /UPDATE must all reach it: the enclosing LogicLib condition names the three modes.
        const back = body.slice(Math.max(0, at - 18), at + 1).join('\n');
        const missingModes = [['${Silent}', 'silent'], ['$PassiveMode', 'passive (/P)'], ['$UpdateMode', '/UPDATE']]
          .filter(([token]) => !back.includes(token))
          .map(([, name]) => name);
        if (missingModes.length) {
          onInitProblems.push(`${rel}:${start + at + 1}: the downgrade refusal does not cover ${missingModes.join(', ')}`);
        }
      }
    }
  }
}

if (problems.length) {
  console.error(`\n${problems.length} unsubstituted placeholder${problems.length === 1 ? '' : 's'}:`);
  for (const p of problems) {
    console.error(`  ${path.relative(root, p.file)}:${p.line}  ${p.name} [${p.lang}]: ${p.token}  --  ${fill(p.text)}`);
  }
}
if (onInitProblems.length) {
  console.error(`\n${onInitProblems.length} problem${onInitProblems.length === 1 ? '' : 's'} in the non-interactive downgrade refusal:`);
  for (const p of onInitProblems) console.error(`  ${p}`);
}
if (problems.length || onInitProblems.length) process.exit(1);
console.log(`  no unsubstituted {{...}} or [...] placeholder in any language string`);
console.log('  .onInit refuses a non-interactive run over a newer installation (silent, passive, /UPDATE), outside ALLOWDOWNGRADES');
process.exit(0);
