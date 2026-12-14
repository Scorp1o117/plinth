// node --test tools/test-launch-check.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setCatalogs, setLanguage } from '../ui/js/i18n.js';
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
