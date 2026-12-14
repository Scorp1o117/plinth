import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { render, verifyManifest } from './render-release-site.mjs';

function fixture(algorithm = 'ED', fileName = 'latest.json', namedVersion = '1.20.345') {
  const version = '1.20.345';
  const tag = 'v' + version;
  const assets = [];
  function file(name, size, hash = 'a'.repeat(64)) {
    const url = 'https://github.com/Scorp1o117/plinth/releases/download/' + tag + '/' + name;
    assets.push({ name, size, digest: 'sha256:' + hash, state: 'uploaded', browser_download_url: url });
    return { url, size, sha256: hash };
  }
  const windows = file('Plinth_' + version + '_x64-setup.exe', 21300000);
  file('Plinth_' + version + '_x64-setup.exe.sig', 436);
  const linux = {
    deb: file('Plinth_' + version + '_amd64.deb', 24500000),
    appimage: file('Plinth_' + version + '_amd64.AppImage', 106700000)
  };
  const bytes = Buffer.from(JSON.stringify({ version, platforms: {
    'windows-x86_64': { url: windows.url, signature: 'fixture' }, 'linux-x86_64': linux
  }}));
  file('latest.json', bytes.length, createHash('sha256').update(bytes).digest('hex'));
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const id = Buffer.from('testonly');
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const keys = Buffer.concat([Buffer.from('Ed'), id, raw]).toString('base64');
  const payload = algorithm === 'ED' ? createHash('blake2b512').update(bytes).digest() : bytes;
  const sig = sign(null, payload, privateKey);
  const comment = 'timestamp:1\tfile:' + fileName + '\tversion:' + namedVersion;
  const signature = Buffer.from([
    'untrusted comment: fixture',
    Buffer.concat([Buffer.from(algorithm), id, sig]).toString('base64'),
    'trusted comment: ' + comment,
    sign(null, Buffer.concat([sig, Buffer.from(comment)]), privateKey).toString('base64'), ''
  ].join('\n'));
  file('latest.json.minisig', signature.length, createHash('sha256').update(signature).digest('hex'));
  return { keys, signature, release: { tag_name: tag, draft: false, prerelease: false, assets }, bytes };
}

test('one release drives both languages, fallback HTML, copied commands and README downloads', t => {
  const out = mkdtempSync(join(tmpdir(), 'plinth-site-'));
  t.after(() => rmSync(out, { recursive: true }));
  const { release, bytes, signature, keys } = fixture();
  render(release, bytes, out, signature, keys);
  assert.deepEqual(readFileSync(join(out, 'updates/latest.json')), bytes);
  assert.deepEqual(readFileSync(join(out, 'updates/latest.json.minisig')), signature);
  assert(readFileSync(join(out, 'updates/latest.json.pub'), 'utf8').includes(keys));
  const read = file => readFileSync(join(out, file), 'utf8');
  for (const file of ['index.html', 'app.js']) {
    const text = read(file);
    for (const value of ['v1.20.345', '21.3 MB', '24.5 MB', '106.7 MB', 'aaaaaaaa…aaaaaaaa'])
      assert(text.includes(value), file + ' missing ' + value);
    assert.doesNotMatch(text, /\{\{[A-Z_0-9]+\}\}/);
  }
  assert(read('app.js').includes('a'.repeat(64)));
  assert(read('index.html').includes('data-copy="sudo apt install ./Plinth_1.20.345_amd64.deb"'));
  for (const [slug, index] of [['windows', 0], ['deb', 2], ['appimage', 3]]) {
    assert(read('download/' + slug + '/index.html').includes(release.assets[index].browser_download_url));
    for (const file of ['README.md', 'README.zh-CN.md']) {
      const md = readFileSync(file, 'utf8');
      assert(md.includes('https://plinth.sc117.org/download/' + slug + '/'));
      assert.doesNotMatch(md, /releases\/(?:download|tag)\/v\d+\.\d+\.\d+\/Plinth_/);
    }
  }
});

test('refuse drafts, previews, unrelated releases, missing packages and inconsistent metadata', t => {
  const out = mkdtempSync(join(tmpdir(), 'plinth-site-'));
  t.after(() => rmSync(out, { recursive: true }));
  for (const change of [
    r => r.draft = true, r => r.prerelease = true, r => r.tag_name = 'engine-manifest',
    r => r.tag_name = 'v1.20.346', r => r.assets.splice(2, 1),
    r => r.assets[0].browser_download_url = 'https://example.org/',
    r => r.assets[2].size++, r => r.assets[3].digest = 'sha256:' + 'b'.repeat(64),
    r => r.assets.at(-2).digest = 'sha256:' + 'c'.repeat(64)
  ]) {
    const { release, bytes, signature, keys } = fixture();
    change(release);
    assert.throws(() => render(release, bytes, out, signature, keys), assert.AssertionError);
  }
});

test('accept both minisign formats during key rotation and verify both signatures', () => {
  const wrong = fixture().keys;
  for (const algo of ['ED', 'Ed']) {
    const { bytes, signature, keys } = fixture(algo);
    const check = (body, sig, trust) => verifyManifest(body, sig, trust, '1.20.345');
    assert(check(bytes, signature, wrong + ', ' + keys).includes(keys));
    assert.throws(() => check(bytes, signature, wrong));
    assert.throws(() => check(bytes, Buffer.alloc(0), keys));
    assert.throws(() => check(Buffer.concat([bytes, Buffer.from(' ')]), signature, keys));
    assert.throws(() => check(bytes, Buffer.from(signature.toString().replace('timestamp:1', 'timestamp:2')), keys));
  }
});

test('reject valid signatures naming another file or version before staging files', t => {
  const out = mkdtempSync(join(tmpdir(), 'plinth-site-'));
  t.after(() => rmSync(out, { recursive: true }));
  for (const f of [fixture('ED', 'other.json'), fixture('ED', 'latest.json', '1.20.344')]) {
    assert.throws(() => render(f.release, f.bytes, out, f.signature, f.keys));
    assert.throws(() => readFileSync(join(out, 'index.html')), { code: 'ENOENT' });
  }
});
