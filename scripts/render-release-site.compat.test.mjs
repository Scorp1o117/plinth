import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { render, verifyManifest } from './render-release-site.mjs';

const OLD = 'Scorp1o117/plinth';
const NEW = 'sc117-labs/plinth';
const VERSION = '0.2.3';
const WINDOWS = `Plinth_${VERSION}_x64-setup.exe`;
const DEB = `Plinth_${VERSION}_amd64.deb`;
const APPIMAGE = `Plinth_${VERSION}_amd64.AppImage`;
const base = repo => `https://github.com/${repo}/releases/download/v${VERSION}/`;
const url = (repo, name) => base(repo) + name;

function fixture({ releaseRepo = OLD, editManifest } = {}) {
  const tag = 'v' + VERSION;
  const assets = [];
  function file(name, size, hash) {
    const browser_download_url = url(releaseRepo, name);
    assets.push({ name, size, digest: 'sha256:' + hash, state: 'uploaded', browser_download_url });
    return { url: browser_download_url, size, sha256: hash };
  }
  file(WINDOWS, 21300000, 'a'.repeat(64));
  file(WINDOWS + '.sig', 436, 'b'.repeat(64));
  const deb = file(DEB, 24500000, 'c'.repeat(64));
  const appimage = file(APPIMAGE, 106700000, 'd'.repeat(64));
  const manifest = { version: VERSION, platforms: {
    'windows-x86_64': { url: url(OLD, WINDOWS), signature: 'fixture' },
    'linux-x86_64': {
      deb: { ...deb, url: url(OLD, DEB) },
      appimage: { ...appimage, url: url(OLD, APPIMAGE) }
    }
  } };
  editManifest?.(manifest);
  const bytes = Buffer.from(JSON.stringify(manifest));
  file('latest.json', bytes.length, createHash('sha256').update(bytes).digest('hex'));
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const id = Buffer.from('testonly');
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const keys = Buffer.concat([Buffer.from('Ed'), id, raw]).toString('base64');
  const payload = createHash('blake2b512').update(bytes).digest();
  const sig = sign(null, payload, privateKey);
  const comment = 'timestamp:1\tfile:latest.json\tversion:' + VERSION;
  const signature = Buffer.from([
    'untrusted comment: fixture',
    Buffer.concat([Buffer.from('ED'), id, sig]).toString('base64'),
    'trusted comment: ' + comment,
    sign(null, Buffer.concat([sig, Buffer.from(comment)]), privateKey).toString('base64'), ''
  ].join('\n'));
  file('latest.json.minisig', signature.length, createHash('sha256').update(signature).digest('hex'));
  return { keys, signature, release: { tag_name: tag, draft: false, prerelease: false, assets }, bytes };
}

function output(t) {
  const out = mkdtempSync(join(tmpdir(), 'plinth-pages-compat-'));
  t.after(() => rmSync(out, { recursive: true, force: true }));
  return out;
}

function assertNothingStaged(out) {
  assert.throws(() => readFileSync(join(out, 'index.html')), { code: 'ENOENT' });
}

test('legacy then migrated releases render offline without changing signed bytes', t => {
  for (const releaseRepo of [OLD, NEW]) {
    const f = fixture({ releaseRepo });
    const out = output(t);
    render(f.release, f.bytes, out, f.signature, f.keys);
    const read = file => readFileSync(join(out, file), 'utf8');
    assert.deepEqual(readFileSync(join(out, 'updates/latest.json')), f.bytes);
    assert.deepEqual(readFileSync(join(out, 'updates/latest.json.minisig')), f.signature);
    assert(read('updates/latest.json.pub').includes(f.keys));
    const published = JSON.parse(read('updates/latest.json'));
    assert.equal(published.platforms['windows-x86_64'].url, url(OLD, WINDOWS));
    assert.equal(published.platforms['linux-x86_64'].deb.url, url(OLD, DEB));
    assert.equal(published.platforms['linux-x86_64'].appimage.url, url(OLD, APPIMAGE));
    for (const file of ['index.html', 'app.js']) {
      const text = read(file);
      for (const name of [WINDOWS, DEB, APPIMAGE]) assert(text.includes(url(releaseRepo, name)));
      if (releaseRepo === NEW) assert(!text.includes(base(OLD)));
    }
    for (const [slug, name] of [['windows', WINDOWS], ['deb', DEB], ['appimage', APPIMAGE]]) {
      assert(read(`download/${slug}/index.html`).includes(url(releaseRepo, name)));
    }
  }
});

