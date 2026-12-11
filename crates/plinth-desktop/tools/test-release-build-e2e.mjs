// End-to-end test of scripts/release-build.ps1 with a version override, in a throw-away git repository, with a FAKE cargo and a FAKE tauri
// (small scripts that record which versions they saw and write a fake installer signed with a key pair generated here).
// No real build, no cargo, no real key. It shows: the three files carry the version while the build tools run, the setup name and latest.json
// carry it, and afterwards the files are byte for byte what they were (also when the build fails) and git status is clean.
// Run:  node --test tools/test-release-build-e2e.mjs      (from crates/plinth-desktop; needs pwsh and git)
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { compareVersions } from './version-lib.mjs';
import { makeKeyPair, pubkeyForConf } from './updater-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const real = path.resolve(here, '../../..');
const scratchRoot = path.join(real, 'target/test-tmp');
mkdirSync(scratchRoot, { recursive: true });
const scratch = mkdtempSync(path.join(scratchRoot, 'rb-'));
process.env.TMP = process.env.TEMP = scratch;
after(() => rmSync(scratch, { recursive: true, force: true }));

const repo = path.join(scratch, 'repo');
const secrets = path.join(scratch, 'secrets');
const fakebin = path.join(scratch, 'fakebin');
const desktop = path.join(repo, 'crates/plinth-desktop');
const nsis = path.join(repo, 'target/release/bundle/nsis');
const watched = ['Cargo.toml', 'Cargo.lock', 'crates/plinth-desktop/tauri.conf.json'];
const key = makeKeyPair();
const sha = (f) => createHash('sha256').update(readFileSync(f)).digest('hex');
const put = (rel, text) => { const f = path.join(repo, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, text); };
const git = (...a) => spawnSync('git', a, { cwd: repo, encoding: 'utf8' });
const lines = (f) => readFileSync(f, 'utf8').split('\n');
let original;

// What the fake tools record about the three files at the moment they run.
const SNAP = `
import { copyFileSync, mkdirSync } from 'node:fs';
export function snapshot(root, tag) {
  const d = root + '/target/seen-' + tag; mkdirSync(d, { recursive: true });
  copyFileSync(root + '/Cargo.toml', d + '/Cargo.toml'); copyFileSync(root + '/Cargo.lock', d + '/Cargo.lock'); copyFileSync(root + '/crates/plinth-desktop/tauri.conf.json', d + '/tauri.conf.json');
  return d;
}
`;
const FAKE_CARGO = `
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { snapshot } from './snap.mjs';
const root = process.cwd();
const tag = (process.env.FAKE_TAG || 'x') + '-cargo';
snapshot(root, tag);
appendFileSync(root + '/target/seen-' + tag + '/args.txt', process.argv.slice(2).join(' ') + '\\n');
if (process.env.FAKE_CARGO_FAIL) { console.error('fake cargo: failing on purpose'); process.exit(1); }
mkdirSync(root + '/target/release', { recursive: true });
writeFileSync(root + '/target/release/plinth.exe', 'fake plinth.exe');
`;
const FAKE_TAURI = `
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { snapshot } from './tools/snap.mjs';
import { fakeInstaller, keyPairFrom, signBytes, trustedComment } from './tools/updater-fixture.mjs';
const root = process.cwd() + '/../..';
snapshot(root, (process.env.FAKE_TAG || 'x') + '-tauri');
if (process.env.FAKE_TAURI_FAIL) { console.error('fake tauri: failing on purpose'); process.exit(1); }
const conf = JSON.parse(readFileSync('tauri.conf.json', 'utf8'));
const name = conf.productName + '_' + conf.version + '_x64-setup.exe';
const dir = root + '/target/release/bundle/nsis'; mkdirSync(dir, { recursive: true });
const bytes = fakeInstaller(conf.version);
writeFileSync(dir + '/' + name, bytes);
const kp = keyPairFrom(process.env.TAURI_SIGNING_PRIVATE_KEY.trim(), process.env.FAKE_KEY_ID, process.env.FAKE_KEY_RAW);
if (process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD !== 'pw') throw new Error('password was not passed');
writeFileSync(dir + '/' + name + '.sig', signBytes(kp, bytes, trustedComment(name, conf.version)));
`;

