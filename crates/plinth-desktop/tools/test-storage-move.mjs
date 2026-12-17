// Settings -> Storage move prompts (#125 follow-up): kept paths (kept source copies and a displaced target
// directory whose late writes survived cleanup) must reach the visible toast on every ending, and the wording
// must point at the real surviving folders rather than telling the person nothing was left there.
// Run: node --test tools/test-storage-move.mjs
import assert from 'node:assert/strict';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { after, test } from 'node:test';

const settingsJs = readFileSync(new URL('../ui/js/screens/settings.js', import.meta.url), 'utf8');
const catalogs = Object.fromEntries(['en', 'zh-CN'].map((lang) => [
  lang, JSON.parse(readFileSync(new URL(`../ui/i18n/${lang}.json`, import.meta.url), 'utf8')),
]));

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-storage-move-'));
after(() => rmSync(dir, { recursive: true, force: true }));
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
copyFileSync(new URL('../ui/js/i18n.js', import.meta.url), path.join(dir, 'i18n.js'));
const start = settingsJs.indexOf('function moveKeptText(p) {');
assert.ok(start >= 0, 'settings.js defines moveKeptText');
const end = settingsJs.indexOf('\n}', start) + 2;
writeFileSync(path.join(dir, 'move-text.js'), [
  "import { th } from './i18n.js';",
  settingsJs.slice(start, end),
  'export { moveKeptText };',
].join('\n'));
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')));
const { moveKeptText } = await import(pathToFileURL(path.join(dir, 'move-text.js')));
i18n.setCatalogs(catalogs);

test('the kept-path notice names every surviving folder in both languages', () => {
  const kept = ['I:\\Plinth\\store', 'I:\\Plinth2\\.plinth-target-0123456789abcdef'];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const template = catalogs[lang]['storage.move_kept'];
    assert.ok(template.includes('{paths}'), `${lang} notice has the paths parameter`);
    const text = moveKeptText({ left_behind: kept });
    for (const p of kept) assert.ok(text.includes(p), `${lang} notice names ${p}: ${text}`);
    assert.ok(!text.includes('{paths}'), `${lang} parameter is filled: ${text}`);
  }
  assert.equal(moveKeptText({ left_behind: [] }), '', 'no kept path means no extra sentence');
  assert.equal(moveKeptText({}), '', 'an older event without the field adds nothing');
});

test('every move ending appends the kept paths to the user-visible toast', () => {
  assert.match(settingsJs, /const kept = moveKeptText\(p\);/, 'the ending reads left_behind from the event');
  assert.match(settingsJs, /if \(done\) \{ toast\(withKept\(t\('storage\.move_done'\)\)\)/, 'done toast carries kept paths');
  assert.match(settingsJs, /else if \(cancelled\) toast\(withKept\(t\('storage\.move_cancelled'\)\), 'info'\)/, 'cancelled toast carries kept paths');
  assert.match(settingsJs, /else toast\(withKept\(p\.message \? msgText\(p\.message\) : t\('storage\.move_failed'\)\), 'error'\)/, 'failed toast keeps the original message and adds kept paths');
  assert.doesNotMatch(settingsJs, /storage\.move_done[^\n]*without/, 'no wording claims the folder was deleted');
});
