// Issue #271: displayed folder size is not extra disk allocation.
import assert from 'node:assert/strict';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { after, test } from 'node:test';

const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-import-storage-'));
after(() => rmSync(dir, { recursive: true, force: true }));
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
for (const name of ['i18n.js', 'importstorage.js']) {
  copyFileSync(new URL('../ui/js/' + name, import.meta.url), path.join(dir, name));
}
const i18n = await import(pathToFileURL(path.join(dir, 'i18n.js')));
const { importStorageHtml } = await import(pathToFileURL(path.join(dir, 'importstorage.js')));
const catalogs = Object.fromEntries(['en', 'zh-CN'].map((lang) => [
  lang, JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url), 'utf8')),
]));
i18n.setCatalogs(catalogs);
const scan = { candidates: [{ id: 'local/model', bytes: 70e9 }] };
const report = (linked, referenced) => ({ bytes_total: linked + referenced, bytes_linked: linked, bytes_referenced: referenced, source_independent: !referenced });
const receipt = (...imported) => ({ ...scan, added: true, imported });

test('bilingual scan discloses 0 B extra model data even if volume detection is inconclusive', () => {
  for (const lang of Object.keys(catalogs)) {
    i18n.setLanguage(lang);
    const html = importStorageHtml({ ...scan, same_volume: true });
    assert.equal(html, importStorageHtml({ ...scan, same_volume: false }));
    assert.match(html, /0 B/);
    assert.doesNotMatch(html, /70 GB/);
    assert.ok(html.includes(catalogs[lang]['models.import_storage_preview']));
  }
  assert.equal(importStorageHtml({ candidates: [] }), '');
});

test('same-volume or deduplicated models do not need the source folder', () => {
  i18n.setLanguage('en');
  const html = importStorageHtml(receipt(report(70e9, 0)));
  assert.match(html, /Hard-linked or reused from the library: 70\.0 GB/);
  assert.match(html, /does not need the original folder/);
  assert.doesNotMatch(html, /Keep the original folder/);
});

test('cross-volume result retains the source even for a small companion', () => {
  i18n.setLanguage('en');
  const html = importStorageHtml(receipt(report(0, 32_000)));
  assert.match(html, /Used in place: 32000 B/);
  assert.match(html, /Keep the original folder/);
  assert.doesNotMatch(html, /does not need the original folder/);
});

test('mixed and refreshed results preserve both placements and source dependency', () => {
  i18n.setLanguage('zh-CN');
  const html = importStorageHtml({ ...receipt(report(28e9, 0), report(5e9, 2e9)), refreshed: true });
  assert.match(html, /复用库内文件：33\.0 GB/);
  assert.match(html, /原地引用：2\.00 GB/);
  assert.match(html, /请保留原位置/);
  assert.match(html, /没有重复添加/);
});

test('older/mock or partial results never claim the original folder can be moved', () => {
  i18n.setLanguage('en');
  for (const input of [receipt(), receipt(report(70e9, 0), { bytes_linked: 1 })]) {
    const html = importStorageHtml(input);
    assert.match(html, /File placement was not reported/);
    assert.doesNotMatch(html, /does not need the original folder/);
  }
});

test('both languages require explicit verification for every selected model and zero-byte companion', () => {
  for (const lang of Object.keys(catalogs)) {
    i18n.setLanguage(lang);
    const ok = { ...report(42, 0), id: 'local/model' };
    const independent = catalogs[lang]['models.import_storage_independent'];
    assert.ok(importStorageHtml(receipt(ok)).includes(independent));
    for (const input of [
      receipt({ ...ok, source_independent: undefined }),
      receipt({ ...ok, source_independent: false }),
      receipt({ ...ok, bytes_total: 43 }),
      { ...receipt(ok), selected: [ok.id, 'local/missing'] },
      { ...receipt(ok), error: 'read failed' },
    ]) {
      const html = importStorageHtml(input);
      assert.ok(html.includes(catalogs[lang]['models.import_storage_unknown']));
      assert.ok(!html.includes(independent));
    }
  }
});
