// Fails when a committed evidence, proof log or document still holds a private detail of the machine it was made on:
// a LAN or tailnet address, a Windows user name in a path, a workspace path, a folder on D:, this PC's name, or the temp folder.
// Usage: node tools/check-evidence.mjs            (from anywhere inside the repository)
// It runs the same rules that `scrub.mjs` applies to everything the proof tools write (see there), over every tracked text file under
// docs/, the proof screenshots folders, the READMEs, SECURITY.md and skills/. The documented example folder `D:\Plinth` is allowed.
// Source code, tests and the tools themselves are not checked: they hold fixtures and placeholders on purpose.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { leaks } from './scrub.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { cwd: here, encoding: 'utf8' }).trim();
const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 }).split('\0').filter(Boolean);

const TEXT = /\.(txt|md|json|log|yml|yaml)$/i;
const IN_SCOPE = [/^docs\//, /^crates\/plinth-desktop\/screenshots\//, /^README\.md$/i, /^SECURITY\.md$/i, /^skills\//, /^\.github\//, /^crates\/[^/]+\/README\.md$/i];
// not evidence: third-party license texts and lock files hold numbers that look like addresses
const SKIP = [/THIRD-PARTY-NOTICES/i, /package-lock\.json$/i, /^crates\/plinth-desktop\/licenses\//];

const files = tracked.filter((f) => TEXT.test(f) && IN_SCOPE.some((r) => r.test(f)) && !SKIP.some((r) => r.test(f)));
let n = 0;
for (const f of files) {
  for (const [no, line] of leaks(readFileSync(path.join(root, f), 'utf8'))) {
    n++;
    console.log(`${f}:${no}: ${line.slice(0, 160)}`);
  }
}
console.log(n ? `${n} line(s) in ${files.length} file(s) still hold a private detail. Run: node tools/scrub.mjs --write <file>` : `check-evidence: ${files.length} file(s) clean`);
process.exit(n ? 1 : 0);