test('migrated metadata rejects other sources, path anomalies, case changes and mixed repositories', t => {
  const cases = [
    ['other host', f => f.release.assets[0].browser_download_url = url(NEW, WINDOWS).replace('https://github.com', 'https://example.org')],
    ['other repository', f => f.release.assets[0].browser_download_url = url('sc117-labs/other', WINDOWS)],
    ['repository case', f => f.release.assets[0].browser_download_url = url('sc117-Labs/plinth', WINDOWS)],
    ['tag case', f => f.release.assets[0].browser_download_url = url(NEW, WINDOWS).replace('/v0.2.3/', '/V0.2.3/')],
    ['asset name case', f => f.release.assets[0].browser_download_url = url(NEW, WINDOWS).replace(/\.exe$/, '.EXE')],
    ['extra path', f => f.release.assets[0].browser_download_url = url(NEW, WINDOWS).replace('/Plinth_', '/nested/Plinth_')],
    ['query suffix', f => f.release.assets[0].browser_download_url = url(NEW, WINDOWS) + '?download=1'],
    ['mixed repositories', f => f.release.assets[0].browser_download_url = url(OLD, WINDOWS)],
    ['asset size', f => f.release.assets[2].size++],
    ['uppercase digest', f => f.release.assets[0].digest = 'sha256:' + 'A'.repeat(64)]
  ];
  for (const [name, change] of cases) {
    const f = fixture({ releaseRepo: NEW });
    change(f);
    const out = output(t);
    assert.doesNotThrow(() => verifyManifest(f.bytes, f.signature, f.keys, VERSION), name);
    assert.throws(() => render(f.release, f.bytes, out, f.signature, f.keys), assert.AssertionError, name);
    assertNothingStaged(out);
  }
});

test('validly signed manifests still require exact paired URLs, versions, names and digests', t => {
  const cases = [
    ['other manifest repository', m => m.platforms['windows-x86_64'].url = url('Scorp1o117/other', WINDOWS)],
    ['manifest URL version', m => m.platforms['windows-x86_64'].url = url(OLD, WINDOWS).replace('/v0.2.3/', '/v0.2.4/')],
    ['manifest asset name case', m => m.platforms['windows-x86_64'].url = url(OLD, WINDOWS).replace(/\.exe$/, '.EXE')],
    ['manifest version field', m => m.version = '0.2.4'],
    ['Linux path anomaly', m => m.platforms['linux-x86_64'].deb.url = url(OLD, DEB) + '?download=1'],
    ['Linux asset name case', m => m.platforms['linux-x86_64'].deb.url = url(OLD, DEB).replace(/\.deb$/, '.DEB')],
    ['Linux size', m => m.platforms['linux-x86_64'].deb.size++],
    ['Linux digest', m => m.platforms['linux-x86_64'].deb.sha256 = 'e'.repeat(64)]
  ];
  for (const [name, editManifest] of cases) {
    const f = fixture({ releaseRepo: NEW, editManifest });
    const out = output(t);
    assert.doesNotThrow(() => verifyManifest(f.bytes, f.signature, f.keys, VERSION), name);
    assert.throws(() => render(f.release, f.bytes, out, f.signature, f.keys), assert.AssertionError, name);
    assertNothingStaged(out);
  }
});

test('rewriting signed repository URLs without a new signature is rejected', t => {
  const f = fixture({ releaseRepo: NEW });
  f.bytes = Buffer.from(f.bytes.toString('utf8').replaceAll(OLD, NEW));
  const out = output(t);
  assert.throws(() => verifyManifest(f.bytes, f.signature, f.keys, VERSION));
  assert.throws(() => render(f.release, f.bytes, out, f.signature, f.keys));
  assertNothingStaged(out);
});
