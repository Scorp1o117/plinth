// Issue #80, first stage: "copy download links". The backend builds the addresses (the downloader's own URL
// function, the model file first); ui/js/links.js turns that list into the clipboard text — one URL per line,
// no blank line, no repeated address. These cases pin that text without a webview (the module is imported as a
// data URL, the way tools/test-model-identity.mjs does it).
// Run: node --test tools/test-download-links.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const source = readFileSync(path.join(here, '..', 'ui', 'js', 'links.js'), 'utf8');
const { linksText } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

const first = 'https://huggingface.co/o/big-GGUF/resolve/main/big-00001-of-00002.gguf';
const second = 'https://huggingface.co/o/big-GGUF/resolve/main/big-00002-of-00002.gguf';

test('the model file is the first line and the companions follow it, one URL per line', () => {
  assert.equal(linksText([first, second]), `${first}\n${second}`);
  assert.equal(linksText([first, second]).split('\n').length, 2);
});

test('nothing but addresses reach the clipboard: blanks, non-strings and repeats are dropped', () => {
  assert.equal(linksText([first, '', '  ', second, first, null, 42, undefined]), `${first}\n${second}`);
  assert.equal(linksText(['  ' + first + '  ']), first, 'surrounding spaces are trimmed, not copied');
});

test('nothing to copy is an empty string, never a stray line break', () => {
  for (const empty of [[], ['', ' '], null, undefined, 'not a list']) assert.equal(linksText(empty), '');
  assert.ok(!linksText([]).includes('\n'));
});
