import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

// Render only into the staged Pages artifact. No version commits or client-side API requests.
export function render(release, bytes, out) {
  const { tag_name: tag, assets } = release;
  assert.equal(release.draft, false);
  assert.equal(release.prerelease, false);
  assert.match(tag, /^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/);
  const version = tag.slice(1);
  const base = 'https://github.com/Scorp1o117/plinth/releases/download/' + tag + '/';
  function asset(name) {
    const found = assets.filter(a => a.name === name);
    assert.equal(found.length, 1, 'Missing or duplicate ' + name);
    const [a] = found;
    assert.equal(a.state, 'uploaded');
    assert.equal(a.browser_download_url, base + name);
    assert(Number.isSafeInteger(a.size) && a.size > 0);
    assert.match(a.digest, /^sha256:[a-f0-9]{64}$/);
    return { url: base + name, size: a.size, sha256: a.digest.slice(7) };
  }
  assert.equal(asset('latest.json').sha256, createHash('sha256').update(bytes).digest('hex'));
  const manifest = JSON.parse(bytes);
  assert.equal(manifest.version, version);
  const windows = asset('Plinth_' + version + '_x64-setup.exe');
  const win = manifest.platforms['windows-x86_64'];
  assert.equal(win.url, windows.url);
  assert(win.signature.trim());
  asset('Plinth_' + version + '_x64-setup.exe.sig');
  const packages = { windows };
  for (const [key, ext] of [['deb', 'deb'], ['appimage', 'AppImage']]) {
    const file = asset('Plinth_' + version + '_amd64.' + ext);
    const entry = manifest.platforms['linux-x86_64'][key];
    for (const field of ['url', 'size', 'sha256']) assert.equal(entry[field], file[field]);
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
    });
    for (const pkg of Object.values(packages)) assert(text.includes(pkg.url));
    assert(text.includes(values.SHORT_SHA256));
    writeFileSync(join(out, file), text);
  }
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
  render(JSON.parse(readFileSync(metadata)), readFileSync(manifest), out);
}
