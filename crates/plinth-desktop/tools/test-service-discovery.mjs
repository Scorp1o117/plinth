import { test } from 'node:test';
import assert from 'node:assert/strict';
import { describeService, parseModels } from '../lib/service-discovery.mjs';

test('explicit origins get protocol-specific model list paths', () => {
  assert.deepEqual(describeService('openai', 'http://127.0.0.1:9080/'), {
    protocol: 'openai', baseUrl: 'http://127.0.0.1:9080/v1',
    modelsUrl: 'http://127.0.0.1:9080/v1/models',
  });
  assert.deepEqual(describeService('ollama', 'http://[::1]:11434'), {
    protocol: 'ollama', baseUrl: 'http://[::1]:11434/api',
    modelsUrl: 'http://[::1]:11434/api/tags',
  });
});

test('custom API prefixes stay on the selected service, without double versioning', () => {
  for (const [protocol, prefix, path] of [
    ['openai', '/team/v1', 'models'], ['openai', '/other/v2', 'models'],
    ['ollama', '/proxy/api', 'tags'],
  ]) {
    const base = 'https://localhost:9443' + prefix;
    assert.equal(describeService(protocol, base + '/').modelsUrl, base + '/' + path);
  }
});

test('no implicit service, protocol fallback, credentials or input in errors', () => {
  for (const input of [undefined, '', 'localhost', 'file:///tmp', 'http:///localhost',
    'https://u:fake@localhost', 'https://localhost/?key=fake', 'https://localhost/#fake',
    'https://localhost/..', 'https://localhost/a/%2e./', 'https://localhost\\fake',
    'http://[fake', 'https://local host']) {
    assert.throws(() => describeService('openai', input), error =>
      error.message === 'Invalid service base URL' && !('input' in error));
  }
  assert.throws(() => describeService('auto', 'http://localhost'), TypeError);
  assert.throws(() => parseModels('auto', { data: [] }), TypeError);
});

test('OpenAI-compatible IDs are opaque, stable and independent of metadata', () => {
  const payload = { object: 'list', data: [
    { id: 'vendor/模型:Q4', object: 'model', owned_by: 'fixture' },
    { id: 'vendor/模型:Q4' }, { id: 'vendor/模型:q4' }, { id: 'new family' },
  ] };
  assert.deepEqual(parseModels('openai', payload),
    [{ id: 'vendor/模型:Q4' }, { id: 'vendor/模型:q4' }, { id: 'new family' }]);
});

test('Ollama keeps the request model tag, with name for older responses', () => {
  const payload = { models: [
    { name: 'display', model: 'sample:latest', details: { family: 'unknown' } },
    { name: 'local/test:7b' }, { model: '', name: 'sample:latest' },
  ] };
  assert.deepEqual(parseModels('ollama', payload),
    [{ id: 'sample:latest' }, { id: 'local/test:7b' }]);
});

test('distinguish empty catalogs from errors, wrong protocols and broken rows', () => {
  assert.deepEqual(parseModels('openai', { data: [] }), []);
  assert.deepEqual(parseModels('ollama', { models: [] }), []);
  for (const payload of [null, { models: [] }, { data: {} }, { data: [], error: 'fake' },
    { data: [{ id: 'valid' }, null] }, { data: [{ id: 1 }] }, { data: [{ id: ' ' }] }]) {
    assert.throws(() => parseModels('openai', payload), TypeError);
  }
  assert.throws(() => parseModels('ollama', { models: [{ id: 'wrong' }] }), TypeError);
});

test('one origin can expose both protocols without mixing names or falling back', () => {
  const origin = 'http://127.0.0.1:11434';
  const openai = describeService('openai', origin);
  const ollama = describeService('ollama', origin);
  assert.equal(openai.modelsUrl, origin + '/v1/models');
  assert.equal(ollama.modelsUrl, origin + '/api/tags');
  const payload = {
    data: [{ id: 'Same' }, { id: 'compatible' }],
    models: [{ name: 'Same', model: 'Same' }, { name: 'Same', model: 'native:7b' }],
  };
  assert.deepEqual(parseModels(openai.protocol, payload), [{ id: 'Same' }, { id: 'compatible' }]);
  assert.deepEqual(parseModels(ollama.protocol, payload), [{ id: 'Same' }, { id: 'native:7b' }]);
  assert.deepEqual(parseModels('ollama', { ...payload, models: [] }), []);
  assert.deepEqual(parseModels('openai', { ...payload, data: [] }), []);
  assert.throws(() => parseModels('ollama', { data: payload.data }), TypeError);
  assert.throws(() => parseModels('ollama', { ...payload, error: 'fixture' }), TypeError);
});

test('a malformed Ollama model field cannot silently select the display name', () => {
  for (const model of [false, 0, [], { id: 'bad' }]) {
    const models = [{ name: 'valid' }, { model, name: 'different' }];
    assert.throws(() => parseModels('ollama', { models }), /Invalid model identifier/);
  }
  assert.deepEqual(parseModels('ollama', { models: [
    { name: 'legacy' }, { model: '', name: 'blank' }, { model: null, name: 'missing' },
  ] }), [{ id: 'legacy' }, { id: 'blank' }, { id: 'missing' }]);
});
