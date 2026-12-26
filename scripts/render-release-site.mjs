import assert from 'node:assert/strict';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

// Mirror the desktop verifier in crates/plinth-core/src/appupdate/trust.rs.
// The only trust roots are checked in on the default branch, never fetched with the release.
function decode(text, length) {
  const bytes = Buffer.from(text, 'base64');
  assert.equal(bytes.length, length, 'Invalid minisign packet length');
  assert.equal(bytes.toString('base64'), text, 'Invalid minisign base64');
  return bytes;
}

export function verifyManifest(bytes, signature, keys, version) {
  assert(bytes.length <= 1024 * 1024, 'Manifest exceeds 1 MiB');
  const lines = signature.toString('utf8').replace(/\r?\n$/, '').split(/\r?\n/);
  assert.equal(lines.length, 4, 'Expected a detached minisign signature');
  assert(lines[0].startsWith('untrusted comment: '));
  assert(lines[2].startsWith('trusted comment: '));
  const packet = decode(lines[1], 74);
  const algorithm = packet.subarray(0, 2).toString('hex');
  assert(['4544', '4564'].includes(algorithm), 'Unsupported minisign algorithm');
  const payload = algorithm === '4544' ? createHash('blake2b512').update(bytes).digest() : bytes;
  const sig = packet.subarray(10);
  const comment = lines[2].slice('trusted comment: '.length);
  const signedComment = Buffer.concat([sig, Buffer.from(comment)]);
  const globalSig = decode(lines[3], 64);
  const fields = comment.split(/\s+/);
  assert.deepEqual(fields.filter(f => f.startsWith('file:')), ['file:latest.json']);
  assert.deepEqual(fields.filter(f => f.startsWith('version:')), ['version:' + version]);
  for (const encoded of keys.split(/[,\s]+/).filter(Boolean)) {
    const pub = decode(encoded, 42);
    if (pub.readUInt16BE() !== 0x4564 || !pub.subarray(2, 10).equals(packet.subarray(2, 10))) continue;
    const key = createPublicKey({
      key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), pub.subarray(10)]),
      format: 'der', type: 'spki'
    });
    if (verify(null, payload, key, sig) && verify(null, signedComment, key, globalSig)) {
      return 'untrusted comment: minisign public key ' + pub.subarray(2, 10).toString('hex').toUpperCase() + '\n' + encoded + '\n';
    }
  }
  throw new Error('Release manifest or trusted comment failed verification with the embedded keys');
}

// Render only into the staged Pages artifact. No version commits or client-side API requests.
export function render(release, bytes, out, signature, keys) {
  const { tag_name: tag, assets } = release;
  assert.equal(release.draft, false);
  assert.equal(release.prerelease, false);
  assert.match(tag, /^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/);
  const version = tag.slice(1);
  const publicKey = verifyManifest(bytes, signature, keys, version);
  const legacyBase = 'https://github.com/Scorp1o117/plinth/releases/download/' + tag + '/';
  const currentBase = 'https://github.com/sc117-labs/plinth/releases/download/' + tag + '/';
  const bases = [legacyBase, currentBase];
  let base;
  function asset(name) {
    const found = assets.filter(a => a.name === name);
    assert.equal(found.length, 1, 'Missing or duplicate ' + name);
    const [a] = found;
    assert.equal(a.state, 'uploaded');
    const assetBase = bases.find(candidate => a.browser_download_url === candidate + name);
    assert(assetBase, 'Unexpected release asset URL ' + name);
    assert(base === undefined || base === assetBase, 'Mixed release asset repositories');
    base = assetBase;
    assert(Number.isSafeInteger(a.size) && a.size > 0);
    assert.match(a.digest, /^sha256:[a-f0-9]{64}$/);
    return { url: assetBase + name, size: a.size, sha256: a.digest.slice(7) };
  }
  function verifyManifestAsset(entry, name) {
    assert(bases.some(candidate => entry.url === candidate + name), 'Unexpected manifest asset URL ' + name);
  }
  assert.equal(asset('latest.json').sha256, createHash('sha256').update(bytes).digest('hex'));
  assert.equal(asset('latest.json.minisig').sha256, createHash('sha256').update(signature).digest('hex'));
  const manifest = JSON.parse(bytes);
  assert.equal(manifest.version, version);
  const windowsName = 'Plinth_' + version + '_x64-setup.exe';
  const windows = asset(windowsName);
  const win = manifest.platforms['windows-x86_64'];
  verifyManifestAsset(win, windowsName);
  assert(win.signature.trim());
  asset('Plinth_' + version + '_x64-setup.exe.sig');
  const packages = { windows };
  for (const [key, ext] of [['deb', 'deb'], ['appimage', 'AppImage']]) {
    const name = 'Plinth_' + version + '_amd64.' + ext;
    const file = asset(name);
    const entry = manifest.platforms['linux-x86_64'][key];
    verifyManifestAsset(entry, name);
    for (const field of ['size', 'sha256']) assert.equal(entry[field], file[field]);
    packages[key] = file;
  }
  const mb = file => (file.size / 1e6).toFixed(1) + ' MB';
  const values = {
    VERSION: version, WINDOWS_SHA256: windows.sha256,
    SHORT_SHA256: windows.sha256.slice(0, 8) + '…' + windows.sha256.slice(-8),
    WINDOWS_SIZE: mb(windows), DEB_SIZE: mb(packages.deb), APPIMAGE_SIZE: mb(packages.appimage)
  };
  for (const file of ['index.html', 'app.js']) {
    const source = readFileSync(join('site', file), 'utf8');
    const text = source.replace(/\{\{([A-Z0-9_]+)\}\}/g, (_, key) => {
      assert(Object.hasOwn(values, key), 'Unknown release field ' + key);
      return values[key];
    }).replaceAll(legacyBase, base);
    for (const pkg of Object.values(packages)) assert(text.includes(pkg.url));
    assert(text.includes(values.SHORT_SHA256));
    writeFileSync(join(out, file), text);
  }
  const updates = join(out, 'updates');
  mkdirSync(updates, { recursive: true });
  writeFileSync(join(updates, 'latest.json'), bytes);
  writeFileSync(join(updates, 'latest.json.minisig'), signature);
  writeFileSync(join(updates, 'latest.json.pub'), publicKey);

  // Stable README URLs retain a manual link for browsers that block automatic downloads.
  for (const [slug, { url }] of Object.entries(packages)) {
    const folder = join(out, 'download', slug);
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, 'index.html'), `<!doctype html>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Plinth ${version}</title>
<meta http-equiv="refresh" content="0;url=${url}">
<p><a href="${url}">Download / 下载 ${url.split('/').pop()}</a></p>
<p><a href="https://github.com/Scorp1o117/plinth/releases/latest">Release notes and SHA-256 / 发布说明与校验值</a></p>
`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [metadata, manifest, out] = process.argv.slice(2);
  const config = readFileSync('crates/plinth-desktop/release-config.env', 'utf8');
  const keys = config.match(/^PLINTH_UPDATE_MANIFEST_KEYS=(.+)$/m)?.[1];
  assert(keys, 'No embedded release manifest keys');
  render(JSON.parse(readFileSync(metadata)), readFileSync(manifest), out,
    readFileSync(manifest + '.minisig'), keys);
}
