// Tests for tools/make-latest-json.mjs and tools/version-lib.mjs. No cargo, no real key: every signature is made here with a key pair
// generated for the test, and the tool is pointed at a tauri.conf.json that carries that test public key (--conf).
// Run:  node --test tools/test-make-latest-json.mjs      (from crates/plinth-desktop)
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { compareVersions, parseVersion, versionFromInstallerName, versionProblem } from './version-lib.mjs';
import { fakeInstaller, makeKeyPair, pubkeyForConf, signBytes, trustedComment } from './updater-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const tool = path.join(here, 'make-latest-json.mjs');
const realConfPath = path.join(here, '../tauri.conf.json');
// Keep every temporary file on the drive of the checkout (target/ is git-ignored).
const scratchRoot = path.join(here, '../../../target/test-tmp');
mkdirSync(scratchRoot, { recursive: true });
const scratch = mkdtempSync(path.join(scratchRoot, 'latest-json-'));
process.env.TMP = process.env.TEMP = process.env.TMPDIR = scratch;
after(() => rmSync(scratch, { recursive: true, force: true }));

const key = makeKeyPair();
const foreign = makeKeyPair();
const realConf = JSON.parse(readFileSync(realConfPath, 'utf8'));
let n = 0;

/** Lays out installer + .sig + a conf with the test key; returns what the tool needs. Options change one thing at a time. */
function scenario({ fileVersion = '0.1.0-rc.5', sigVersion = fileVersion, sigFile, confVersion = '0.1.0', signer = key, installerSeed = 'a', signedSeed = installerSeed, fileName } = {}) {
  const dir = path.join(scratch, `s${++n}`);
  mkdirSync(dir, { recursive: true });
  const name = fileName ?? `Plinth_${fileVersion}_x64-setup.exe`;
  const setup = path.join(dir, name);
  writeFileSync(setup, fakeInstaller(installerSeed));
  writeFileSync(`${setup}.sig`, signBytes(signer, fakeInstaller(signedSeed), trustedComment(sigFile ?? name, sigVersion)));
  const conf = path.join(dir, 'tauri.conf.json');
  const c = JSON.parse(JSON.stringify(realConf));
  c.version = confVersion;
  c.plugins.updater.pubkey = pubkeyForConf(key);
  writeFileSync(conf, JSON.stringify(c, null, 2));
  return { dir, setup, conf, out: path.join(dir, 'latest.json'), name };
}
function run(s, extra = [], { useConf = true } = {}) {
  const r = spawnSync(process.execPath, [tool, s.setup, s.out, ...(useConf ? ['--conf', s.conf] : []), ...extra], { encoding: 'utf8', env: { ...process.env, PLINTH_REPO: 'test-owner/test-repo' } });
  return { code: r.status, out: `${r.stdout}${r.stderr}`, json: existsSync(s.out) ? JSON.parse(readFileSync(s.out, 'utf8')) : null };
}

describe('version rules', () => {
  test('accepted versions', () => {
    for (const v of ['0.1.0', '0.1.0-rc.4', '0.1.0-rc.5', '1.2.3-alpha', '1.0.0-0.3.7', '1.0.0-x.7.z.92', '65535.65535.65535', '0.0.1-rc-1'])
      assert.equal(versionProblem(v), '', v);
  });
  test('refused versions, with a reason', () => {
    const bad = { '': 'empty', 'v0.1.0': 'starts with "v"', '0.1': 'not a version', '0.1.0.0': 'not a version', '01.0.0': 'not a version', '0.1.0-': 'not a version', '0.1.0-rc.04': 'not a version', '0.1.0-rc..4': 'not a version', '0.1.0+build.5': 'build metadata', '0.1.0-rc.4+x': 'build metadata', '65536.0.0': 'not a version', 'rc.4': 'not a version', '0.1.0 rc.4': 'not a version', '0.1.0\n': 'not a version', '0.1.0-rc/4': 'not a version', [`0.1.0-${'x'.repeat(70)}`]: 'not a version' };
    for (const [v, why] of Object.entries(bad)) assert.match(versionProblem(v), new RegExp(why), JSON.stringify(v));
    assert.ok(parseVersion('0.1.0-rc.4') && !parseVersion('0.1'));
  });
  test('order: 0.1.0-rc.4 < 0.1.0-rc.5 < 0.1.0 (what the updater compares)', () => {
    const order = ['0.1.0-alpha', '0.1.0-alpha.1', '0.1.0-beta', '0.1.0-rc.1', '0.1.0-rc.4', '0.1.0-rc.5', '0.1.0-rc.9', '0.1.0-rc.10', '0.1.0', '0.1.1', '0.2.0-rc.1', '0.2.0', '1.0.0'];
    for (let i = 0; i < order.length; i++) for (let j = 0; j < order.length; j++) assert.equal(Math.sign(compareVersions(order[i], order[j])), Math.sign(i - j), `${order[i]} vs ${order[j]}`);
    assert.ok(compareVersions('0.1.0-rc.4', '0.1.0-rc.5') < 0 && compareVersions('0.1.0-rc.5', '0.1.0') < 0);
    assert.throws(() => compareVersions('1', '1.0.0'));
  });
  test('the version in a setup name', () => {
    assert.equal(versionFromInstallerName('Plinth_0.1.0-rc.5_x64-setup.exe'), '0.1.0-rc.5');
    assert.equal(versionFromInstallerName('Plinth_0.1.0_x64-setup.exe'), '0.1.0');
    assert.equal(versionFromInstallerName('Plinth-0.1.0-setup.exe'), null);
    assert.equal(versionFromInstallerName('Other_0.1.0_x64-setup.exe'), null);
  });
});

