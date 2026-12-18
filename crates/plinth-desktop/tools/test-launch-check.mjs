// node --test tools/test-launch-check.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { msgText, setCatalogs, setLanguage, t } from '../ui/js/i18n.js';
import { beforeLaunch, launchAdvice, launchIssue, launchNotice } from '../ui/js/launchcheck.js';

for (const lang of ['zh-CN', 'en']) {
  setCatalogs({ [lang]: JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url))) });
}
const ready = { listening: true, address: '127.0.0.1:17870' };
const installed = { installed: true, support: { level: 'works' } };
const conflict = { code: 'gateway_port_taken', params: { port: 17870 } };

test('the bound gateway is our own, a stale error cannot override it, and unknown facts do not refuse starts', () => {
  assert.equal(beforeLaunch({ ...ready, error: conflict }, installed), null);
  assert.equal(beforeLaunch(null, undefined, {}), null);
  assert.equal(beforeLaunch(ready, { installed: false, linked: true }), null);
  assert.equal(beforeLaunch(ready, { ...installed, support: { level: 'limited' } }), null);
  assert.equal(beforeLaunch({ listening: false, error: conflict }, installed).severity, 'block');
  assert.equal(beforeLaunch(ready, { installed: false }).code, 'qeng_not_installed');
});

test('build folder, support and memory evidence are advisory, and are specific to the selected engine', () => {
  const runtime = beforeLaunch(ready, { ...installed, launch_missing_runtime: ['nvblas64_13.dll'] });
  assert.equal(runtime.severity, 'block');
  assert.match(launchNotice(runtime, { preview: true }), /nvblas64_13.dll/);
  assert.equal(launchIssue(runtime).action, 'choose-engine');
  // A support list and an estimate are labels beside Start: the person may still try and the engine decides.
  const support = beforeLaunch(ready, { ...installed, support: { level: 'unsupported' } });
  assert.equal(support.code, 'launch_support');
  assert.equal(support.severity, 'warn');
  const estimate = beforeLaunch(ready, installed, { level: 'insufficient' });
  assert.equal(estimate.code, 'launch_memory');
  assert.equal(estimate.severity, 'warn');
  assert.notEqual(launchIssue(estimate).reason, launchIssue({ code: 'start_out_of_memory' }).reason);
  assert.equal(beforeLaunch(ready, installed, { level: 'smooth' }), null);
  // The advice is drawn as a caution with the same next step: no disabled control and no automatic retry.
  const html = launchAdvice(estimate);
  assert.match(html, /class="notice caution/);
  assert.match(html, /data-action="open-params"/);
  assert.doesNotMatch(html, /aria-disabled|prep-retry/);
});

test('typed failures lead to one relevant navigation action, with no automatic retry or download', () => {
  for (const [code, action] of Object.entries({
    gateway_port_taken: 'open-settings', start_port_in_use: 'open-logs', qeng_not_installed: 'choose-location',
    strata_tokenizer_missing: 'choose-location', start_unknown_arch: 'choose-engine', start_out_of_memory: 'open-params',
    unexpected: 'open-logs', start_failed: 'open-logs',
  })) {
    const html = launchNotice({ code }, { downloaded: true });
    assert.equal(html.match(/data-action=/g)?.length, 1);
    assert.ok(html.includes('data-action="' + action + '"'), html);
    assert.match(html, /<details><summary>/);
    assert.doesNotMatch(html, /prep-retry|aria-disabled|ws-main|retry_launch/);
  }
});

test('launch preparation shows the actual write size and free space, including unknown space (#351)', () => {
  for (const [lang, known, unknown] of [
    ['en', '189 GB free on drive D', 'free space on drive D is unknown'],
    ['zh-CN', 'D 盘剩余 189 GB', 'D 盘剩余空间未知'],
  ]) {
    setLanguage(lang);
    const code = 'qeng_needs_convert', params = { engine: 'PolyStrata', size: 14_000_000, drive: 'D', free: 203_176_484_864 };
    const issue = launchIssue({ code, params });
    assert.match(issue.reason, /14 MB/);
    assert.ok(issue.reason.includes(known), issue.reason);
    const html = launchNotice({ code, params });
    assert.match(html, /14 MB/);
    assert.equal(html.match(/data-action=/g)?.length, 1);
    assert.match(html, /data-action="choose-location"/);
    assert.match(launchIssue({ code, params: { ...params, size: 36_880_329_671 } }).reason, /36\.9 GB/);
    const noReading = launchIssue({ code, params: { ...params, free: null } });
    assert.match(noReading.reason, /14 MB/);
    assert.ok(noReading.reason.includes(unknown), noReading.reason);
    // Older entries may not have stored conversion measurements. Keep the heading, not a blank size or drive.
    const old = launchIssue({ code, params: { engine: 'PolyStrata' } });
    assert.equal(old.action, 'choose-location');
    assert.equal(old.reason, t('msg.qeng_needs_convert.what', { engine: 'PolyStrata' }));
  }
});

test('only drive letters name a drive; preparation sizes survive Unix, UNC and missing labels (#351)', () => {
  const code = 'qeng_needs_convert';
  const free = 203_176_484_864;
  for (const [lang, known, unknown, driveWord] of [
    ['en', '189 GB free at the conversion destination', 'free space at the conversion destination is unknown', 'on drive'],
    ['zh-CN', '转换目标位置剩余 189 GB', '转换目标位置剩余空间未知', '盘剩余'],
  ]) {
    setLanguage(lang);
    for (const drive of ['/', '\\', '/mnt/private', '\\\\private\\share', 'D\n', null, undefined, '']) {
      const params = { engine: 'PolyStrata', size: 14_000_000, drive, free };
      const issue = launchIssue({ code, params });
      assert.match(issue.reason, /14 MB/);
      assert.ok(issue.reason.includes(known), issue.reason);
      assert.ok(!issue.reason.includes(driveWord), issue.reason);
      const html = launchNotice({ code, params });
      assert.doesNotMatch(html, /private|share/);
      assert.match(html, /data-action="choose-location"/);
      assert.equal(html.match(/data-action=/g)?.length, 1);
      const noReading = launchIssue({ code, params: { ...params, free: null } });
      assert.match(noReading.reason, /14 MB/);
      assert.ok(noReading.reason.includes(unknown), noReading.reason);
    }
    const zero = launchIssue({ code, params: { engine: 'PolyStrata', size: 0, drive: '/', free: 0 } });
    assert.match(zero.reason, /0 MB.*0 MB/);
    const windows = launchIssue({ code, params: { engine: 'PolyStrata', size: 14_000_000, drive: 'd', free } });
    assert.ok(windows.reason.includes(lang === 'en' ? 'free on drive D' : 'D 盘剩余'), windows.reason);
  }
});

test('loader errors on both platforms, mismatched binaries and unknown exits keep distinct guidance', () => {
  const issue = (reason) => launchIssue({ code: 'start_failed', params: { reason } });
  for (const msg of ['exit code -1073741515', '0xc0000135', 'missing foo.dll', 'libfoo.so: cannot open shared object file']) {
    assert.equal(issue(msg).action, 'choose-engine');
    assert.equal(issue(msg).reason, issue('os error 126').reason);
  }
  assert.notEqual(issue('no kernel image is available').reason, issue('os error 126').reason);
  assert.equal(issue('unknown exit code').action, 'open-logs');
  assert.equal(issue('runtime.dll loaded').action, 'open-logs');
});

test('historical diagnostics are escaped, deduplicated and scrubbed before truncation', () => {
  const detail = '<img src=x> --api-key secretValue https://user:pass@host/file?sig=bad C:\\Users\\Alice\\test /home/Bob/log Authorization: Bearer short';
  const html = launchNotice({ code: 'start_failed', params: { detail, engine_error: detail, run_dir: 'hidden', reason: 'x'.repeat(506) + ' token=longPrivateValue' } });
  assert.doesNotMatch(html, /<img|secretValue|Alice|Bob|hidden|short|longPr|user:pass|sig=bad/);
  assert.equal(html.match(/&lt;img/g)?.length, 1);
});

test('download completion is scoped to a launch failure and reworded on language change', () => {
  for (const [lang, expected] of [['en', 'Download complete'], ['zh-CN', '已下载']]) {
    setLanguage(lang);
    assert.ok(launchNotice(conflict, { downloaded: true }).includes(expected));
    assert.ok(!launchNotice(conflict, { preview: true }).includes(expected));
    assert.match(launchNotice(conflict), /17870/);
    assert.doesNotMatch(launchNotice(conflict, { button: false }), /<button|launchCheck\./);
  }
});

test('invalid launch files lead to the parameter editor', () => {
  assert.equal(launchIssue({code:'params_file_invalid'}).action, 'open-params');
});

test('missing shard and PLE messages name a downloader rename only when a renamed copy was given', () => {
  const missing = 'Qwen4-35B-A3B-UD-Q6_K_XL-00002-of-00002.gguf';
  const renamed = 'Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-00002-of-00002-2.gguf';
  for (const [lang, generic, specific, genericZh, specificZh, qualify] of [
    ['en', 'If a download tool renamed a part', 'looks renamed by a downloader', '', '', 'once every piece is in place'],
    ['zh-CN', '', '', '如果某个分片被下载工具改了名', '看起来被下载工具改了名', '所有分片就位后'],
  ]) {
    setLanguage(lang);
    const shard = { expected: 2, missing };
    const ple = { model: 'Qwen4-35B-A3B-UD-Q6_K_XL-00001-of-00002.gguf', tensor: 'per_layer_token_embd.weight', file: missing };
    // Missing value, null, empty string and the literal "none" all choose the none branch.
    for (const renamedParams of [{}, { renamed: null }, { renamed: '' }, { renamed: 'none' }]) {
      const shardText = msgText({ code: 'shard_missing', params: { ...shard, ...renamedParams } });
      assert.ok(shardText.includes(missing), `${lang}: ${shardText}`);
      assert.ok(shardText.includes(lang === 'en' ? generic : genericZh), `${lang}: ${shardText}`);
      assert.ok(!shardText.includes(lang === 'en' ? specific : specificZh), `${lang}: ${shardText}`);
      assert.ok(!shardText.includes('  '), `${lang}: ${shardText}`);
      const pleText = msgText({ code: 'strata_no_ple_source', params: { ...ple, ...renamedParams } });
      assert.ok(!pleText.includes(lang === 'en' ? specific : specificZh), `${lang}: ${pleText}`);
      assert.ok(!pleText.includes(lang === 'en' ? 'downloader' : '下载工具'), `${lang}: ${pleText}`);
      assert.ok(pleText.includes(qualify), `${lang}: ${pleText}`);
    }
    // A real renamed file name is still named and called out in both languages.
    for (const name of [missing, renamed]) {
      const shardText = msgText({ code: 'shard_missing', params: { ...shard, renamed: name } });
      assert.ok(shardText.includes(name) && shardText.includes(lang === 'en' ? specific : specificZh), `${lang}: ${shardText}`);
      assert.ok(!shardText.includes(lang === 'en' ? generic : genericZh), `${lang}: ${shardText}`);
      assert.ok(!shardText.includes('  '), `${lang}: ${shardText}`);
      const pleText = msgText({ code: 'strata_no_ple_source', params: { ...ple, renamed: name } });
      assert.ok(pleText.includes(name) && pleText.includes(lang === 'en' ? specific : specificZh), `${lang}: ${pleText}`);
      assert.ok(!pleText.includes('  '), `${lang}: ${pleText}`);
    }
  }
});

test('flat coded launch failures keep the backend sentence and its next step', () => {
  setLanguage('en');
  const detail = "this model's launch file starts Strata; this start uses llama.cpp. Change the engine in Prepare or edit the file.";
  const invalid = { code: 'params_file_invalid', params: { detail } };
  const issue = launchIssue(invalid);
  assert.equal(issue.action, 'open-params');
  assert.match(issue.reason, /This launch file cannot be used: this model's launch file starts Strata; this start uses llama\.cpp\. Change the engine in Prepare or edit the file\./);
  assert.doesNotMatch(issue.reason, /cause is unclear/i);
  assert.match(launchNotice(invalid), /this model(?:'|&#39;)s launch file starts Strata/);
  // The other flat Text codes routed to the parameter editor carry their detail/path too, not the unknown fallback.
  assert.match(launchIssue({ code: 'params_file_conflict', params: { path: 'C:/models/m.launch.json' } }).reason, /m\.launch\.json changed outside Plinth/);
  assert.match(launchIssue({ code: 'params_file_unwritable', params: { detail: 'permission denied' } }).reason, /permission denied/);
  assert.match(launchIssue({ code: 'invalid_preset', params: { detail: 'bad preset' } }).reason, /bad preset/);
});

test('an unready Basalt Python is explained in the start notice without suggesting a model download (#375)', () => {
  for (const lang of ['en', 'zh-CN']) {
    setLanguage(lang);
    for (const mode of ['downloaded', 'imported']) {
      const e = { code: 'basalt_serve_python_unready', params: { version: 'v0.8.0', mode,
        detail: 'the Python environment of /home/example/strata-control/python lacks pypdf and has pillow 13.0.0 (uv.lock: 12.3.0)' } };
      const issue = launchIssue(e);
      assert.equal(issue.action, 'choose-engine');
      assert.match(issue.reason, /Basalt v0.8.0/);
      assert.match(issue.reason, /pypdf.*pillow 13.0.0.*12.3.0/);
      assert.doesNotMatch(launchNotice(e), /home\/example/);
      assert.match(issue.reason, mode === 'downloaded' ? /isolated|独立/ : /\.venv/);
    }
  }
  setLanguage('en');
});
