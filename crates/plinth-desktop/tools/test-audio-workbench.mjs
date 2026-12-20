// Isolated desktop audio UI: no Tauri, model files, real gateway, GPU, downloads or network listener.
// The fetch double verifies the #392/#395/#396 contracts as composed at #398 (68250c5a).
// Run: node --test tools/test-audio-workbench.mjs
import assert from 'node:assert/strict';
import { File } from 'node:buffer';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { AudioRequestError, createGatewayAudioClient } from '../ui/audio-workbench/client.js';
import { createAudioSession } from '../ui/audio-workbench/session.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const moduleDir = path.join(here, '..', 'ui', 'audio-workbench');
const en = JSON.parse(readFileSync(path.join(moduleDir, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(moduleDir, 'i18n/zh-CN.json'), 'utf8'));

// Minimal browser surface for importing the existing util/motion helpers used by the view.
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true, addEventListener() {} });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
  style: { setProperty() {} }, dataset: {}, children: [],
  querySelector: () => null, querySelectorAll: () => [], addEventListener() {},
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  activeElement: null, hidden: false, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: fakeEl, body: fakeEl(),
};
globalThis.location = { hash: '' };
const view = await import('../ui/audio-workbench/index.js');

const WAV = new Uint8Array([
  0x52, 0x49, 0x46, 0x46, 0x10, 0, 0, 0,
  0x57, 0x41, 0x56, 0x45, 0x66, 0x6d, 0x74, 0x20,
]);
const audioFile = () => new File([WAV], 'fixture.wav', { type: 'audio/wav' });
const json = (body, init = {}) => new Response(JSON.stringify(body), {
  ...init,
  headers: { 'content-type': 'application/json', ...(init.headers || {}) },
});
const wav = (bytes = WAV) => new Response(bytes, { headers: { 'content-type': 'audio/wav' } });
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};
const unusedClient = () => ({
  transcribe: async () => { throw new Error('unexpected transcription'); },
  speech: async () => { throw new Error('unexpected speech'); },
});

test('module-local English and Chinese catalogs have identical keys and parameters', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  assert.equal(en._locale, 'en');
  assert.equal(zh._locale, 'zh-CN');
  const params = (value) => [...value.matchAll(/\{(\w+)\}/g)].map((match) => match[1]).sort();
  for (const key of Object.keys(en)) assert.deepEqual(params(en[key]), params(zh[key]), key);
});

test('the unrouted shell exposes both explicit flows, engine-decided defaults and existing icons', () => {
  for (const [copy, language] of [[en, 'en'], [zh, 'zh-CN']]) {
    const html = view.renderAudioWorkbench({
      copy,
      catalog: {
        transcriptionModels: ['asr-alias'], speechModels: [{ id: 'tts-alias', label: 'Local reader' }],
        voices: ['speaker-zero'], warnings: ['Unknown support remains a warning'],
      },
      badge: copy.simulated,
      idPrefix: `fixture-${language}`,
    });
    assert.match(html, /data-audio-action="start-transcription"/);
    assert.match(html, /data-audio-action="start-speech"/);
    assert.match(html, /data-audio-action="cancel-transcription" hidden/);
    assert.match(html, /data-audio-action="stop-speech" hidden/);
    assert.match(html, /accept="\.wav,audio\/wav"/);
    assert.match(html, /aria-live="polite"/);
    assert.match(html, /Unknown support remains a warning/);
    assert.ok(html.includes(copy.engine_default_model) && html.includes(copy.engine_default_voice));
    assert.ok(html.includes(copy.simulated), 'the fixture cannot be mistaken for a connected backend');
    assert.ok(!html.includes('data-engine='), 'audio identity never selects or switches a text engine');
  }
  const source = readFileSync(path.join(moduleDir, 'index.js'), 'utf8');
  const sprite = readFileSync(path.join(here, '..', '..', '..', 'design/icons/sprite.svg'), 'utf8');
  for (const match of source.matchAll(/ico\('([^']+)'/g)) {
    assert.ok(sprite.includes(`id="i-${match[1]}"`), `missing existing icon ${match[1]}`);
  }
  for (const dynamic of ['pulse', 'check']) assert.ok(sprite.includes(`id="i-${dynamic}"`));
});