describe('make-latest-json.mjs', () => {
  test('version taken from the installer name (no flag), conf version equal: written, tag and url carry the version', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5', confVersion: '0.1.0-rc.5' });
    const r = run(s);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.version, '0.1.0-rc.5');
    assert.equal(r.json.platforms['windows-x86_64'].url, 'https://github.com/test-owner/test-repo/releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_x64-setup.exe');
    assert.equal(r.json.platforms['windows-x86_64'].signature, readFileSync(`${s.setup}.sig`, 'utf8').trim());
    assert.doesNotMatch(r.out, /FAIL/);
  });
  test('--version equal to the installer name: written, even though the checkout conf says 0.1.0 (the build used an override)', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.4', confVersion: '0.1.0' });
    const r = run(s, ['--version', '0.1.0-rc.4', '--notes', 'test notes']);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.version, '0.1.0-rc.4');
    assert.equal(r.json.notes, 'test notes');
    assert.match(r.out, /INFO\s+version given with --version/);
  });
  test('multi-line --notes are written as they are: JSON-escaped in the file, line breaks kept when read back', () => {
    // The build script passes docs/release-notes-<version>.md here: English first, then Chinese, with blank lines and lists.
    const notes = 'Plinth 0.1.1: what changed\n\n- Border import works across drives.\n- Strata reads pictures on NVIDIA.\n\n中文说明\n\n- 跨盘导入可以用了\n- Strata 在 NVIDIA 上可以看图';
    const s = scenario({ fileVersion: '0.1.1', confVersion: '0.1.1' });
    const r = run(s, ['--notes', notes]);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.notes, notes);
    const raw = readFileSync(s.out, 'utf8');
    assert.equal(raw.split('\n').filter((l) => l.includes('Plinth 0.1.1: what changed')).length, 1, 'one escaped line in the file');
    assert.match(raw, /\\n\\n/);
    assert.equal(JSON.parse(raw).notes, notes);
  });
  test('--notes-file: the file is read as UTF-8 and trimmed, and fills the same notes field as --notes', () => {
    const notes = 'Plinth 0.1.1: what changed\n\n- Border import works across drives.\n- Strata reads pictures on NVIDIA.\n\n中文说明\n\n- 跨盘导入可以用了';
    const s = scenario({ fileVersion: '0.1.1', confVersion: '0.1.1' });
    const file = path.join(s.dir, 'release-notes.md');
    writeFileSync(file, `${notes}\r\n\r\n`); // trailing blank lines, as a file in the checkout ends
    const r = run(s, ['--notes-file', file]);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.notes, notes);
    assert.equal(JSON.parse(readFileSync(s.out, 'utf8')).notes, notes);
  });
  test('--notes-file: 60 KB of notes, more than one command-line argument can carry, are written whole (0.1.7)', () => {
    // docs/release-notes-0.1.7.md is 60,424 bytes; as a single --notes value it went over the Windows command-line limit.
    const notes = Array.from({ length: 900 }, (_, i) => `## Section ${i + 1}\n\n- a line of release notes for 0.1.7, number ${i + 1}\n- 第 ${i + 1} 条中文说明`).join('\n\n');
    assert.ok(notes.length > 60000, `the notes are ${notes.length} bytes`);
    const s = scenario({ fileVersion: '0.1.7', confVersion: '0.1.7' });
    const file = path.join(s.dir, 'release-notes-0.1.7.md');
    writeFileSync(file, notes);
    const r = run(s, ['--notes-file', file]);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.notes.length, notes.length);
    assert.equal(r.json.notes, notes);
  });
  test('--notes and --notes-file together: refused (exit 2), nothing written', () => {
    const s = scenario({ fileVersion: '0.1.1', confVersion: '0.1.1' });
    const file = path.join(s.dir, 'notes.md');
    writeFileSync(file, 'from the file');
    const r = run(s, ['--notes', 'from the flag', '--notes-file', file]);
    assert.equal(r.code, 2, r.out);
    assert.match(r.out, /--notes and --notes-file both give the notes/);
    assert.equal(r.json, null);
  });
  test('a notes file that is missing or empty: refused (exit 2), nothing written', () => {
    const s = scenario({ fileVersion: '0.1.1', confVersion: '0.1.1' });
    let r = run(s, ['--notes-file', path.join(s.dir, 'gone.md')]);
    assert.equal(r.code, 2, r.out);
    assert.match(r.out, /cannot read the notes file .*gone\.md/);
    assert.equal(r.json, null);
    const empty = path.join(s.dir, 'empty.md');
    writeFileSync(empty, ' \r\n\r\n');
    r = run(s, ['--notes-file', empty]);
    assert.equal(r.code, 2, r.out);
    assert.match(r.out, /the notes file .*empty\.md is empty/);
    assert.equal(r.json, null);
  });
  test('without --version the version must equal the conf version (a build with no override)', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.4', confVersion: '0.1.0' });
    const r = run(s);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+version equals tauri\.conf\.json version/);
    assert.equal(r.json, null, 'nothing written');
  });
  test('the plain build is as before: 0.1.0 in the name and in the conf', () => {
    const s = scenario({ fileVersion: '0.1.0', confVersion: '0.1.0' });
    const r = run(s);
    assert.equal(r.code, 0, r.out);
    assert.equal(r.json.version, '0.1.0');
    assert.equal(r.json.notes, 'Plinth 0.1.0: first release.');
  });
  test('--version different from the installer name: refused, nothing written', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.4' });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+version equals the one in the installer file name/);
    assert.equal(r.json, null);
  });
  test('signature made for another version (trusted comment): refused', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5', sigVersion: '0.1.0-rc.4' });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+trusted comment in the \.sig names this version\s+-- 0\.1\.0-rc\.4/);
    assert.equal(r.json, null);
  });
  test('signature made for another file name (trusted comment): refused', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5', sigFile: 'Plinth_0.1.0-rc.4_x64-setup.exe' });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+trusted comment in the \.sig names this file/);
    assert.equal(r.json, null);
  });
  test('a signature of a different installer (changed after signing): refused', () => {
    const s = scenario({ installerSeed: 'b', signedSeed: 'a' });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+signature taken from latest\.json verifies/);
    assert.equal(r.json, null);
  });
  test('public key check kept: a signature from another key pair is refused', () => {
    const s = scenario({ signer: foreign });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+signature taken from latest\.json verifies/);
    assert.equal(r.json, null);
  });
  test('public key check kept: with no --conf the tool reads the real tauri.conf.json key, which a test signature does not match', () => {
    const s = scenario({ fileVersion: realConf.version, confVersion: realConf.version });
    const r = run(s, [], { useConf: false });
    assert.equal(r.code, 1);
    assert.match(r.out, /FAIL\s+signature taken from latest\.json verifies/);
    assert.match(r.out, /public key id \(tauri\.conf\.json\):/);
    assert.equal(r.json, null);
  });
  test('bad --version values are refused before anything is read (exit 2)', () => {
    for (const v of ['v0.1.0-rc.5', '0.1', '0.1.0+x', '01.2.3', '']) {
      const s = scenario();
      const r = run(s, ['--version', v]);
      assert.equal(r.code, 2, `${JSON.stringify(v)}: ${r.out}`);
      assert.equal(r.json, null);
    }
  });
  test('an installer name without a version and no --version: refused (exit 2); with --version that does not match: refused', () => {
    const s = scenario({ fileName: 'Plinth-setup.exe' });
    let r = run(s);
    assert.equal(r.code, 2, r.out);
    assert.match(r.out, /does not look like Plinth_<version>_x64-setup\.exe/);
    r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1, r.out);
    assert.equal(r.json, null);
  });
  test('a missing .sig file: refused', () => {
    const s = scenario();
    rmSync(`${s.setup}.sig`);
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.match(r.out, /cannot read the signature file/);
  });
  test('an older latest.json is left alone when a check fails (the build script deletes it first)', () => {
    const s = scenario({ sigVersion: '0.1.0-rc.4' });
    writeFileSync(s.out, '{"old":true}');
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 1);
    assert.deepEqual(r.json, { old: true });
  });
});

