// Writes the updater manifest latest.json for a built setup and checks it against the public key in tauri.conf.json.
// Usage: node tools/make-latest-json.mjs <setup.exe> [<out latest.json>] [--notes "text"]
// The signature is the content of <setup.exe>.sig (made by `tauri build`). The download URL is the release asset of tag v<version>
// in PLINTH_REPO (release-config.env), and the manifest is served from
// https://github.com/<repo>/releases/latest/download/latest.json (upload latest.json as an asset of the release).
// Checks: the manifest fields, the same signature through verify-updater-sig.mjs (minisign, Ed25519 over BLAKE2b-512 of the file, key id of the
// public key in tauri.conf.json), and that the manifest signature is the .sig byte for byte. Exit 1 when any check fails.
// everything this tool prints (and any .txt/.md/.log it writes) goes through scrub(): no user name, workspace path, temp folder or LAN address reaches an evidence file
// (see scrub.mjs; set PLINTH_RAW_LOGS=1 to switch it off)
import './clean-logs.mjs';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
const ni = args.indexOf('--notes');
const notes = ni >= 0 ? args.splice(ni, 2)[1] : 'Plinth 0.1.0: first release.';
const [setup, outArg] = args;
if (!setup) { console.error('usage: node tools/make-latest-json.mjs <setup.exe> [out.json] [--notes "text"]'); process.exit(2); }
const out = outArg || path.join(path.dirname(setup), 'latest.json');
const conf = JSON.parse(readFileSync(path.join(here, '../tauri.conf.json'), 'utf8'));
const cfg = readFileSync(path.join(here, '../release-config.env'), 'utf8');
const repo = (process.env.PLINTH_REPO || (cfg.match(/^PLINTH_REPO=(.*)$/m) || [])[1] || '').trim();
if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) { console.error('PLINTH_REPO is not set to owner/name'); process.exit(2); }
const version = conf.version;
const name = path.basename(setup);
const sig = readFileSync(`${setup}.sig`, 'utf8').trim();
const manifest = {
  version,
  notes,
  pub_date: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
  platforms: {
    'windows-x86_64': { signature: sig, url: `https://github.com/${repo}/releases/download/v${version}/${name}` },
  },
};
writeFileSync(out, JSON.stringify(manifest, null, 2) + '\n');

// ---- check what was written
const results = [];
const check = (n, ok, d = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${n}${d ? '  -- ' + d : ''}`); };
const m = JSON.parse(readFileSync(out, 'utf8'));
const p = m.platforms?.['windows-x86_64'];
check('manifest address it is served from', true, `https://github.com/${repo}/releases/latest/download/latest.json`);
check('version equals tauri.conf.json version', m.version === conf.version, m.version);
check('pub_date is an RFC 3339 time', /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(m.pub_date) && !Number.isNaN(Date.parse(m.pub_date)), m.pub_date);
check('windows-x86_64 entry has a signature and an https url', !!p && /^https:\/\//.test(p.url) && p.signature.length > 100);
check('url is the release asset of tag v' + version, p.url === `https://github.com/${repo}/releases/download/v${version}/${name}`, p.url);
check('manifest signature is the .sig file, byte for byte', p.signature === sig);
const tmp = mkdtempSync(path.join(tmpdir(), 'latest-'));
try {
  const sigCopy = path.join(tmp, `${name}.sig`);
  writeFileSync(sigCopy, p.signature);
  let text = '';
  let ok = false;
  try { text = execFileSync(process.execPath, [path.join(here, 'verify-updater-sig.mjs'), setup, sigCopy], { encoding: 'utf8' }); ok = true; } catch (e) { text = String(e.stdout || e.message); }
  check('signature taken from latest.json verifies against the public key in tauri.conf.json (file, trusted comment, tamper test)', ok && /file signature verifies:\s+true/.test(text) && /trusted comment signature verifies: true/.test(text) && /flipped byte is rejected:\s+true/.test(text));
  console.log(text.trim().split('\n').map((l) => '      ' + l).join('\n'));
  const trusted = (text.match(/file:(\S+)\s+version:(\S+)/) || []);
  check('trusted comment names this file and this version', trusted[1] === name && trusted[2] === version, `${trusted[1]} ${trusted[2]}`);
} finally { rmSync(tmp, { recursive: true, force: true }); }
console.log(`setup size ${statSync(setup).size} bytes; wrote ${out}`);
process.exit(results.every(Boolean) ? 0 : 1);