test('status markup covers loading, cancellation, errors, retry and escaping', () => {
  const loading = view.audioStatusHtml('transcription', { status: 'loading' }, en);
  assert.match(loading, /role="status"/);
  assert.match(loading, /host may finish work already started/);
  const cancelled = view.audioStatusHtml('speech', { status: 'cancelled' }, en);
  assert.match(cancelled, /data-audio-action="retry-speech"/);
  assert.match(cancelled, /may still have finished on the host/);
  const failed = view.audioStatusHtml('transcription', {
    status: 'error', error: { message: '<img src=x onerror=alert(1)>', status: 429, retryAfter: '2' },
  }, en);
  assert.match(failed, /role="alert"/);
  assert.match(failed, /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.doesNotMatch(failed, /<img src=x/);
  assert.match(failed, /HTTP 429/);
  assert.match(failed, /Retry after: 2/);
  assert.match(failed, /data-audio-action="retry-transcription"/);
});

test('transcription multipart preserves bytes and omits model for the loaded-host choice', async () => {
  const calls = [];
  const client = createGatewayAudioClient({
    baseUrl: 'http://127.0.0.1:17870',
    headers: { 'x-fixture': 'present' },
    fetchImpl: async (url, options) => { calls.push({ url, options }); return json({ text: 'transcribed' }); },
  });
  const file = audioFile();
  assert.equal(await client.transcribe({ file, model: '' }), 'transcribed');
  assert.equal(calls.length, 1);
  const [{ url, options }] = calls;
  assert.equal(url, 'http://127.0.0.1:17870/v1/audio/transcriptions');
  assert.equal(options.method, 'POST');
  assert.equal(options.credentials, 'omit');
  assert.equal(options.cache, 'no-store');
  assert.equal(options.redirect, 'error');
  assert.equal(options.referrerPolicy, 'no-referrer');
  assert.equal(options.headers.get('x-fixture'), 'present');
  assert.equal(options.headers.get('accept'), 'application/json');
  assert.ok(!options.headers.has('content-type'), 'fetch supplies the multipart boundary');
  const fields = [...options.body.entries()];
  assert.deepEqual(fields.map(([name]) => name), ['file']);
  assert.equal(fields[0][1].name, 'fixture.wav');
  assert.deepEqual(new Uint8Array(await fields[0][1].arrayBuffer()), WAV);
});

test('an explicit transcription model is one exact field and a /v1 base is not duplicated', async () => {
  let body, calledUrl;
  const client = createGatewayAudioClient({
    baseUrl: 'http://localhost:17870/v1/',
    fetchImpl: async (url, options) => { calledUrl = url; body = options.body; return json({ text: 'ok' }); },
  });
  await client.transcribe({ file: audioFile(), model: ' ASR alias ' });
  assert.equal(calledUrl, 'http://localhost:17870/v1/audio/transcriptions');
  const fields = [...body.entries()];
  assert.deepEqual(fields.map(([name]) => name), ['file', 'model']);
  assert.equal(fields[1][1], ' ASR alias ');
});

test('speech JSON omits default identities, preserves explicit identities and returns the same WAV bytes', async () => {
  const bodies = [];
  const client = createGatewayAudioClient({
    baseUrl: 'http://[::1]:17870',
    fetchImpl: async (_url, options) => { bodies.push(JSON.parse(options.body)); return wav(); },
  });
  const input = '  Keep my whitespace\nand punctuation!  ';
  const first = await client.speech({ input });
  assert.deepEqual(bodies[0], { input, response_format: 'wav' });
  assert.equal(first.type, 'audio/wav');
  assert.deepEqual(new Uint8Array(await first.arrayBuffer()), WAV);
  await client.speech({ input: 'hello', model: 'tts-alias', voice: 'speaker-zero' });
  assert.deepEqual(bodies[1], { input: 'hello', response_format: 'wav', model: 'tts-alias', voice: 'speaker-zero' });
});

test('the client refuses non-loopback or credentialed URLs before fetch', async () => {
  let called = false;
  const fetchImpl = async () => { called = true; };
  for (const baseUrl of ['https://example.com', 'http://user:pass@127.0.0.1:17870', 'file:///tmp/audio']) {
    assert.throws(() => createGatewayAudioClient({ baseUrl, fetchImpl }), AudioRequestError);
  }
  assert.equal(called, false);
});

test('malformed success responses are errors rather than fake results', async () => {
  const transcription = createGatewayAudioClient({ baseUrl: 'http://127.0.0.1:1', fetchImpl: async () => new Response('{}', { headers: { 'content-type': 'application/json' } }) });
  await assert.rejects(transcription.transcribe({ file: audioFile() }), /no text field/);
  const wrongJsonMime = createGatewayAudioClient({ baseUrl: 'http://127.0.0.1:1', fetchImpl: async () => new Response('{"text":"x"}', { headers: { 'content-type': 'text/plain' } }) });
  await assert.rejects(wrongJsonMime.transcribe({ file: audioFile() }), /non-JSON/);
  const wrongAudio = createGatewayAudioClient({ baseUrl: 'http://127.0.0.1:1', fetchImpl: async () => json({ error: 'not audio' }) });
  await assert.rejects(wrongAudio.speech({ input: 'hello' }), /audio\/wav/);
  const invalidWav = createGatewayAudioClient({ baseUrl: 'http://127.0.0.1:1', fetchImpl: async () => wav(new Uint8Array(12)) });
  await assert.rejects(invalidWav.speech({ input: 'hello' }), /invalid or empty WAV/);
});

test('HTTP error details remain visible and are never retried automatically', async () => {
  let calls = 0;
  const client = createGatewayAudioClient({
    baseUrl: 'http://127.0.0.1:1',
    fetchImpl: async () => {
      calls += 1;
      return json({ error: { message: 'speech synthesis is busy', code: 'audio_busy' } }, { status: 429, headers: { 'retry-after': '3' } });
    },
  });
  await assert.rejects(client.speech({ input: 'hello' }), (error) => {
    assert.equal(error.message, 'speech synthesis is busy');
    assert.equal(error.status, 429);
    assert.equal(error.code, 'audio_busy');
    assert.equal(error.retryAfter, '3');
    return true;
  });
  assert.equal(calls, 1);
});

test('transcription start, cancellation and explicit retry release loading without a backend stop call', async () => {
  const calls = [];
  let attempt = 0;
  const client = {
    ...unusedClient(),
    transcribe(request, { signal }) {
      calls.push(request);
      attempt += 1;
      if (attempt === 2) return Promise.resolve('fresh result');
      return new Promise((_resolve, reject) => signal.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')), { once: true }));
    },
  };
  const session = createAudioSession({ client });
  session.setTranscriptionFile(audioFile());
  session.setTranscriptionModel('asr-alias');
  const first = session.startTranscription();
  assert.equal(session.state.transcription.status, 'loading');
  assert.equal(await session.startTranscription(), false, 'duplicate start is ignored');
  assert.equal(session.cancelTranscription(), true);
  assert.equal(session.state.transcription.status, 'cancelled');
  assert.equal(await first, false);
  assert.equal(calls.length, 1, 'abort does not invent a stop endpoint');
  assert.equal(await session.retryTranscription(), true);
  assert.equal(session.state.transcription.status, 'success');
  assert.equal(session.state.transcription.result, 'fresh result');
  assert.equal(calls.length, 2);
  assert.equal(calls[1].model, 'asr-alias');
  session.destroy();
});

test('a late result from a cancelled request cannot overwrite its retry', async () => {
  const requests = [];
  const client = {
    ...unusedClient(),
    transcribe(request) { const next = deferred(); requests.push({ request, next }); return next.promise; },
  };
  const session = createAudioSession({ client });
  session.setTranscriptionFile(audioFile());
  const old = session.startTranscription();
  session.cancelTranscription();
  const replacement = session.retryTranscription();
  requests[1].next.resolve('new');
  assert.equal(await replacement, true);
  requests[0].next.resolve('old');
  assert.equal(await old, false);
  assert.equal(session.state.transcription.result, 'new');
  assert.equal(session.state.transcription.status, 'success');
  session.destroy();
});

test('editing after cancellation cannot recycle a run id for a late response', async () => {
  const requests = [];
  const client = {
    ...unusedClient(),
    transcribe(request) { const next = deferred(); requests.push({ request, next }); return next.promise; },
  };
  const session = createAudioSession({ client });
  session.setTranscriptionFile(audioFile());
  const old = session.startTranscription();
  session.cancelTranscription();
  session.setTranscriptionModel('different-alias');
  const replacement = session.startTranscription();
  assert.equal(requests.length, 2);
  requests[1].next.resolve('new input result');
  assert.equal(await replacement, true);
  requests[0].next.resolve('stale cancelled result');
  assert.equal(await old, false);
  assert.equal(session.state.transcription.result, 'new input result');
  assert.equal(session.state.transcription.request.model, 'different-alias');
  session.destroy();
});

test('an HTTP failure keeps its request snapshot for one manual retry', async () => {
  let attempt = 0;
  const client = {
    ...unusedClient(),
    async transcribe() {
      attempt += 1;
      if (attempt === 1) throw new AudioRequestError('busy', { status: 429, retryAfter: '1' });
      return 'after retry';
    },
  };
  const session = createAudioSession({ client });
  session.setTranscriptionFile(audioFile());
  assert.equal(await session.startTranscription(), false);
  assert.equal(session.state.transcription.status, 'error');
  assert.equal(session.state.transcription.error.status, 429);
  assert.equal(session.state.transcription.error.retryAfter, '1');
  assert.equal(attempt, 1);
  assert.equal(await session.retryTranscription(), true);
  assert.equal(attempt, 2);
  assert.equal(session.state.transcription.result, 'after retry');
  session.destroy();
});

test('local validation never contacts a host and Unicode scalar count matches the speech API', async () => {
  let calls = 0;
  const client = {
    transcribe: async () => { calls += 1; return 'unexpected'; },
    speech: async () => { calls += 1; return new Blob([WAV]); },
  };
  const session = createAudioSession({ client });
  assert.equal(await session.startTranscription(), false);
  assert.equal(session.state.transcription.error.key, 'no_file');
  session.setTranscriptionFile(new File([], 'empty.wav'));
  assert.equal(await session.startTranscription(), false);
  for (const input of ['', ' \n ', 'bad\0text', '😀'.repeat(257)]) {
    session.setSpeechText(input);
    assert.equal(await session.startSpeech(), false);
    assert.equal(session.state.speech.error.key, 'invalid_text');
  }
  session.setSpeechText('😀'.repeat(256));
  assert.equal(await session.startSpeech(), true);
  assert.equal(calls, 1);
  session.destroy();
});

test('transcription and speech load independently instead of blocking the text engine or each other', async () => {
  const asr = deferred(), tts = deferred();
  const client = {
    transcribe: () => asr.promise,
    speech: () => tts.promise,
  };
  const session = createAudioSession({ client });
  session.setTranscriptionFile(audioFile());
  session.setSpeechText('independent');
  const transcription = session.startTranscription();
  const speech = session.startSpeech();
  assert.equal(session.state.transcription.status, 'loading');
  assert.equal(session.state.speech.status, 'loading');
  asr.resolve('text');
  assert.equal(await transcription, true);
  assert.equal(session.state.transcription.status, 'success');
  assert.equal(session.state.speech.status, 'loading');
  tts.resolve(new Blob([WAV], { type: 'audio/wav' }));
  assert.equal(await speech, true);
  assert.equal(session.state.speech.status, 'ready');
  session.destroy();
});

test('speech stop covers generation and playback while keeping a generated WAV usable', async () => {
  const pending = deferred();
  let generation = 0, stops = 0, plays = 0, clears = 0;
  const playback = {
    async play() { plays += 1; }, stop() { stops += 1; }, clear() { clears += 1; }, destroy() {},
  };
  const client = {
    ...unusedClient(),
    speech: () => {
      generation += 1;
      return generation === 1 ? pending.promise : Promise.resolve(new Blob([WAV]));
    },
  };
  const session = createAudioSession({ client, playback });
  session.setSpeechText('hello');
  const first = session.startSpeech();
  assert.equal(session.stopSpeech(), true);
  assert.equal(session.state.speech.status, 'cancelled');
  pending.resolve(new Blob([WAV]));
  assert.equal(await first, false);
  assert.equal(await session.retrySpeech(), true);
  assert.equal(session.state.speech.status, 'reading');
  assert.equal(plays, 1);
  const generated = session.state.speech.audio;
  assert.equal(session.stopSpeech(), true);
  assert.equal(session.state.speech.status, 'ready');
  assert.equal(session.state.speech.audio, generated, 'stop playback does not discard the result');
  assert.ok(stops >= 3);
  assert.ok(clears >= 2);
  session.destroy();
});

test('a playback refusal keeps valid audio and does not regenerate it', async () => {
  let generations = 0;
  const client = {
    ...unusedClient(),
    async speech() { generations += 1; return new Blob([WAV]); },
  };
  const playback = { async play() { throw new Error('autoplay refused'); }, stop() {}, clear() {}, destroy() {} };
  const session = createAudioSession({ client, playback });
  session.setSpeechText('hello');
  assert.equal(await session.startSpeech(), true);
  assert.equal(session.state.speech.status, 'ready');
  assert.ok(session.state.speech.audio);
  assert.equal(session.state.speech.playbackError.message, 'autoplay refused');
  assert.equal(session.state.speech.error, null);
  assert.equal(generations, 1);
  session.speechPlaybackEnded();
  session.destroy();
});

test('audio element object URLs are revoked on replacement and destroy', async () => {
  const revoked = [];
  let next = 0;
  const urlApi = { createObjectURL: () => `blob:fixture-${++next}`, revokeObjectURL: (url) => revoked.push(url) };
  const audio = {
    hidden: true, currentTime: 4, src: '',
    pause() {}, load() {}, removeAttribute() { this.src = ''; }, async play() {},
  };
  const playback = view.createAudioElementPlayback(audio, urlApi);
  await playback.play(new Blob([WAV]));
  assert.equal(audio.src, 'blob:fixture-1');
  assert.equal(audio.hidden, false);
  await playback.play(new Blob([WAV]));
  assert.deepEqual(revoked, ['blob:fixture-1']);
  playback.stop();
  assert.equal(audio.currentTime, 0);
  playback.destroy();
  assert.deepEqual(revoked, ['blob:fixture-1', 'blob:fixture-2']);
  assert.equal(audio.hidden, true);
});

test('destroy aborts both view waits, releases playback and ignores every late response', async () => {
  const asr = deferred(), tts = deferred();
  let destroyed = 0;
  const client = { transcribe: () => asr.promise, speech: () => tts.promise };
  const playback = { stop() {}, clear() {}, destroy() { destroyed += 1; } };
  const session = createAudioSession({ client, playback });
  session.setTranscriptionFile(audioFile());
  session.setSpeechText('hello');
  const transcription = session.startTranscription();
  const speech = session.startSpeech();
  session.destroy();
  session.destroy();
  asr.resolve('late text');
  tts.resolve(new Blob([WAV]));
  assert.equal(await transcription, false);
  assert.equal(await speech, false);
  assert.equal(session.state.transcription.result, '');
  assert.equal(session.state.speech.audio, null);
  assert.equal(destroyed, 1);
});

test('local validation errors omit a dead retry control while recoverable requests keep one', async () => {
  const noFile = view.audioStatusHtml('transcription', { status: 'error', error: { key: 'no_file' }, request: null }, en);
  assert.match(noFile, /Choose a non-empty WAV file first/);
  assert.doesNotMatch(noFile, /data-audio-action="retry-transcription"/);
  const badText = view.audioStatusHtml('speech', { status: 'error', error: { key: 'invalid_text' }, request: null }, zh);
  assert.match(badText, /请输入非空白/);
  assert.doesNotMatch(badText, /data-audio-action="retry-speech"/);
  const recoverable = view.audioStatusHtml('speech', {
    status: 'error', request: { input: 'hello' }, error: { message: 'busy', status: 429, retryAfter: '1' },
  }, en);
  assert.match(recoverable, /data-audio-action="retry-speech"/);
  const cancelledWithRequest = view.audioStatusHtml('transcription', { status: 'cancelled', request: { file: {} } }, en);
  assert.match(cancelledWithRequest, /data-audio-action="retry-transcription"/);

  let calls = 0;
  const client = {
    async transcribe() { calls += 1; return 'ok'; },
    async speech() { calls += 1; return new Blob([WAV]); },
  };
  const session = createAudioSession({ client });
  assert.equal(await session.startTranscription(), false);
  assert.equal(session.state.transcription.error.key, 'no_file');
  assert.equal(session.state.transcription.request, null);
  assert.equal(await session.retryTranscription(), false);
  assert.equal(calls, 0);
  session.setTranscriptionFile(audioFile());
  assert.equal(session.state.transcription.status, 'idle');
  assert.equal(session.state.transcription.error, null);
  session.setSpeechText('   ');
  assert.equal(await session.startSpeech(), false);
  assert.equal(session.state.speech.request, null);
  assert.equal(await session.retrySpeech(), false);
  assert.equal(calls, 0);
  session.setSpeechText('ready to read');
  assert.equal(await session.startSpeech(), true);
  assert.equal(calls, 1);
  session.destroy();
});

test('a recoverable speech retry repeats the exact explicit request snapshot', async () => {
  const calls = [];
  const played = [];
  let attempt = 0;
  const client = {
    ...unusedClient(),
    async speech(request) {
      calls.push(request);
      attempt += 1;
      if (attempt === 1) throw new AudioRequestError('busy', { status: 429, retryAfter: '2' });
      return new Blob([WAV], { type: 'audio/wav' });
    },
  };
  const playback = { async play(blob) { played.push(blob); }, stop() {}, clear() {}, destroy() {} };
  const session = createAudioSession({ client, playback });
  session.setSpeechText('exact input');
  session.setSpeechModel('tts-explicit');
  session.setSpeechVoice('voice-explicit');
  assert.equal(await session.startSpeech(), false);
  assert.equal(session.state.speech.status, 'error');
  assert.equal(session.state.speech.request.model, 'tts-explicit');
  assert.equal(await session.retrySpeech(), true);
  assert.deepEqual(calls, [
    { input: 'exact input', model: 'tts-explicit', voice: 'voice-explicit' },
    { input: 'exact input', model: 'tts-explicit', voice: 'voice-explicit' },
  ]);
  assert.equal(played.length, 1);
  assert.equal(session.state.speech.status, 'reading');
  session.destroy();
});

test('cancel then edit uses the fresh identity and blocks late speech playback', async () => {
  const requests = [];
  const played = [];
  const client = {
    ...unusedClient(),
    speech(request) { const next = deferred(); requests.push({ request, next }); return next.promise; },
  };
  const playback = { async play(blob) { played.push(blob); }, stop() {}, clear() {}, destroy() {} };
  const session = createAudioSession({ client, playback });
  session.setSpeechText('old edited speech');
  session.setSpeechModel('old-model');
  session.setSpeechVoice('old-voice');
  const old = session.startSpeech();
  assert.equal(session.stopSpeech(), true);
  assert.equal(session.state.speech.status, 'cancelled');
  assert.match(view.audioStatusHtml('speech', session.state.speech, en), /data-audio-action="retry-speech"/);
  session.setSpeechText('fresh edited speech');
  session.setSpeechModel('new-model');
  session.setSpeechVoice('new-voice');
  const fresh = session.startSpeech();
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[1].request, { input: 'fresh edited speech', model: 'new-model', voice: 'new-voice' });
  const freshBlob = new Blob([WAV], { type: 'audio/wav' });
  requests[1].next.resolve(freshBlob);
  assert.equal(await fresh, true);
  requests[0].next.resolve(new Blob([WAV], { type: 'audio/wav' }));
  assert.equal(await old, false);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(played, [freshBlob]);
  assert.equal(session.state.speech.input, 'fresh edited speech');
  assert.equal(session.state.speech.model, 'new-model');
  assert.equal(session.state.speech.voice, 'new-voice');
  session.destroy();
});

test('module styles use normal-text tokens for caution details and a single-column narrow header', () => {
  const css = readFileSync(path.join(moduleDir, 'styles.css'), 'utf8');
  assert.match(css, /\.audio-workbench \.err-block \.t-meta,\s*\.audio-workbench \.notice\.caution \.t-meta\s*\{\s*color:\s*var\(--color-text\);\s*\}/);
  assert.match(css, /@media \(max-width: 980px\) \{[\s\S]*?\.audio-workbench \.page-head \{ flex-direction: column; align-items: stretch; gap: var\(--space-12\); \}/);
  assert.match(css, /\.audio-workbench \.page-head \.audio-connection \{ align-self: flex-start; \}/);
  assert.doesNotMatch(css, /#[0-9a-f]{3,8}\b|rgba?\(/i, 'module styles must stay on theme tokens, not literal colors');
});

for (const copy of [en, zh]) {
  test('memory replay after refusal, stop and natural end reuses one WAV in ' + copy._locale, async () => {
    const nodes = new Map(), events = new Map(), played = [];
    const root = {
      querySelector(selector) {
        if (!nodes.has(selector)) nodes.set(selector, {
          ...fakeEl(), setAttribute() {}, removeAttribute() {}, removeEventListener() {},
        });
        return nodes.get(selector);
      },
      addEventListener(name, fn) { events.set(name, fn); },
      removeEventListener(name) { events.delete(name); },
    };
    let generations = 0, ended;
    const blob = new Blob([WAV], { type: 'audio/wav' });
    const client = { ...unusedClient(), async speech() { generations += 1; return blob; } };
    const playback = {
      usesAudioElement: false,
      onEnded(fn) { ended = fn; },
      async play(value) {
        played.push(value);
        if (played.length === 1) throw new Error('autoplay refused');
      },
    };
    const mounted = view.mountAudioWorkbench(root, { client, playback, copy });
    const replay = root.querySelector('[data-audio-action="replay-speech"]');
    const click = async (audioAction) => {
      events.get('click')({ target: { closest: () => ({ dataset: { audioAction }, getAttribute() {} }) } });
      await Promise.resolve();
    };
    assert.match(root.innerHTML, /type="button" data-audio-action="replay-speech" hidden/);
    assert.ok(copy.replay_speech && root.innerHTML.includes(copy.replay_speech));
    assert.equal(replay.hidden, true);
    const { session } = mounted;
    session.setSpeechText('fixture');
    await session.startSpeech();
    assert.equal(session.state.speech.playbackError.message, 'autoplay refused');
    for (const action of ['stop', 'ended', 'edit']) {
      assert.equal(replay.hidden, false);
      await click('replay-speech');
      assert.equal(session.state.speech.status, 'reading');
      assert.equal(session.state.speech.playbackError, false);
      assert.equal(replay.hidden, true);
      if (action === 'stop') await click('stop-speech');
      if (action === 'ended') ended();
      if (action === 'edit') session.setSpeechVoice('another voice');
    }
    assert.equal(replay.hidden, true);
    assert.equal(session.state.speech.audio, null);
    assert.equal(root.querySelector('[data-audio-playback]').hidden, true);
    assert.equal(generations, 1);
    assert.equal(played.length, 4);
    for (const value of played) assert.equal(value, blob);
    mounted.destroy();
  });
}

test('memory replay cannot restore obsolete state after edit or stop during decode', async () => {
  for (const edit of [false, true]) {
    let finish;
    const client = { ...unusedClient(), async speech() { return audioFile(); } };
    let plays = 0;
    const playback = { usesAudioElement: false, async play() {
      if (++plays === 2) await new Promise((resolve) => { finish = resolve; });
    } };
    const session = createAudioSession({ client, playback });
    session.setSpeechText('fixture');
    await session.startSpeech();
    session.stopSpeech();
    const pending = session.replaySpeech();
    if (edit) session.setSpeechText('changed');
    else session.stopSpeech();
    finish();
    await pending;
    assert.equal(session.state.speech.status, edit ? 'idle' : 'ready');
    session.destroy();
  }
});
