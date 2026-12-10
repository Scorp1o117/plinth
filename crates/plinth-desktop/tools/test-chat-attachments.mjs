// The chat composer's attachment rules, without a window (issue #239).
//
// ui/js/attachments.js decides what a file is, how big it may be, and what the chip and the finished message show. It
// has no imports and no DOM, so it is loaded here as a data URL (the way tools/test-vision-state.mjs loads visionstate.js).
// The backend's own limits and lists are read from plinth-engines/src/attachments.rs and compared with the page's copy:
// the two must not drift, because the page refuses before it reads a byte and the backend refuses again for anything
// that gets through.
//
// Run: node --test tools/test-chat-attachments.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const load = async (rel) => import('data:text/javascript;base64,' + Buffer.from(readFileSync(path.join(ui, rel), 'utf8')).toString('base64'));

const A = await load('js/attachments.js');
const I = await load('js/i18n.js');
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
I.setCatalogs({ 'zh-CN': zh, en });
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const ico = (n) => `<svg class="icon sm" data-icon="${n}"></svg>`;
const h = { t: I.t, ico, esc, size: A.sizeLabel };

const file = (name, type, size) => ({ name, type, size });

// The backend's rules, read from its source so the two copies of a limit are checked against each other.
const rust = readFileSync(path.join(here, '..', '..', '..', 'crates', 'plinth-engines', 'src', 'attachments.rs'), 'utf8');
const rustNum = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: \\w+ = ([^;]+);`));
  assert.ok(m, `${name} is in attachments.rs`);
  return m[1].split('*').map((x) => Number(x.trim().replace(/_/g, ''))).reduce((a, b) => a * b, 1);
};
const rustList = (name) => {
  const m = rust.match(new RegExp(`pub const ${name}: &\\[&str\\] = &\\[([\\s\\S]*?)\\];`));
  assert.ok(m, `${name} is in attachments.rs`);
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]).sort();
};

test('the page and the backend refuse at the same limits', () => {
  assert.equal(A.ATTACH.image_bytes, rustNum('MAX_IMAGE_BYTES'));
  assert.equal(A.ATTACH.text_bytes, rustNum('MAX_TEXT_FILE_BYTES'));
  assert.equal(A.ATTACH.include_bytes, rustNum('MAX_TEXT_INCLUDED_BYTES'));
  assert.equal(A.ATTACH.count, rustNum('MAX_MESSAGE_ATTACHMENTS'));
  // and the same lists decide what a file is
  assert.deepEqual([...A.IMAGE_EXT].sort(), rustList('IMAGE_EXTENSIONS'));
  assert.deepEqual([...A.TEXT_EXT].sort(), rustList('TEXT_EXTENSIONS'));
  assert.deepEqual([...A.TEXT_NAMES].sort(), rustList('TEXT_NAMES'));
  assert.deepEqual([...A.BINARY_EXT].sort(), rustList('BINARY_EXTENSIONS'));
});

test('a file is a picture, text, or not sent in this stage', () => {
  assert.equal(A.kindOf('shot.png', ''), 'image');
  assert.equal(A.kindOf('SHOT.JPEG', 'image/jpeg'), 'image');
  assert.equal(A.kindOf('pasted-image', 'image/png'), 'image', 'a pasted picture has no extension');
  assert.equal(A.kindOf('main.rs', ''), 'text');
  assert.equal(A.kindOf('README.md', ''), 'text');
  assert.equal(A.kindOf('Makefile', ''), 'text');
  assert.equal(A.kindOf('notes', 'text/plain'), 'text');
  // this stage does not send documents, archives, media or model files
  for (const n of ['scan.pdf', 'report.docx', 'sheet.xlsx', 'song.mp3', 'clip.mp4', 'data.zip', 'model.gguf', 'w.woff2', 'shot.ico']) {
    assert.equal(A.kindOf(n, 'text/plain'), null, `${n} must not ride in as text`);
  }
});

test('an unsupported type is refused in words, before the file is read', () => {
  const p = A.problemOf(file('scan.pdf', 'application/pdf', 1000), { vision: true });
  assert.equal(p.key, 'chat.attach_unsupported');
  assert.equal(p.params.name, 'scan.pdf');
  for (const lang of ['zh-CN', 'en']) {
    I.setLanguage(lang);
    assert.match(I.t(p.key, p.params), /scan\.pdf/, lang);
  }
});

test('a file over its limit is refused with its size and the limit', () => {
  const img = A.problemOf(file('big.png', 'image/png', A.ATTACH.image_bytes + 1), { vision: true });
  assert.equal(img.key, 'chat.attach_too_large');
  assert.equal(img.params.limit, '10 MB');
  const doc = A.problemOf(file('huge.txt', 'text/plain', A.ATTACH.text_bytes + 1), { vision: false });
  assert.equal(doc.key, 'chat.attach_too_large');
  assert.equal(doc.params.limit, '4.0 MB');
  // at the limit itself it is fine
  assert.equal(A.problemOf(file('big.png', 'image/png', A.ATTACH.image_bytes), { vision: true }), null);
  assert.equal(A.problemOf(file('huge.txt', 'text/plain', A.ATTACH.text_bytes), { vision: false }), null);
  I.setLanguage('zh-CN');
  assert.match(I.t(img.key, img.params), /10 MB/);
});

test('a picture on a text-only model is refused with the sentence to switch models', () => {
  const p = A.problemOf(file('shot.png', 'image/png', 1000), { vision: false });
  assert.equal(p.key, 'chat.pictures_need_a_vision_model');
  I.setLanguage('en');
  assert.match(I.t(p.key), /Switch to a vision model/);
  I.setLanguage('zh-CN');
  assert.match(I.t(p.key), /换成看图模型/);
  // a text file needs no eyes
  assert.equal(A.problemOf(file('a.txt', 'text/plain', 10), { vision: false }), null);
  // and on a vision model the picture goes through
  assert.equal(A.problemOf(file('shot.png', 'image/png', 1000), { vision: true }), null);
});

test('the composer keeps a list, refuses a ninth file and removes by position', () => {
  let list = [];
  for (let i = 0; i < A.ATTACH.count; i++) {
    const p = A.problemOf(file(`f${i}.txt`, 'text/plain', 1), { vision: false, count: list.length });
    assert.equal(p, null, `file ${i}`);
    list = A.addToList(list, { kind: 'text', name: `f${i}.txt`, size: 1, mime: 'text/plain', text: 'x' });
  }
  assert.equal(list.length, A.ATTACH.count);
  const ninth = A.problemOf(file('more.txt', 'text/plain', 1), { vision: false, count: list.length });
  assert.equal(ninth.key, 'chat.attach_too_many');
  assert.equal(ninth.params.count, A.ATTACH.count);
  assert.equal(A.addToList(list, { kind: 'text', name: 'more.txt' }).length, A.ATTACH.count, 'a full list does not grow');
  const removed = A.removeAt(list, 2);
  assert.equal(removed.length, A.ATTACH.count - 1);
  assert.ok(!removed.some((a) => a.name === 'f2.txt'));
  assert.equal(A.removeAt(list, 99).length, A.ATTACH.count, 'an index that is not there changes nothing');
  assert.deepEqual(A.removeAt(undefined, 0), []);
});

test('a picture keeps one data URL and a text file one string, and the wire value copies neither', () => {
  const img = { kind: 'image', name: 'shot.png', size: 12, mime: 'image/png', url: 'data:image/png;base64,AAAA' };
  const txt = { kind: 'text', name: 'a.txt', size: 3, mime: 'text/plain', text: 'abc' };
  assert.deepEqual(A.wire(img), { kind: 'image', name: 'shot.png', size: 12, mime: 'image/png', url: 'data:image/png;base64,AAAA' });
  assert.deepEqual(A.wire(txt), { kind: 'text', name: 'a.txt', size: 3, mime: 'text/plain', text: 'abc' });
  // the wire object carries the same string, not a second buffer
  assert.equal(A.wire(img).url, img.url);
  assert.equal(A.chipHtml(img, 0, h).match(/data:image\/png;base64,AAAA/g).length, 1, 'one copy in the chip');
  assert.equal(A.messageHtml(img, h).match(/data:image\/png;base64,AAAA/g).length, 1, 'one copy in the message');
});

test('the chip shows a thumbnail or the file name and size, and its remove button knows its position', () => {
  const img = { kind: 'image', name: 'shot.png', size: 2048, mime: 'image/png', url: 'data:image/png;base64,AAAA' };
  const chip = A.chipHtml(img, 3, h);
  assert.match(chip, /class="attach-thumb"/);
  assert.match(chip, /data-action="chat-unattach" data-i="3"/);
  assert.match(chip, /2\.0 KB/);
  I.setLanguage('zh-CN');
  assert.match(chip, /移除 shot\.png/);
  const txt = { kind: 'text', name: 'main.rs', size: 12, mime: '', text: 'fn main() {}' };
  const tchip = A.chipHtml(txt, 0, h);
  assert.match(tchip, /data-icon="file"/);
  assert.match(tchip, /main\.rs/);
  assert.doesNotMatch(tchip, /attach-thumb/);
  // the name is escaped, never injected
  const nasty = A.chipHtml({ kind: 'text', name: '<img src=x onerror=1>.txt', size: 1, text: '' }, 0, h);
  assert.doesNotMatch(nasty, /<img src=x/);
  assert.match(nasty, /&lt;img src=x/);
});

test('a long text file says only its head was sent', () => {
  const cut = { kind: 'text', name: 'big.log', size: A.ATTACH.include_bytes + 1, mime: '', text: 'x' };
  assert.equal(A.isTruncated(cut), true);
  I.setLanguage('en');
  const chip = A.chipHtml(cut, 0, h);
  assert.match(chip, /first 256 KB only/);
  I.setLanguage('zh-CN');
  assert.match(A.chipHtml(cut, 0, h), /只含前 256 KB/);
  const whole = { kind: 'text', name: 'small.log', size: A.ATTACH.include_bytes, mime: '', text: 'x' };
  assert.equal(A.isTruncated(whole), false);
  assert.doesNotMatch(A.chipHtml(whole, 0, h), /只含前/);
  // a message shows the same truth after sending
  I.setLanguage('en');
  assert.match(A.messageHtml(cut, h), /first 256 KB only/);
});

test('a size reads the way the rest of the app writes one', () => {
  assert.equal(A.sizeLabel(512), '512 B');
  assert.equal(A.sizeLabel(8192), '8.2 KB');
  assert.equal(A.sizeLabel(1_234_567), '1.2 MB');
  assert.equal(A.sizeLabel(12_000_000), '12 MB');
  assert.equal(A.sizeLabel(2_500_000_000), '2.5 GB');
  assert.equal(A.sizeLabel(undefined), '0 B');
});

test('every sentence the composer can show exists in both languages', () => {
  for (const k of ['chat.attach_a_file', 'chat.attach_remove_named', 'chat.attach_too_large', 'chat.attach_too_many', 'chat.attach_unsupported', 'chat.attach_read_failed', 'chat.attachment_truncated', 'chat.attachments', 'chat.drop_to_attach', 'chat.pictures_need_a_vision_model', 'msg.chat_attachment_count.what', 'msg.chat_attachment_count.why', 'msg.chat_attachment_size.what', 'msg.chat_attachment_size.why', 'msg.chat_attachment_type.what', 'msg.chat_attachment_type.why', 'msg.chat_vision_required.what', 'msg.chat_vision_required.why']) {
    assert.equal(typeof zh[k], 'string', `zh-CN ${k}`);
    assert.equal(typeof en[k], 'string', `en ${k}`);
  }
});
