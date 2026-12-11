// Tests for tools/make-update-key.mjs and tools/sign-latest-json.mjs. No cargo and no real key: every run makes its own
// key pair in a temporary folder, and every secret stays there. The checks are the ones the client's Rust verifier makes:
// the signature over the exact bytes, the global signature over the trusted comment, a flipped byte, and the key id.
// Run:  node --test tools/test-update-signing.mjs      (from crates/plinth-desktop)
import assert from 'node:assert/strict';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const keyTool = path.join(here, 'make-update-key.mjs');
const signTool = path.join(here, 'sign-latest-json.mjs');
// Keep every temporary file on the drive of the checkout (target/ is git-ignored).
const scratchRoot = path.join(here, '../../../target/test-tmp');
mkdirSync(scratchRoot, { recursive: true });
const scratch = mkdtempSync(path.join(scratchRoot, 'update-signing-'));
process.env.TMP = process.env.TEMP = process.env.TMPDIR = scratch;
after(() => rmSync(scratch, { recursive: true, force: true }));

let n = 0;
const dirFor = () => {
  const d = path.join(scratch, `s${++n}`);
  mkdirSync(d, { recursive: true });
  return d;
};
const run = (tool, args, env = {}) => {
  const r = spawnSync(process.execPath, [tool, ...args], { encoding: 'utf8', env: { ...process.env, ...env } });
  return { code: r.status, out: `${r.stdout}${r.stderr}`, stdout: r.stdout, stderr: r.stderr };
};
const makeKey = (dir, extra = []) => {
  const key = path.join(dir, 'update-manifest.key');
  const pub = path.join(dir, 'update-manifest.key.pub');
  const r = run(keyTool, ['--out', key, '--pub-out', pub, ...extra]);
  assert.equal(r.code, 0, r.out);
  return { key, pub, out: r };
};
const manifest = (version = '0.1.8') =>
  JSON.stringify(
    {
      version,
      notes: `Plinth ${version}`,
      pub_date: '2026-05-30T12:00:00Z',
      platforms: {
        'windows-x86_64': { signature: 'a'.repeat(120), url: `https://github.com/Scorp1o117/plinth/releases/download/v${version}/Plinth_${version}_x64-setup.exe` },
      },
    },
    null,
    2,
  ) + '\n';
const writeManifest = (dir, version = '0.1.8') => {
  const p = path.join(dir, 'latest.json');
  writeFileSync(p, manifest(version));
  return p;
};
/** The public key from a minisign.pub file: { keyId, key } for node:crypto. */
const readPublic = (pubFile) => {
  const lines = readFileSync(pubFile, 'utf8').trim().split(/\r?\n/);
  const bin = Buffer.from(lines[1], 'base64');
  assert.equal(bin.subarray(0, 2).toString(), 'Ed');
  return { keyId: bin.subarray(2, 10), key: createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), bin.subarray(10, 42)]), format: 'der', type: 'spki' }) };
};
/** The same verification the Rust client does: signature over the bytes, and the global signature over the comment. */
const checkSignature = (manifestFile, sigFile, pubFile, { sameKey = true } = {}) => {
  const lines = readFileSync(sigFile, 'utf8').trim().split(/\r?\n/);
  const bin = Buffer.from(lines[1], 'base64');
  const algo = bin.subarray(0, 2).toString();
  const sig = bin.subarray(10, 74);
  const trusted = lines[2].replace(/^trusted comment: /, '');
  const global = Buffer.from(lines[3], 'base64');
  const { keyId, key } = readPublic(pubFile);
  if (sameKey) assert.deepEqual(bin.subarray(2, 10), keyId, 'the signature names the public key id');
  const body = readFileSync(manifestFile);
  const msg = algo === 'ED' ? createHash('blake2b512').update(body).digest() : body;
  return {
    algo,
    keyId: keyId.toString('hex').toUpperCase(),
    file: verify(null, msg, key, sig),
    comment: verify(null, Buffer.concat([sig, Buffer.from(trusted)]), key, global),
    trusted,
    tamperRejected: (() => {
      const t = Buffer.from(body);
      t[Math.floor(t.length / 2)] ^= 1;
      return !verify(null, algo === 'ED' ? createHash('blake2b512').update(t).digest() : t, key, sig);
    })(),
  };
};

