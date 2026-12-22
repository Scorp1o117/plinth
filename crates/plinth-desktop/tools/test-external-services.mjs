// Explicit external inference service registration: metadata only, no network, creds, BYOK or local instance.
// Run: node --test tools/test-external-services.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { addExternalService, describeService, removeExternalService } from '../ui/js/service-discovery.mjs';

const cases = JSON.parse(readFileSync(new URL('./service-url-cases.json', import.meta.url), 'utf8'));
const source = (path) => readFileSync(new URL('../ui/' + path, import.meta.url), 'utf8');

test('the shared description cases stay in step with validation and registration', () => {
  for (const { protocol, baseUrl, expected } of cases) {
    if (expected) {
      assert.deepEqual(describeService(protocol, baseUrl), expected, `${protocol} ${baseUrl}`);
    } else {
      assert.throws(() => describeService(protocol, baseUrl),
        (error) => error instanceof TypeError && (baseUrl === '' || !error.message.includes(baseUrl)),
        `${protocol} ${baseUrl}`);
    }
  }
});

test('registration canonicalizes trailing slashes once, preserves middle paths, dedupes and never mutates input', () => {
  const input = [{ protocol: 'openai', baseUrl: 'https://api.example.invalid//tenant//v1', modelsUrl: 'ignored' }];
  const same = addExternalService(input, 'openai', 'https://api.example.invalid//tenant//v1///');
  assert.equal(same.added, false);
  assert.deepEqual(same.services, [{ protocol: 'openai', baseUrl: 'https://api.example.invalid//tenant//v1' }]);
  assert.notEqual(same.services, input);
  assert.equal(input.length, 1);
  assert.deepEqual(same.description, {
    protocol: 'openai',
    baseUrl: 'https://api.example.invalid//tenant//v1',
    modelsUrl: 'https://api.example.invalid//tenant//v1/models',
  });
  assert.deepEqual(addExternalService([], 'openai', same.description.baseUrl).description, same.description,
    'the canonical form is a fixed point');
  for (const spelling of ['https://api.example.invalid//tenant//v1/', 'https://api.example.invalid//tenant//v1//']) {
    const again = addExternalService(input, 'openai', spelling);
    assert.equal(again.added, false, spelling);
    assert.deepEqual(again.description, same.description, `${spelling} does not drift`);
  }

  const added = addExternalService(input, 'ollama', 'https://api.example.invalid///');
  assert.equal(added.added, true);
  assert.deepEqual(added.services, [
    { protocol: 'openai', baseUrl: 'https://api.example.invalid//tenant//v1' },
    { protocol: 'ollama', baseUrl: 'https://api.example.invalid/api' },
  ]);
  assert.equal(input.length, 1, 'input stays untouched');

  const removed = removeExternalService(added.services, 'openai', 'https://api.example.invalid//tenant//v1///');
  assert.equal(removed.removed, true);
  assert.deepEqual(removed.services, [{ protocol: 'ollama', baseUrl: 'https://api.example.invalid/api' }]);
  assert.equal(removeExternalService(removed.services, 'openai', 'https://api.example.invalid//tenant//v1').removed, false);
  assert.equal(removeExternalService(removed.services, 'ollama', 'https://api.example.invalid/other/api//').removed, false);

  for (const [protocol, baseUrl] of [['auto', 'http://localhost'], ['openai', 'localhost'], ['ollama', 'https://localhost/?key=fake']]) {
    assert.throws(() => addExternalService([], protocol, baseUrl), TypeError);
    assert.throws(() => removeExternalService([], protocol, baseUrl), TypeError);
  }
});

test('the Settings card registers through the existing settings command with metadata only', () => {
  const settings = source('js/screens/settings.js');
  assert.match(settings, /import \{ addExternalService, describeService, removeExternalService \} from '\.\.\/service-discovery\.mjs'/);
  const card = settings.slice(settings.indexOf('function externalServicesCard()'), settings.indexOf('// Keep controls mounted'));
  assert.ok(card.length > 0, 'the card exists');
  assert.match(card, /external_services\.title/);
  assert.match(card, /external_services\.note/);
  assert.match(card, /id="s-ext-protocol"/);
  assert.match(card, /id="s-ext-url"/);
  assert.match(card, /data-action="ext-add"/);
  assert.match(card, /data-action="ext-remove"/);
  assert.match(card, /data-protocol="\$\{esc\(d\.protocol\)\}"/);
  assert.match(card, /describeService\(svc\?\.protocol, svc\?\.baseUrl\)/);
  assert.doesNotMatch(card, /type="password"|apiKey|saveByok|byok|fetch\(|listModels|XMLHttpRequest|WebSocket/i,
    'no key input, BYOK, model listing or networking in this card');

  const add = settings.slice(settings.indexOf("async 'ext-add'"), settings.indexOf("async 'ext-remove'"));
  assert.ok(add.length > 0, 'the add action exists');
  assert.match(add, /const protocol = document\.getElementById\('s-ext-protocol'\)\?\.value \|\| '';/);
  assert.match(add, /const url = \(document\.getElementById\('s-ext-url'\)\?\.value \|\| ''\)\.trim\(\);/);
  assert.match(add, /next = addExternalService\(S\.settings\?\.external_services \|\| \[\], protocol, url\)/);
  assert.match(add, /T\.extDraft = \{ protocol, url \}/);
  assert.match(add, /if \(await patch\(\{ external_services: next\.services \}, t\('external_services\.added'\)\)\) T\.extDraft = null;/);
  assert.doesNotMatch(add, /fetch\(|listModels|byok|api\.\w+\(|saveByok|XMLHttpRequest|WebSocket/i,
    'adding only saves settings through the existing patch path');
  assert.match(settings, /if \(extUrl && T\.extDraft\) extUrl\.value = T\.extDraft\.url;/);
  assert.match(settings, /if \(extProtocol && T\.extDraft\) extProtocol\.value = T\.extDraft\.protocol;/);
  assert.match(settings, /try \{ S\.settings = await api\.settings\(\); \} catch \{/);

  const remove = settings.slice(settings.indexOf("async 'ext-remove'"), settings.indexOf('// ---- the network check'));
  assert.ok(remove.length > 0, 'the remove action exists');
  assert.match(remove, /removeExternalService\(S\.settings\?\.external_services \|\| \[\], b\?\.dataset\?\.protocol \|\| '', b\?\.dataset\?\.url \|\| ''\)/);
  assert.match(remove, /await patch\(\{ external_services: next\.services \}, t\('external_services\.removed'\)\)/);
  assert.doesNotMatch(remove, /fetch\(|listModels|byok|api\.\w+\(|saveByok|XMLHttpRequest|WebSocket/i,
    'removing only saves settings through the existing patch path');
});

test('the catalogs describe registration as metadata and never as a local instance or key feature', () => {
  for (const [file, words] of [
    ['i18n/en.json', ['External inference services', 'not local instances', 'does not contact, probe, forward to, start or collect keys']],
    ['i18n/zh-CN.json', ['外部推理服务', '不是本地实例', '不会连接、探测、转发、启动这些服务，也不会收集密钥']],
  ]) {
    const catalog = JSON.parse(source(file));
    const text = catalog['external_services.title'] + ' ' + catalog['external_services.note'];
    for (const word of words) assert.ok(text.includes(word), `${file}: ${word}`);
  }
});
