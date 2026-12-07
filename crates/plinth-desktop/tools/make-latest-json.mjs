// Writes the updater manifest latest.json for a built setup and checks it against the public key in tauri.conf.json.
// Usage: node tools/make-latest-json.mjs <setup.exe> [<out latest.json>] [--notes "text"] [--version <semver>] [--conf <tauri.conf.json>]
// The signature is the content of <setup.exe>.sig (made by `tauri build`). The download URL is the release asset of tag v<version>
// in PLINTH_REPO (release-config.env), and the manifest is served from
// https://github.com/<repo>/releases/latest/download/latest.json (upload latest.json as an asset of the release).
// The version is the one in the setup file name (Plinth_<version>_x64-setup.exe), or --version. With --version it must equal the file name;
// without it the version must also equal tauri.conf.json (the build had no override). In both cases it must be a plain semver
// (tools/version-lib.mjs) and the trusted comment inside the .sig must name this file and this version.
// --conf reads productName, version and the public key from another tauri.conf.json (the tests use a key pair they generate).
// Checks: the manifest fields, the same signature through verify-updater-sig.mjs (minisign, Ed25519 over BLAKE2b-512 of the file, key id of the
// public key in tauri.conf.json), and that the manifest signature is the .sig byte for byte. Exit 1 when any check fails; then no
// latest.json is written (an older one is left alone, so delete it first). Exit 2 for bad arguments.
// everything this tool prints (and any .txt/.md/.log it writes) goes through scrub(): no user name, workspace path, temp folder or LAN address reaches an evidence file
// (see scrub.mjs; set PLINTH_RAW_LOGS=1 to switch it off)
import './clean-logs.mjs';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { versionFromInstallerName, versionProblem } from './version-lib.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const usage = 'usage: node tools/make-latest-json.mjs <setup.exe> [out.json] [--notes "text"] [--version <semver>] [--conf <tauri.conf.json>]';
const args = process.argv.slice(2);
const flag = (name) => {
  const i = args.indexOf(name);
  if (i < 0) return undefined;
  const v = args.splice(i, 2)[1];
  if (v === undefined || v.startsWith('--')) { console.error(`${name} needs a value\n${usage}`); process.exit(2); }
  return v;
};
const notesArg = flag('--notes');
const versionArg = flag('--version');
const confArg = flag('--conf');
const [setup, outArg] = args;
if (!setup || args.length > 2 || args.some((a) => a.startsWith('--'))) { console.error(usage); process.exit(2); }
const out = outArg || path.join(path.dirname(setup), 'latest.json');
const confPath = confArg ? path.resolve(confArg) : path.join(here, '../tauri.conf.json');
const conf = JSON.parse(readFileSync(confPath, 'utf8'));
const cfg = readFileSync(path.join(here, '../release-config.env'), 'utf8');
const repo = (process.env.PLINTH_REPO || (cfg.match(/^PLINTH_REPO=(.*)$/m) || [])[1] || '').trim();
if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) { console.error('PLINTH_REPO is not set to owner/name'); process.exit(2); }
const name = path.basename(setup);
const nameVersion = versionFromInstallerName(name, conf.productName || 'Plinth');
if (versionArg !== undefined) {
  const bad = versionProblem(versionArg);
  if (bad) { console.error(`--version: ${bad}`); process.exit(2); }
}
const version = versionArg ?? nameVersion;
if (!version) { console.error(`the installer name "${name}" does not look like ${conf.productName || 'Plinth'}_<version>_x64-setup.exe; give --version`); process.exit(2); }
const bad = versionProblem(version);
if (bad) { console.error(`version taken from the installer name: ${bad}`); process.exit(2); }
const notes = notesArg ?? (version === '0.1.0' ? 'Plinth 0.1.0: first release.' : `Plinth ${version}`);
let sig;
try { sig = readFileSync(`${setup}.sig`, 'utf8').trim(); } catch (e) { console.error(`cannot read the signature file ${setup}.sig: ${e.message}`); process.exit(1); }
const manifest = {
  version,
  notes,
  pub_date: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
  platforms: {
    'windows-x86_64': { signature: sig, url: `https://github.com/${repo}/releases/download/v${version}/${name}` },
  },
};

// ---- check before anything is written
const results = [];
const check = (n, ok, d = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${n}${d ? '  -- ' + d : ''}`); };
const m = JSON.parse(JSON.stringify(manifest));
const p = m.platforms?.['windows-x86_64'];
check('manifest address it is served from', true, `https://github.com/${repo}/releases/latest/download/latest.json`);
check('version is a plain semver (0.1.0-rc.5 is below 0.1.0)', !versionProblem(m.version), m.version);
check('version equals the one in the installer file name', nameVersion === m.version, `${name} -> ${nameVersion}`);
if (versionArg === undefined) check('version equals tauri.conf.json version', m.version === conf.version, `${m.version} / ${conf.version}`);
else console.log(`INFO  version given with --version: ${versionArg}; tauri.conf.json in the checkout says ${conf.version} (the build used a temporary override, so they may differ)`);
check('pub_date is an RFC 3339 time', /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(m.pub_date) && !Number.isNaN(Date.parse(m.pub_date)), m.pub_date);
check('windows-x86_64 entry has a signature and an https url', !!p && /^https:\/\//.test(p.url) && p.signature.length > 100);
check('url is the release asset of tag v' + m.version, p.url === `https://github.com/${repo}/releases/download/v${m.version}/${name}`, p.url);
check('manifest signature is the .sig file, byte for byte', p.signature === sig);
const tmp = mkdtempSync(path.join(tmpdir(), 'latest-'));
try {
  const sigCopy = path.join(tmp, `${name}.sig`);
  writeFileSync(sigCopy, p.signature);
  let text = '';
  let ok = false;
  try { text = execFileSync(process.execPath, [path.join(here, 'verify-updater-sig.mjs'), setup, sigCopy, '--conf', confPath], { encoding: 'utf8' }); ok = true; } catch (e) { text = String(e.stdout || e.message); }
  check('signature taken from latest.json verifies against the public key in tauri.conf.json (file, trusted comment, tamper test)', ok && /file signature verifies:\s+true/.test(text) && /trusted comment signature verifies: true/.test(text) && /flipped byte is rejected:\s+true/.test(text));
  console.log(text.trim().split('\n').map((l) => '      ' + l).join('\n'));
  const trusted = (text.match(/file:(\S+)\s+version:(\S+)/) || []);
  check('trusted comment in the .sig names this file', trusted[1] === name, `${trusted[1]}`);
  check('trusted comment in the .sig names this version', trusted[2] === m.version, `${trusted[2]}`);
} finally { rmSync(tmp, { recursive: true, force: true }); }
if (results.every(Boolean)) {
  writeFileSync(out, JSON.stringify(manifest, null, 2) + '\n');
  check('latest.json on disk is the manifest that was checked', JSON.stringify(JSON.parse(readFileSync(out, 'utf8'))) === JSON.stringify(manifest));
  console.log(`setup size ${statSync(setup).size} bytes; wrote ${out}`);
} else {
  console.log('a check failed: latest.json was NOT written');
}
process.exit(results.every(Boolean) ? 0 : 1);