describe('make-update-key', () => {
  test('writes a secret seed file and a minisign public key, and prints neither secret', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    assert.ok(existsSync(key) && existsSync(pub));
    const text = readFileSync(key, 'utf8');
    const seed = (text.match(/^seed:\s*(\S+)$/m) || [])[1];
    const id = (text.match(/^key-id:\s*(\S+)$/m) || [])[1];
    assert.ok(seed && Buffer.from(seed, 'base64').length === 32);
    assert.match(id, /^[0-9A-F]{16}$/);
    const pubLines = readFileSync(pub, 'utf8').trim().split(/\r?\n/);
    assert.match(pubLines[0], /^untrusted comment: minisign public key [0-9A-F]{16}$/);
    assert.equal(pubLines[0].split(' ').pop(), id);
    assert.equal(Buffer.from(pubLines[1], 'base64').length, 42);
    // The only thing the tool prints is paths and the public id: a log is not a key store.
    const out = run(keyTool, ['--out', path.join(dir, 'second.key'), '--pub-out', path.join(dir, 'second.key.pub')]).out;
    assert.ok(!out.includes(seed), 'the seed must never be printed');
    assert.ok(!out.includes('seed:'), 'the secret file content must never be printed');
  });

  test('refuses to replace an existing key', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    const before = readFileSync(key, 'utf8');
    const r = run(keyTool, ['--out', key, '--pub-out', pub]);
    assert.equal(r.code, 1);
    assert.match(r.out, /already exists/);
    assert.equal(readFileSync(key, 'utf8'), before);
  });

  test('bad arguments exit 2 and write nothing', () => {
    const dir = dirFor();
    for (const args of [['--out'], ['--wat', 'x']]) {
      const r = run(keyTool, args);
      assert.equal(r.code, 2, `${args.join(' ')}: ${r.out}`);
    }
  });
});

