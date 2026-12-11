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

// ---- what the card says about the new version (js/updatenotes.js)
const notesSource = readFileSync(path.join(ui, 'js/updatenotes.js'), 'utf8');
const { notesIsPlaceholder, shownNotes, notesLines, notesView, notesHtml, releaseUrl } = await import('data:text/javascript;base64,' + Buffer.from(notesSource).toString('base64'));
const tag = 'https://github.com/Scorp1o117/plinth/releases/tag/v0.2.0';

test('the old placeholder notes are not shown as an introduction', () => {
  assert.equal(notesIsPlaceholder('Plinth 0.1.1', '0.1.1'), true);
  assert.equal(notesIsPlaceholder('Plinth 0.1.0: first release.', '0.1.0'), true);
  assert.equal(notesIsPlaceholder('', '0.1.1'), true);
  assert.equal(notesIsPlaceholder('Plinth 0.1.1 ', '0.1.1'), true);
  // a real note that merely starts with the name is not the placeholder
  assert.equal(notesIsPlaceholder('Plinth 0.1.1: border import works across drives', '0.1.1'), false);
  assert.equal(notesIsPlaceholder('Plinth 0.1.0: first release. Also fixed issue #4', '0.1.0'), false);
  assert.deepEqual(notesView({ state: 'available', version: '0.1.1', notes: 'Plinth 0.1.1' }), { text: '', total: 0, hidden: 0, open: false });
});

test('real notes keep their paragraphs and line breaks; CRLF is read as LF', () => {
  const text = 'What changed\r\n\r\n- Border import works across drives.\r\n- The notes keep their lines.\r\n\r\n中文说明\r\n- 保留换行';
  assert.deepEqual(notesLines(text), ['What changed', '', '- Border import works across drives.', '- The notes keep their lines.', '', '中文说明', '- 保留换行']);
  const v = notesView({ version: '0.1.2', notes: text });
  assert.equal(v.text, 'What changed\n\n- Border import works across drives.\n- The notes keep their lines.\n\n中文说明\n- 保留换行');
  assert.equal(v.total, 7);
  assert.equal(v.hidden, 0);
});

test('more than eight lines: the card shows eight and offers the rest; expanding shows all', () => {
  const lines = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`);
  const u = { version: '0.2.0', notes: lines.join('\n') };
  const cut = notesView(u);
  assert.equal(cut.text.split('\n').length, 8);
  assert.equal(cut.total, 12);
  assert.equal(cut.hidden, 4);
  assert.equal(cut.open, false);
  const all = notesView(u, true);
  assert.equal(all.text, lines.join('\n'));
  assert.equal(all.hidden, 0);
  assert.equal(all.open, true);
  // exactly eight lines needs no toggle
  assert.equal(notesView({ version: '0.2.0', notes: lines.slice(0, 8).join('\n') }).total, 8);
});

test('the downloaded package supplies the notes when the status carries only a placeholder', () => {
  const pending = { version: '0.2.0', notes: 'What changed\n\n- A real note', release_url: tag };
  assert.equal(shownNotes({ state: 'ready', version: '0.2.0', notes: 'Plinth 0.2.0', pending }), 'What changed\n\n- A real note');
  assert.equal(shownNotes({ state: 'ready', version: '0.2.0', notes: '', pending }), 'What changed\n\n- A real note');
  // the announced notes win over the kept ones
  assert.equal(shownNotes({ state: 'available', version: '0.2.0', notes: 'Fresh note', pending }), 'Fresh note');
  assert.equal(shownNotes({ state: 'idle' }), '');
});

test('the release page comes from the status, else from the kept package; only https is linked', () => {
  assert.equal(releaseUrl({ state: 'available', version: '0.2.0', release_url: tag }), tag);
  assert.equal(releaseUrl({ state: 'idle', pending: { version: '0.2.0', release_url: tag } }), tag);
  assert.equal(releaseUrl({ release_url: 'http://example.org/x' }), '');
  assert.equal(releaseUrl({ release_url: 'javascript:alert(1)' }), '');
  assert.equal(releaseUrl({}), '');
  assert.equal(releaseUrl(null), '');
});

test('Markdown notes are shown as a small safe subset, not as raw markers', () => {
  const html = notesHtml('### ModelScope becomes a real source\n- **Bold** and `code`\n<script>alert(1)</script>\n[link](https://example.org/x)');
  assert.match(html, /<strong>ModelScope becomes a real source<\/strong>/);
  assert.match(html, /• <strong>Bold<\/strong> and <code>code<\/code>/);
  assert.match(html, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
  assert.doesNotMatch(html, /<script>/);
  assert.match(html, /link/);
  assert.doesNotMatch(html, /\]\(https:/);
  assert.match(html, /<br>/);
});
