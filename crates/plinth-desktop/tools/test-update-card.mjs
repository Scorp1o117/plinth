// The Updates card's address field in a release build and in a build without an update source.
// The module is imported the same way check-i18n.mjs imports the UI's i18n code: as a data URL, because the UI files are
// plain browser modules and this package is not type: module. No webview, no build.
// Run: node --test tools/test-update-card.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const source = readFileSync(path.join(ui, 'js/updatesrc.js'), 'utf8');
const { updateAddressField } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
const noSource = en['settings.update_address_placeholder'];
const build = 'https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json';

test('a release build with an empty setting shows the address it was made with', () => {
  const f = updateAddressField('', { source_configured: true, endpoint: build }, noSource);
  assert.equal(f.value, '');
  assert.equal(f.source, build);
  assert.equal(f.placeholder, build);
  assert.equal(f.fromBuild, true);
  assert.notEqual(f.placeholder, noSource);
});

test('a build without an update source still says so', () => {
  const f = updateAddressField('', { source_configured: false, endpoint: '' }, noSource);
  assert.equal(f.value, '');
  assert.equal(f.source, '');
  assert.equal(f.placeholder, noSource);
  assert.equal(f.fromBuild, false);
});

test('a saved setting wins over the build address', () => {
  const f = updateAddressField(' https://example.org/latest.json ', { source_configured: true, endpoint: build }, noSource);
  assert.equal(f.value, 'https://example.org/latest.json');
  assert.equal(f.source, 'https://example.org/latest.json');
  assert.equal(f.placeholder, 'https://example.org/latest.json');
  assert.equal(f.fromBuild, false);
});
