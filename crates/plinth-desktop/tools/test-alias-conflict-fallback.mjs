// Targeted synthetic verification for the bilingual fallback when instance_alias_conflict lacks alias/other.
// Run: node --test tools/test-alias-conflict-fallback.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-alias-conflict-'));
mkdirSync(dir, { recursive: true });
for (const name of ['i18n.js', 'launchcheck.js']) cpSync(path.join(ui, 'js', name), path.join(dir, name));
writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
const file = (name) => pathToFileURL(path.join(dir, name));
const i18n = await import(file('i18n.js'));
const { launchIssue, launchNotice } = await import(file('launchcheck.js'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n/zh-CN.json'), 'utf8'));
const en = JSON.parse(readFileSync(path.join(ui, 'i18n/en.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
after(() => rmSync(dir, { recursive: true, force: true }));

const esc = (v) => String(v).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

const expected = {
  en: {
    full: (alias, other) => `The name ${alias} is already used by instance ${other}; choose a different name.`,
    fallback: 'The requested name conflicts with an existing instance. Check the instance names and model aliases in the instances list, then choose a different name.',
  },
  'zh-CN': {
    full: (alias, other) => `名字 ${alias} 已被实例 ${other} 使用，请换一个名字`,
    fallback: '请求的名字与已有实例冲突。请到实例列表核对已有实例名和模型别名，再换一个名字',
  },
};

test('alias conflict keeps the original message with both params and uses the neutral bilingual fallback when either is missing', () => {
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    const complete = [
      ['shared-id', 'alpha'],
      ['other', 'alpha'],
      ['shared-id', 'other'],
      ['none', 'alpha'],
      ['shared-id', 'none'],
      ['other', 'none'],
      ['none', 'other'],
      ['select', 'other'],
    ];
    assert.equal(i18n.t('msg.instance_alias_conflict.incomplete'), expected[lang].fallback);
    for (const [alias, other] of complete) {
      const params = { alias, other };
      const want = expected[lang].full(alias, other);
      assert.equal(i18n.t('msg.instance_alias_conflict', params), want, `${lang} direct t ${JSON.stringify(params)}`);
      assert.equal(i18n.msgText({ code: 'instance_alias_conflict', params }), want, `${lang} msgText ${JSON.stringify(params)}`);
      assert.deepEqual(i18n.msgParts({ code: 'instance_alias_conflict', params }), { what: want, why: '' }, `${lang} msgParts ${JSON.stringify(params)}`);
      // launchIssue/launchNotice read msg.<code> directly, like workspace and errorBlock.
      assert.equal(launchIssue({ code: 'instance_alias_conflict', params }).reason, want, `${lang} launchIssue ${JSON.stringify(params)}`);
      const fullHtml = launchNotice({ code: 'instance_alias_conflict', params }, { preview: true });
      assert.ok(fullHtml.includes(esc(want)), `${lang} launchNotice ${JSON.stringify(params)}`);
    }
    // The fix is local to this message: global selectKey and other messages keep their none/other behavior.
    const selectTemplate = '{v, select, none {MISSING} other {VALUE {v}}}';
    assert.equal(i18n.render(selectTemplate, { v: 'none' }), 'MISSING');
    assert.equal(i18n.render(selectTemplate, {}), 'MISSING');
    assert.equal(i18n.render(selectTemplate, { v: 'other' }), 'VALUE other');
    const otherMissing = i18n.t('engupd.derived.small_rebuild', { size: null });
    const otherNone = i18n.t('engupd.derived.small_rebuild', { size: 'none' });
    assert.equal(otherNone, otherMissing, `${lang}: other messages leave literal none on the none branch`);
    const otherSized = i18n.t('engupd.derived.small_rebuild', { size: 50_000_000 });
    assert.notEqual(otherSized, otherMissing, `${lang}: other select messages still reach their other branch`);
    assert.ok(otherSized.includes('50000000'), `${lang}: other select messages still render their value`);

    for (const params of [{}, { alias: 'shared-id' }, { other: 'alpha' }, { alias: '', other: 'alpha' }, { alias: 'shared-id', other: '' }, { alias: null, other: 'alpha' }, { alias: 'shared-id', other: null }, { alias: null, other: null }]) {
      const said = i18n.msgText({ code: 'instance_alias_conflict', params });
      assert.equal(said, expected[lang].fallback, `${lang} ${JSON.stringify(params)}`);
      assert.ok(!said.includes('  ') && !said.includes('none'), `${lang}: no empty placeholder leaks`);
      assert.deepEqual(i18n.msgParts({ code: 'instance_alias_conflict', params }), { what: expected[lang].fallback, why: '' });
      const issue = launchIssue({ code: 'instance_alias_conflict', params });
      assert.equal(issue.reason, expected[lang].fallback, `${lang} launchIssue ${JSON.stringify(params)}`);
      assert.equal(issue.action, 'open-logs', `${lang}: existing launch action is unchanged`);
      const html = launchNotice({ code: 'instance_alias_conflict', params }, { preview: true });
      assert.ok(html.includes(esc(expected[lang].fallback)), `${lang}: launch notice draws the fallback`);
      assert.ok(!html.includes('The name  ') && !html.includes('名字  '), `${lang}: no empty placeholders in HTML`);
    }
  }
});