before(() => {
  mkdirSync(repo, { recursive: true });
  for (const f of ['Cargo.toml', 'Cargo.lock']) copyFileSync(path.join(real, f), path.join(repo, f));
  const conf = JSON.parse(readFileSync(path.join(real, 'crates/plinth-desktop/tauri.conf.json'), 'utf8'));
  conf.plugins.updater.pubkey = pubkeyForConf(key);
  put('crates/plinth-desktop/tauri.conf.json', JSON.stringify(conf, null, 2).replace(/\n/g, '\r\n') + '\r\n'); // CRLF, as the checkout on Windows has
  put('.gitignore', 'target/\nnode_modules/\n');
  copyFileSync(path.join(real, 'crates/plinth-desktop/release-config.env'), path.join(desktop, 'release-config.env'));
  put('crates/plinth-desktop/scripts-env.ps1', '# fake: no MSVC needed\n');
  put('crates/plinth-desktop/gen/schema.json', '{}\n');
  for (const f of ['make-latest-json.mjs', 'verify-updater-sig.mjs', 'version-lib.mjs', 'updater-fixture.mjs', 'clean-logs.mjs', 'scrub.mjs']) { mkdirSync(path.join(desktop, 'tools'), { recursive: true }); copyFileSync(path.join(here, f), path.join(desktop, 'tools', f)); }
  mkdirSync(path.join(repo, 'scripts/test-release'), { recursive: true });
  copyFileSync(path.join(real, 'scripts/release-build.ps1'), path.join(repo, 'scripts/release-build.ps1'));
  for (const f of readdirSync(path.join(real, 'scripts/test-release'))) copyFileSync(path.join(real, 'scripts/test-release', f), path.join(repo, 'scripts/test-release', f));
  // fakes
  mkdirSync(fakebin, { recursive: true });
  writeFileSync(path.join(fakebin, 'snap.mjs'), SNAP);
  put('crates/plinth-desktop/tools/snap.mjs', SNAP);
  writeFileSync(path.join(fakebin, 'fake-cargo.mjs'), FAKE_CARGO);
  writeFileSync(path.join(fakebin, 'cargo.cmd'), '@echo off\r\nnode "%~dp0fake-cargo.mjs" %*\r\n');
  put('crates/plinth-desktop/fake-tauri.mjs', FAKE_TAURI);
  put('crates/plinth-desktop/node_modules/.bin/tauri.cmd', '@echo off\r\nnode "%CD%\\fake-tauri.mjs" %*\r\n');
  mkdirSync(secrets, { recursive: true });
  writeFileSync(path.join(secrets, 'plinth-updater.key'), key.privateDerBase64);
  writeFileSync(path.join(secrets, 'plinth-updater.key.password.txt'), 'pw\n');
  git('init', '-q'); git('config', 'user.email', 't@example.org'); git('config', 'user.name', 'test'); git('config', 'core.autocrlf', 'false');
  git('add', '-A'); const c = git('commit', '-q', '-m', 'fixture'); assert.equal(c.status, 0, c.stderr);
  original = Object.fromEntries(watched.map((f) => [f, readFileSync(path.join(repo, f))]));
  assert.equal(git('status', '--porcelain').stdout.trim(), '');
});

