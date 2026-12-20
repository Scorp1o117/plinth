// Public product wiring for the restricted audio entry and unchanged security boundaries.
// Run: node --test tools/test-audio-wiring.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const tree = path.join(desktop, '..', '..');
const moduleDir = path.join(desktop, 'ui', 'audio-workbench');

test('public wiring exposes an explicit audio entry, fixed IPC only, and keeps CSP/permissions unchanged', async () => {
  const html = readFileSync(path.join(desktop, 'ui/index.html'), 'utf8');
  assert.match(html, /<section class="view" data-view="audio" hidden aria-labelledby="h-audio"><\/section>/);
  assert.match(html, /<link rel="stylesheet" href="audio-workbench\/styles\.css">/);
  const screen = readFileSync(path.join(desktop, 'ui/js/screens/audio.js'), 'utf8');
  assert.match(screen, /createTauriAudioClient/);
  assert.match(screen, /createMemoryAudioPlayback/);
  assert.match(screen, /mountAudioWorkbench/);
  assert.doesNotMatch(screen, /fetch\s*\(/, 'the screen never fetches a gateway or arbitrary URL');
  assert.doesNotMatch(screen, /http:\/\/|https:\/\/|baseUrl|headers\s*:/, 'no URL, host or custom header is built in the UI');
  const settings = readFileSync(path.join(desktop, 'ui/js/screens/settings.js'), 'utf8');
  assert.match(settings, /data-action="open-audio"/);
  assert.match(settings, /data-action="audio-host-start"/);
  assert.match(settings, /data-action="audio-host-stop"/);
  assert.match(settings, /data-action="audio-host-refresh"/);
  assert.doesNotMatch(settings, /data-audio-host-(?:path|url|command|token|secret)/, 'host selection never asks for a path, URL, command or credential');
  const apiSource = readFileSync(path.join(desktop, 'ui/js/api.js'), 'utf8');
  for (const command of ['audio_hosts_status', 'audio_host_start', 'audio_host_stop']) {
    assert.ok(apiSource.includes(`'${command}'`), command);
  }
  assert.match(apiSource, /audioHostStart: \(req\) => call\('audio_host_start', req\)/);
  assert.match(apiSource, /audioHostStop: \(req\) => call\('audio_host_stop', req\)/);
  const main = readFileSync(path.join(desktop, 'ui/js/main.js'), 'utf8');
  assert.match(main, /import \* as audio from '\.\/screens\/audio\.js'/);
  assert.match(main, /const SCREENS = \{ workspace, instances, models, engines, prepare, downloads, chat, tuning, params, assets, monitor, audio, settings, feedback, help \}/);
  const conf = JSON.parse(readFileSync(path.join(desktop, 'tauri.conf.json'), 'utf8'));
  assert.equal(conf.app.security.csp, "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self' ipc: http://ipc.localhost; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
  const caps = JSON.parse(readFileSync(path.join(desktop, 'capabilities/default.json'), 'utf8'));
  assert.deepEqual(caps.permissions, ['core:default', 'dialog:allow-open']);
  const ipcSource = readFileSync(path.join(moduleDir, 'ipc-client.js'), 'utf8');
  assert.doesNotMatch(ipcSource, /baseUrl|headers\s*:|http:\/\/|https:\/\//, 'the IPC adapter accepts no URL or headers');
  for (const command of ['audio_transcribe', 'audio_speech', 'audio_cancel']) {
    assert.ok(ipcSource.includes(`'${command}'`) || ipcSource.includes(`"${command}"`), command);
  }
  const i18n = await import(pathToFileURL(path.join(desktop, 'ui/js/i18n.js')));
  i18n.setCatalogs({ 'zh-CN': JSON.parse(readFileSync(path.join(desktop, 'ui/i18n/zh-CN.json'), 'utf8')), en: JSON.parse(readFileSync(path.join(desktop, 'ui/i18n/en.json'), 'utf8')) });
  const { parse, TITLES } = await import(pathToFileURL(path.join(desktop, 'ui/js/routes.js')));
  assert.ok(TITLES.audio);
  assert.equal(parse('#/audio').view, 'audio');
  assert.equal(parse('#/audio').panel, 'audio');
  const rail = readFileSync(path.join(desktop, 'ui/js/rail.js'), 'utf8');
  // The existing rail order and its tests stay untouched; the explicit entry lives in Settings and #/audio.
  assert.deepEqual([...rail.matchAll(/\{ id: '(\w+)'/g)].map((m) => m[1]), ['workspace', 'instances', 'models', 'engines', 'chat', 'monitor', 'settings', 'help']);
  const workspace = readFileSync(path.join(tree, 'Cargo.toml'), 'utf8');
  assert.match(workspace, /^\[workspace\]\s*$/m);
  assert.equal(path.relative(tree, desktop), path.join('crates', 'plinth-desktop'));
});

test('audio host controls allow stop during readiness without holding the desktop slot', () => {
  const hosts = readFileSync(path.join(desktop, 'src/real/audio_hosts.rs'), 'utf8');
  const start = hosts.split('pub async fn audio_host_start(')[1].split('pub async fn audio_host_stop(')[0];
  assert.match(start, /gw\.audio_host_control\(kind\)\s*\};[\s\S]*control\s*\.start\(/);
  assert.match(start, /control\.published_on\(gw\)/);
  const settings = readFileSync(path.join(desktop, 'ui/js/screens/settings.js'), 'utf8');
  assert.match(settings, /if \(ready \|\| starting\)[\s\S]*?data-action="audio-host-stop"/);
  assert.match(settings, /if \(active\?\.stopping\) return/);
});

test('speech host options keep explicit names and numeric IDs independent of defaults', async () => {
  const { speechHostOptions } = await import('../ui/audio-workbench/host-options.js');
  assert.deepEqual(speechHostOptions('', ''), {});
  assert.deepEqual(speechHostOptions(' 甲 ', '0'), { tts_voice: ' 甲 ', tts_sid: 0 });
  assert.deepEqual(speechHostOptions('2', ''), { tts_voice: '2' });
  assert.deepEqual(speechHostOptions('', '2147483647'), { tts_sid: 2147483647 });
  for (const sid of ['-1', '1.0', '1e3', ' ', '2147483648', '0x2']) {
    assert.equal(speechHostOptions('voice', sid), null);
  }
  for (const name of ['  ', 'a\nb', 'x'.repeat(257)]) assert.equal(speechHostOptions(name, ''), null);
  const settings = readFileSync(path.join(desktop, 'ui/js/screens/settings.js'), 'utf8');
  assert.match(settings, /kind === 'speech' \? speechHostOptions\(/);
  assert.match(settings, /api\.audioHostStart\(\{ kind, engine_id, model_id, \.\.\.options \}\)/);
  for (const lang of ['en', 'zh-CN']) {
    const copy = JSON.parse(readFileSync(path.join(desktop, 'ui/i18n', lang + '.json'), 'utf8'));
    for (const key of ['voice', 'sid', 'voice_help', 'voice_invalid']) {
      assert.ok(copy['audio.host_' + key]);
      assert.ok(settings.includes("t('audio.host_" + key + "')"));
    }
  }
});