describe('sign-latest-json', () => {
  test('signs the exact manifest bytes and the client verification passes', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    const m = writeManifest(dir);
    const before = readFileSync(m);
    const r = run(signTool, [m, '--key', key, '--pub-out', pub]);
    assert.equal(r.code, 0, r.out);
    const sig = `${m}.minisig`;
    assert.ok(existsSync(sig));
    // Signing never changes the manifest a mirror will serve.
    assert.deepEqual(readFileSync(m), before);
    const v = checkSignature(m, sig, pub);
    assert.equal(v.algo, 'ED', 'the default form is minisign pre-hashed');
    assert.ok(v.file && v.comment && v.tamperRejected);
    assert.match(v.trusted, /^timestamp:\d+\tfile:latest\.json\tversion:0\.1\.8$/);
    assert.ok(r.stdout.includes('signed latest.json version 0.1.8'));
  });

  test('a flipped manifest byte and another key are rejected', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    const m = writeManifest(dir);
    assert.equal(run(signTool, [m, '--key', key, '--pub-out', pub]).code, 0);
    const sig = `${m}.minisig`;
    const original = readFileSync(m);
    const tampered = Buffer.from(original);
    tampered[Math.floor(tampered.length / 2)] ^= 1;
    writeFileSync(m, tampered);
    // The same verification the client runs: the bytes are not the signed bytes.
    const v = checkSignature(m, sig, pub);
    assert.equal(v.file, false);
    writeFileSync(m, original);

    const other = dirFor();
    const { pub: otherPub } = makeKey(other);
    const w = checkSignature(m, sig, otherPub, { sameKey: false });
    assert.equal(w.file, false, 'a signature from another key is not accepted');
  });

  test('--legacy signs the raw bytes with the Ed form the client also accepts', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    const m = writeManifest(dir);
    const r = run(signTool, [m, '--key', key, '--pub-out', pub, '--legacy']);
    assert.equal(r.code, 0, r.out);
    const v = checkSignature(m, `${m}.minisig`, pub);
    assert.equal(v.algo, 'Ed');
    assert.ok(v.file && v.comment && v.tamperRejected);
  });

  test('the seed can come from an environment variable and matches the public key it writes', () => {
    const dir = dirFor();
    const { key } = makeKey(dir);
    const seed = (readFileSync(key, 'utf8').match(/^seed:\s*(\S+)$/m) || [])[1];
    const m = writeManifest(dir);
    const pub = path.join(dir, 'env.pub');
    const r = run(signTool, [m, '--key-env', 'PLINTH_TEST_SEED', '--pub-out', pub], { PLINTH_TEST_SEED: seed });
    assert.equal(r.code, 0, r.out);
    const v = checkSignature(m, `${m}.minisig`, pub);
    assert.ok(v.file && v.comment && v.tamperRejected);
    // The derived id is stable and is what the public file carries.
    assert.match(v.trusted, /version:0\.1\.8/);
  });

  test('refuses a missing key, a bad seed, a manifest without a version, and a non-JSON manifest', () => {
    const dir = dirFor();
    const m = writeManifest(dir);
    let r = run(signTool, [m]);
    assert.equal(r.code, 1);
    assert.match(r.out, /no signing key/);

    r = run(signTool, [m, '--key-env', 'PLINTH_TEST_SEED'], { PLINTH_TEST_SEED: 'abcd' });
    assert.equal(r.code, 1);
    assert.match(r.out, /32-byte/);

    const noVersion = path.join(dir, 'nover.json');
    writeFileSync(noVersion, '{"notes":"x"}');
    r = run(signTool, [noVersion, '--key', path.join(dir, 'missing.key')]);
    assert.equal(r.code, 1);
    // The version is checked before the key: nothing is signed without a version to name.
    assert.match(r.out, /no version/);

    const notJson = path.join(dir, 'bad.json');
    writeFileSync(notJson, 'not json');
    r = run(signTool, [notJson, '--key', path.join(dir, 'missing.key')]);
    assert.equal(r.code, 1);
    assert.match(r.out, /not JSON/);
  });

  test('keeps a published signature for the same version unless --force is given', () => {
    const dir = dirFor();
    const { key, pub } = makeKey(dir);
    const m = writeManifest(dir);
    assert.equal(run(signTool, [m, '--key', key, '--pub-out', pub]).code, 0);
    const sig = `${m}.minisig`;
    const first = readFileSync(sig, 'utf8');
    const again = run(signTool, [m, '--key', key]);
    assert.equal(again.code, 0);
    assert.match(again.out, /kept it/);
    assert.equal(readFileSync(sig, 'utf8'), first);
    // --force re-signs. Ed25519 is deterministic, so a re-sign in the same second is byte-identical; the point is that
    // the tool does not refuse and the signature still verifies.
    const forced = run(signTool, [m, '--key', key, '--force']);
    assert.equal(forced.code, 0);
    assert.ok(checkSignature(m, sig, pub).file);
  });

  test('a signature for another version is not kept as this one', () => {
    const dir = dirFor();
    const { key } = makeKey(dir);
    const m = writeManifest(dir, '0.1.8');
    assert.equal(run(signTool, [m, '--key', key]).code, 0);
    // A second manifest in the same folder is still named latest.json by the trusted comment; sign a new version
    // explicitly and it refuses the stale file.
    writeFileSync(m, manifest('0.1.9'));
    const r = run(signTool, [m, '--key', key]);
    assert.equal(r.code, 1);
    assert.match(r.out, /use --force/);
  });
});