describe('the linux-x86_64 entries', () => {
  // The Linux bundles are not signed: their entries carry the version, the release asset url, the sha256 and the size,
  // and the app checks those two numbers itself (plinth_core::appupdate).
  const linuxFiles = (dir, { appimage = '0.1.0-rc.5', deb = appimage, appimageName, debName } = {}) => {
    const a = path.join(dir, appimageName ?? `Plinth_${appimage}_amd64.AppImage`);
    const d = path.join(dir, debName ?? `Plinth_${deb}_amd64.deb`);
    writeFileSync(a, 'not really an AppImage, but a file with a size');
    writeFileSync(d, 'not really a deb');
    return { appimage: a, deb: d };
  };
  const sha = (f) => createHash('sha256').update(readFileSync(f)).digest('hex');

  test('both packages are written with version, release url, sha256 and size; the windows entry is unchanged', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const l = linuxFiles(s.dir);
    const r = run(s, ['--version', '0.1.0-rc.5', '--linux-appimage', l.appimage, '--linux-deb', l.deb]);
    assert.equal(r.code, 0, r.out);
    assert.doesNotMatch(r.out, /FAIL/);
    const linux = r.json.platforms['linux-x86_64'];
    // Tauri's updater requires url + signature on every platforms value, including the Linux one it never selects on Windows.
    assert.equal(linux.url, linux.appimage.url);
    assert.equal(linux.signature, '');
    assert.deepEqual(linux.appimage, {
      version: '0.1.0-rc.5',
      url: 'https://github.com/test-owner/test-repo/releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_amd64.AppImage',
      sha256: sha(l.appimage),
      size: statSync(l.appimage).size,
    });
    assert.deepEqual(linux.deb, {
      version: '0.1.0-rc.5',
      url: 'https://github.com/test-owner/test-repo/releases/download/v0.1.0-rc.5/Plinth_0.1.0-rc.5_amd64.deb',
      sha256: sha(l.deb),
      size: statSync(l.deb).size,
    });
    assert.equal(linux.appimage.sha256, createHash('sha256').update('not really an AppImage, but a file with a size').digest('hex'));
    // the signed Windows entry is exactly what it was without the flags
    const w = scenario({ fileVersion: '0.1.0-rc.5' });
    const before = run(w, ['--version', '0.1.0-rc.5']);
    assert.deepEqual(r.json.platforms['windows-x86_64'], before.json.platforms['windows-x86_64']);
    assert.equal(r.json.version, before.json.version);
  });
  test('without the flags the manifest is the windows-only one it always was', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const r = run(s, ['--version', '0.1.0-rc.5']);
    assert.equal(r.code, 0, r.out);
    assert.deepEqual(Object.keys(r.json.platforms), ['windows-x86_64']);
  });
  test('one package only: the other entry is simply absent', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const l = linuxFiles(s.dir);
    const r = run(s, ['--version', '0.1.0-rc.5', '--linux-deb', l.deb]);
    assert.equal(r.code, 0, r.out);
    assert.deepEqual(Object.keys(r.json.platforms['linux-x86_64']).sort(), ['deb', 'signature', 'url']);
  });
  test('a deb whose file name version is not the manifest version: refused, nothing written', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const l = linuxFiles(s.dir, { deb: '0.1.0-rc.4' });
    const r = run(s, ['--version', '0.1.0-rc.5', '--linux-deb', l.deb]);
    assert.equal(r.code, 1, r.out);
    assert.match(r.out, /FAIL\s+linux-x86_64 deb: the file name version is the manifest version/);
    assert.equal(r.json, null, 'a refused manifest writes no file');
  });
  test('a file that is not <product>_<version>_amd64.<ext>: refused', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const l = linuxFiles(s.dir, { appimageName: 'Plinth-0.1.0-rc.5.AppImage' });
    const r = run(s, ['--version', '0.1.0-rc.5', '--linux-appimage', l.appimage]);
    assert.equal(r.code, 1, r.out);
    assert.match(r.out, /FAIL\s+linux-x86_64 appimage: the file name carries a version/);
    assert.equal(r.json, null);
  });
  test('a missing package file is an argument error (exit 2)', () => {
    const s = scenario({ fileVersion: '0.1.0-rc.5' });
    const r = run(s, ['--version', '0.1.0-rc.5', '--linux-appimage', path.join(s.dir, 'gone.AppImage')]);
    assert.equal(r.code, 2, r.out);
    assert.match(r.out, /does not exist/);
  });
});