function build(args, env = {}) {
  const r = spawnSync('pwsh', ['-NoProfile', '-File', path.join(repo, 'scripts/release-build.ps1'), '-SecretsDir', secrets, ...args], {
    cwd: repo, encoding: 'utf8', env: { ...process.env, PATH: `${fakebin}${path.delimiter}${process.env.PATH}`, FAKE_KEY_ID: key.keyId.toString('hex'), FAKE_KEY_RAW: key.raw.toString('hex'), ...env },
  });
  return { code: r.status, out: `${r.stdout}\n${r.stderr}`.replace(/\x1b\[[0-9;]*m/g, '') };
}
const restored = () => watched.every((f) => Buffer.compare(readFileSync(path.join(repo, f)), original[f]) === 0) && git('status', '--porcelain').stdout.trim() === '';
/** Line numbers that differ between what a fake tool saw and the original. */
const changedLines = (tag, rel, orig) => { const a = lines(path.join(repo, 'target', `seen-${tag}`, path.basename(rel))), b = orig.toString('utf8').split('\n'); assert.equal(a.length, b.length); return a.map((l, i) => (l === b[i] ? null : l)).filter((l) => l !== null); };
/** The version the fixture checkout carries (copied from this repo), so the plain build is checked against whatever release is current. */
const checkoutVersion = () => JSON.parse(readFileSync(path.join(repo, 'crates/plinth-desktop/tauri.conf.json'), 'utf8')).version;

describe('release-build.ps1 with fake cargo and fake tauri', () => {
  test('plain build (no -Version): the checkout version everywhere, no file touched, no test wording', () => {
    const v = checkoutVersion();
    const r = build([], { FAKE_TAG: 'plain' });
    assert.equal(r.code, 0, r.out);
    for (const t of ['plain-cargo', 'plain-tauri']) for (const f of watched) assert.equal(changedLines(t, f, original[f]).length, 0, `${t} ${f}`);
    assert.ok(existsSync(path.join(nsis, `Plinth_${v}_x64-setup.exe`)));
    const m = JSON.parse(readFileSync(path.join(nsis, 'latest.json'), 'utf8'));
    assert.equal(m.version, v);
    assert.equal(m.notes, `Plinth ${v}`);
    assert.ok(!existsSync(path.join(nsis, 'release-notes.md')));
    assert.ok(restored());
  });

  let rc4Sha;
  test('notes from docs/release-notes-<version>.md go through a file under target\\: 60 KB, more than a command line carries, reach latest.json', () => {
    // 0.1.7's notes are 60,424 bytes; as one --notes argument that was over the Windows limit, after the setup had been signed.
    const v = checkoutVersion();
    const notes = Array.from({ length: 900 }, (_, i) => `## Section ${i + 1}\n\n- a release note line for ${v}, number ${i + 1}\n- 第 ${i + 1} 条中文说明`).join('\n\n');
    assert.ok(notes.length > 60000, `the notes are ${notes.length} bytes`);
    put(`docs/release-notes-${v}.md`, notes);
    const r = build([], { FAKE_TAG: 'notes-file' });
    assert.equal(r.code, 0, r.out);
    const m = JSON.parse(readFileSync(path.join(nsis, 'latest.json'), 'utf8'));
    assert.equal(m.version, v);
    assert.equal(m.notes, notes.trim());
    assert.ok(!existsSync(path.join(repo, `target/latest-notes-${v}.txt`)), 'the temporary notes file is removed afterwards');
    rmSync(path.join(repo, 'docs'), { recursive: true, force: true });
    assert.ok(restored());
  });
  test('-Version 0.1.0-rc.4 -TestRelease: the tools see the override, the outputs carry it, the repo is back as it was', () => {
    const r = build(['-Version', '0.1.0-rc.4', '-TestRelease'], { FAKE_TAG: 'rc4' });
    assert.equal(r.code, 0, r.out);
    // while cargo and tauri ran: exactly the version lines changed (1 in Cargo.toml, every plinth-* Cargo.lock entry, 1 in tauri.conf.json)
    for (const t of ['rc4-cargo', 'rc4-tauri']) {
      assert.deepEqual(changedLines(t, 'Cargo.toml', original['Cargo.toml']).map((l) => l.replace(/\r$/, '')), ['version = "0.1.0-rc.4"']);
      const lock = changedLines(t, 'Cargo.lock', original['Cargo.lock']);
      const lockEntries = (original['Cargo.lock'].toString('utf8').match(/^name = "plinth-/gm) || []).length;
      assert.equal(lock.length, lockEntries, `${t} Cargo.lock has ${lockEntries} plinth-* entries`);
      assert.ok(lock.every((l) => l.replace(/\r$/, '') === 'version = "0.1.0-rc.4"'));
      const cf = changedLines(t, 'tauri.conf.json', original['crates/plinth-desktop/tauri.conf.json']);
      assert.equal(cf.length, 1);
      assert.match(cf[0], /"version": "0\.1\.0-rc\.4",/);
    }
    // the outputs
    const name = 'Plinth_0.1.0-rc.4_x64-setup.exe';
    assert.ok(existsSync(path.join(nsis, name)) && existsSync(path.join(nsis, `${name}.sig`)));
    const m = JSON.parse(readFileSync(path.join(nsis, 'latest.json'), 'utf8'));
    assert.equal(m.version, '0.1.0-rc.4');
    assert.equal(m.platforms['windows-x86_64'].url, `https://github.com/Scorp1o117/plinth/releases/download/v0.1.0-rc.4/${name}`);
    assert.match(m.notes, /TEST BUILD 0\.1\.0-rc\.4.*NOT the 0\.1\.0 release/s);
    assert.match(m.notes, /测试版本 0\.1\.0-rc\.4.*不是 0\.1\.0 正式版/s);
    const notes = readFileSync(path.join(nsis, 'release-notes.md'), 'utf8');
    rc4Sha = sha(path.join(nsis, name));
    assert.match(notes, /This is a test build/);
    assert.match(notes, /这是一个测试版本/);
    assert.ok(notes.includes(rc4Sha) && notes.includes(`\`${name}\``) && notes.includes('`v0.1.0-rc.4`'), 'sha, file name and tag are in the notes');
    assert.ok(!notes.includes('{{'), 'no placeholder left');
    assert.match(r.out, /version files restored/);
    assert.ok(restored(), 'files are byte for byte as before, git status clean');
  });

  test('then 0.1.0-rc.5 from the same source: its own files, rc.4 files untouched, rc.4 < rc.5 < 0.1.0', () => {
    const r = build(['-Version', '0.1.0-rc.5', '-TestRelease'], { FAKE_TAG: 'rc5' });
    assert.equal(r.code, 0, r.out);
    const m = JSON.parse(readFileSync(path.join(nsis, 'latest.json'), 'utf8'));
    assert.equal(m.version, '0.1.0-rc.5');
    assert.ok(existsSync(path.join(nsis, 'Plinth_0.1.0-rc.5_x64-setup.exe')));
    assert.equal(sha(path.join(nsis, 'Plinth_0.1.0-rc.4_x64-setup.exe')), rc4Sha);
    assert.ok(compareVersions('0.1.0-rc.4', '0.1.0-rc.5') < 0 && compareVersions('0.1.0-rc.5', '0.1.0') < 0);
    assert.ok(restored());
  });

  test('the build fails (fake cargo): the files are restored and the script fails', () => {
    const r = build(['-Version', '0.1.0-rc.6'], { FAKE_TAG: 'fail1', FAKE_CARGO_FAIL: '1' });
    assert.notEqual(r.code, 0);
    assert.match(r.out, /cargo build -p plinth-cli failed/);
    assert.ok(restored(), 'restored after the failure');
    assert.equal(changedLines('fail1-cargo', 'Cargo.toml', original['Cargo.toml']).length, 1, 'the override had been applied when cargo ran');
  });

  test('tauri fails after cargo: restored too, and the older latest.json and release-notes.md are gone (also when the build fails)', () => {
    writeFileSync(path.join(nsis, 'latest.json'), '{"old":true}'); writeFileSync(path.join(nsis, 'release-notes.md'), 'old'); // as left by an earlier build
    const r = build(['-Version', '0.1.0-rc.7'], { FAKE_TAG: 'fail2', FAKE_TAURI_FAIL: '1' });
    assert.notEqual(r.code, 0);
    assert.match(r.out, /tauri build failed/);
    assert.ok(restored());
    assert.ok(!existsSync(path.join(nsis, 'latest.json')) && !existsSync(path.join(nsis, 'release-notes.md')), 'no stale manifest left to upload');
  });

  test('uncommitted change in one of the three files: refused before anything runs, and the change is NOT reverted', () => {
    const f = path.join(repo, 'Cargo.toml');
    const mine = Buffer.concat([original['Cargo.toml'], Buffer.from('# my edit\r\n')]);
    writeFileSync(f, mine);
    const seenBefore = existsSync(path.join(repo, 'target/seen-dirty-cargo'));
    const r = build(['-Version', '0.1.0-rc.8'], { FAKE_TAG: 'dirty' });
    assert.notEqual(r.code, 0);
    assert.match(r.out, /uncommitted changes/);
    assert.match(r.out, /M Cargo\.toml/);
    assert.ok(!seenBefore && !existsSync(path.join(repo, 'target/seen-dirty-cargo')), 'cargo was never started');
    assert.equal(Buffer.compare(readFileSync(f), mine), 0, 'my edit is still there');
    const d = build(['-DryRun', '-Version', '0.1.0-rc.8']);
    assert.notEqual(d.code, 0, 'a dry run reports the same refusal');
    assert.match(d.out, /uncommitted changes/);
    // without -Version the script does not care about those files (as before)
    const p = build([], { FAKE_TAG: 'dirty-plain' });
    assert.equal(p.code, 0, p.out);
    writeFileSync(f, original['Cargo.toml']);
    assert.ok(restored());
  });
});