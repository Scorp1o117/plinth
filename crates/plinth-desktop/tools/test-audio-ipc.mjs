// Restricted audio IPC, in-memory WAV playback and public audio-entry wiring.
// No Tauri process, network listener, audio device, model, secret or real user file is used here.
// Run: node --test tools/test-audio-ipc.mjs
import assert from 'node:assert/strict';
import { Blob, File } from 'node:buffer';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { AudioRequestError } from '../ui/audio-workbench/client.js';
import { AUDIO_IPC_LIMITS, createTauriAudioClient } from '../ui/audio-workbench/ipc-client.js';
import { createMemoryAudioPlayback } from '../ui/audio-workbench/playback.js';
import { hasWavMagic, parseWavBytes } from '../ui/audio-workbench/wav.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const tree = path.join(desktop, '..', '..');
const moduleDir = path.join(desktop, 'ui', 'audio-workbench');
const en = JSON.parse(readFileSync(path.join(moduleDir, 'i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(moduleDir, 'i18n/zh-CN.json'), 'utf8'));

function wavBytes(samples = 160, rate = 8000) {
  const data = samples * 2;
  const out = Buffer.alloc(44 + data);
  out.write('RIFF', 0); out.writeUInt32LE(36 + data, 4); out.write('WAVE', 8);
  out.write('fmt ', 12); out.writeUInt32LE(16, 16); out.writeUInt16LE(1, 20);
  out.writeUInt16LE(1, 22); out.writeUInt32LE(rate, 24); out.writeUInt32LE(rate * 2, 28);
  out.writeUInt16LE(2, 32); out.writeUInt16LE(16, 34); out.write('data', 36);
  out.writeUInt32LE(data, 40);
  for (let i = 0; i < samples; i += 1) out.writeInt16LE(((i * 37) % 2000) - 1000, 44 + i * 2);
  return new Uint8Array(out);
}

const b64url = (bytes) => Buffer.from(bytes).toString('base64url');
const fileOf = (bytes = wavBytes(), name = 'fixture.wav') => new File([bytes], name, { type: 'audio/wav' });
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
};

test('catalogs keep identical keys including the connected IPC badge', () => {
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  assert.ok(en.ipc_connected && zh.ipc_connected);
  assert.match(en.ipc_connected, /IPC/);
  assert.match(zh.ipc_connected, /IPC/);
});

test('IPC transcription names only the fixed command and preserves bytes and explicit model', async () => {
  const calls = [];
  let nextId = 0;
  const ids = ['1'.repeat(32), '2'.repeat(32)];
  const client = createTauriAudioClient({
    newRequestId: () => ids[nextId++],
    invoke: async (command, args) => {
      calls.push({ command, args });
      return { text: command === 'audio_transcribe' ? 'transcribed text' : '' };
    },
  });
  const bytes = wavBytes();
  const file = fileOf(bytes, 'fixture.wav');
  assert.equal(await client.transcribe({ file, model: '' }), 'transcribed text');
  assert.equal(calls[0].command, 'audio_transcribe');
  assert.deepEqual(Object.keys(calls[0].args.req).sort(), ['data', 'filename', 'request_id']);
  assert.equal(calls[0].args.req.request_id, ids[0]);
  assert.equal(calls[0].args.req.filename, 'fixture.wav');
  assert.deepEqual(new Uint8Array(Buffer.from(calls[0].args.req.data, 'base64url')), bytes);
  assert.ok(!JSON.stringify(calls[0]).match(/url|header|port|path/i), 'no URL, header, port or path argument crosses IPC');

  assert.equal(await client.transcribe({ file, model: ' ASR alias ' }), 'transcribed text');
  assert.equal(calls[1].args.req.model, ' ASR alias ', 'explicit identity is exact');
  assert.equal(calls[1].args.req.request_id, ids[1]);
  assert.notEqual(calls[0].args.req.request_id, calls[1].args.req.request_id);
});

test('IPC speech omits default identities, keeps explicit values exact and returns the same WAV blob', async () => {
  const calls = [];
  const ids = ['3'.repeat(32), '4'.repeat(32)];
  const wav = wavBytes();
  const client = createTauriAudioClient({
    newRequestId: () => ids.shift(),
    invoke: async (command, args) => {
      calls.push({ command, args });
      return { audio: b64url(wav) };
    },
  });
  const input = '  Keep my whitespace\nand punctuation!  ';
  const blob = await client.speech({ input });
  assert.equal(calls[0].command, 'audio_speech');
  assert.deepEqual(calls[0].args.req, { request_id: '3'.repeat(32), input });
  assert.equal(blob.type, 'audio/wav');
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), wav);
  const explicit = await client.speech({ input: 'hello', model: 'tts alias', voice: 'speaker-zero' });
  assert.deepEqual(calls[1].args.req, { request_id: '4'.repeat(32), input: 'hello', model: 'tts alias', voice: 'speaker-zero' });
  assert.equal(explicit.type, 'audio/wav');
  assert.equal(calls.length, 2);
});

test('IPC client rejects oversize, malformed and invalid inputs before any invoke', async () => {
  const calls = [];
  const client = createTauriAudioClient({
    invoke: async (cmd) => { calls.push(cmd); return { text: 'x' }; },
    newRequestId: () => 'a'.repeat(32),
  });
  await assert.rejects(client.transcribe({ file: { size: AUDIO_IPC_LIMITS.maxWavBytes + 1, name: 'big.wav', arrayBuffer: async () => new ArrayBuffer(0) } }), (e) => e.code === 'audio_input_too_large');
  await assert.rejects(client.transcribe({ file: fileOf(new Uint8Array([1, 2, 3, 4])) }), (e) => e.code === 'audio_bad_wav');
  await assert.rejects(client.speech({ input: '😀'.repeat(257) }), /256/);
  await assert.rejects(client.speech({ input: 'bad\0text' }), /NUL/);
  await assert.rejects(client.speech({ input: 'ok', model: 'bad\r\nX: y' }), /control/);
  assert.equal(calls.length, 0, 'local validation never touches IPC');
});

test('IPC malformed and oversized results are rejected, and errors preserve 429/retry-after without retry', async () => {
  let calls = 0;
  const errorClient = createTauriAudioClient({
    newRequestId: () => 'b'.repeat(32),
    invoke: async () => {
      calls += 1;
      throw JSON.stringify({ error: { message: 'speech host busy', status: 429, code: 'rate_limited', retry_after: '7' } });
    },
  });
  await assert.rejects(errorClient.speech({ input: 'hello' }), (error) => {
    assert.ok(error instanceof AudioRequestError);
    assert.equal(error.message, 'speech host busy');
    assert.equal(error.status, 429);
    assert.equal(error.code, 'rate_limited');
    assert.equal(error.retryAfter, '7');
    return true;
  });
  assert.equal(calls, 1, 'no automatic retry');

  const transcriptTooLarge = createTauriAudioClient({
    newRequestId: () => 'c'.repeat(32),
    invoke: async () => ({ text: 'x'.repeat(AUDIO_IPC_LIMITS.maxTranscriptBytes + 1) }),
  });
  await assert.rejects(transcriptTooLarge.transcribe({ file: fileOf() }), (e) => e.code === 'audio_output_too_large');

  const wrongShape = createTauriAudioClient({
    newRequestId: () => 'd'.repeat(32),
    invoke: async () => ({ text: 42 }),
  });
  await assert.rejects(wrongShape.transcribe({ file: fileOf() }), /no text field/);

  const badWav = createTauriAudioClient({
    newRequestId: () => 'e'.repeat(32),
    invoke: async () => ({ audio: b64url(new Uint8Array(44)) }),
  });
  await assert.rejects(badWav.speech({ input: 'hello' }), /RIFF\/WAVE/);

  const huge = createTauriAudioClient({
    newRequestId: () => 'f'.repeat(32),
    invoke: async () => ({ audio: 'A'.repeat(Math.ceil(AUDIO_IPC_LIMITS.maxWavBytes * 4 / 3) + 20) }),
  });
  await assert.rejects(huge.speech({ input: 'hello' }), (e) => e.code === 'audio_output_too_large');
});

test('abort cancels its own task id once and late results cannot cross tasks', async () => {
  const calls = [];
  const pending = deferred();
  let nextId = 0;
  const ids = ['1'.repeat(32), '2'.repeat(32)];
  const client = createTauriAudioClient({
    newRequestId: () => ids[nextId++],
    invoke: (command, args) => {
      calls.push({ command, args });
      if (command === 'audio_transcribe') return pending.promise;
      if (command === 'audio_speech') return Promise.resolve({ audio: b64url(wavBytes()) });
      if (command === 'audio_cancel') return Promise.resolve({ cancelled: true });
      throw new Error('unexpected command ' + command);
    },
  });
  const controller = new AbortController();
  const aborted = client.transcribe({ file: fileOf() }, { signal: controller.signal });
  const fresh = client.speech({ input: 'fresh' }, { signal: new AbortController().signal });
  while (!calls.some((c) => c.command === 'audio_transcribe')) await new Promise((resolve) => setImmediate(resolve));
  controller.abort();
  await assert.rejects(aborted, (error) => error.name === 'AbortError');
  assert.equal(await (await fresh).type, 'audio/wav');
  const transcribeId = calls.find((c) => c.command === 'audio_transcribe').args.req.request_id;
  const speechId = calls.find((c) => c.command === 'audio_speech').args.req.request_id;
  const cancel = calls.find((c) => c.command === 'audio_cancel');
  assert.deepEqual(cancel.args.req, { request_id: transcribeId });
  assert.notEqual(transcribeId, speechId);
  assert.equal(calls.filter((c) => c.command === 'audio_cancel').length, 1);
  pending.resolve({ text: 'late result' });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls.filter((c) => c.command === 'audio_cancel').length, 1, 'late resolution does not cancel again');

  const preAborted = new AbortController();
  preAborted.abort();
  const before = calls.length;
  await assert.rejects(client.speech({ input: 'no' }, { signal: preAborted.signal }), (error) => error.name === 'AbortError');
  assert.equal(calls.length, before, 'an already aborted wait never invokes IPC');
});

test('in-memory playback decodes without blob URLs, releases on stop and ignores stale ended events', async () => {
  const sources = [];
  let contexts = 0;
  let closed = 0;
  let decoded = 0;
  const fakeContext = {
    state: 'suspended',
    destination: {},
    async resume() { this.state = 'running'; },
    async decodeAudioData(buffer) {
      decoded += 1;
      assert.ok(buffer.byteLength > 44);
      return { duration: 0.2 };
    },
    createBufferSource() {
      const source = {
        buffer: null, onended: null, started: false, stopped: 0, disconnected: 0,
        connect() {},
        start() { this.started = true; },
        stop() { this.stopped += 1; },
        disconnect() { this.disconnected += 1; },
      };
      sources.push(source);
      return source;
    },
    close() { closed += 1; return Promise.resolve(); },
  };
  let created = 0;
  const playback = createMemoryAudioPlayback({ createContext: () => { contexts += 1; created += 1; return fakeContext; } });
  assert.equal(created, 0, 'default not started: no AudioContext at construction');
  const ended = [];
  playback.onEnded(() => ended.push('ended'));
  await playback.preparePlayback();
  assert.equal(created, 1);
  await playback.play(new Blob([wavBytes()], { type: 'audio/wav' }));
  assert.equal(decoded, 1);
  assert.equal(sources.length, 1);
  assert.equal(sources[0].started, true);
  playback.stop();
  assert.equal(sources[0].stopped, 1);
  assert.equal(sources[0].disconnected, 1);
  assert.equal(sources[0].buffer, null, 'decoded buffer is released on stop');
  await playback.play(new Blob([wavBytes()], { type: 'audio/wav' }));
  const first = sources[0], second = sources[1];
  first.onended?.();
  assert.deepEqual(ended, [], 'a stale source cannot end a newer task');
  second.onended?.();
  assert.deepEqual(ended, ['ended']);
  playback.destroy();
  assert.equal(closed, 1);
  await assert.rejects(playback.play(new Blob([wavBytes()])), /destroyed/);
});

test('WAV bounds reject malformed, long and unsupported files before decoding', async () => {
  const bytes = wavBytes();
  assert.equal(hasWavMagic(bytes), true);
  const info = parseWavBytes(bytes);
  assert.equal(info.sampleRate, 8000);
  assert.equal(info.channels, 1);
  assert.equal(info.bits, 16);
  assert.ok(info.seconds > 0);
  const truncated = bytes.slice(0, 40);
  assert.throws(() => parseWavBytes(truncated), /extends past|no fmt|no data|no audio samples/);
  const long = wavBytes(8000 * 130);
  assert.throws(() => parseWavBytes(long, { maxBytes: 16 * 1024 * 1024, maxSeconds: 120 }), /longer than/);
  assert.throws(() => parseWavBytes(new Uint8Array([0, 1, 2])), /empty|RIFF/);
  const float8 = wavBytes(16);
  const view = new DataView(float8.buffer);
  view.setUint16(20, 3, true);
  view.setUint16(34, 8, true);
  assert.throws(() => parseWavBytes(float8), /float/);

  let decodeCalls = 0;
  const playback = createMemoryAudioPlayback({
    createContext: () => ({ state: 'running', decodeAudioData: async () => { decodeCalls += 1; return {}; }, createBufferSource() { return {}; }, close() {} }),
  });
  await assert.rejects(playback.play(new Blob([new Uint8Array(10)])), /RIFF\/WAVE/);
  assert.equal(decodeCalls, 0, 'invalid WAV never reaches decodeAudioData');
  const hugeBlob = { size: AUDIO_IPC_LIMITS.maxWavBytes + 1, arrayBuffer: async () => new ArrayBuffer(0) };
  await assert.rejects(playback.play(hugeBlob), /byte limit/);
  assert.equal(decodeCalls, 0);
  playback.destroy();
});

function controlledPlayer(pause) {
  const started = [];
  const calls = [];
  const player = createMemoryAudioPlayback({ createContext: () => ({
    state: 'suspended',
    resume: () => pause('resume'),
    decodeAudioData: () => pause('decode'),
    createBufferSource: () => ({
      connect() {}, disconnect() {},
      start() { started.push(this.buffer); },
      stop() { calls.push('stop'); },
    }),
  }) });
  const play = () => player.play({ size: wavBytes().length, arrayBuffer: async () => {
    await pause('bytes');
    return wavBytes().buffer;
  } });
  return { player, play, started, calls };
}

for (const stage of ['bytes', 'resume', 'decode']) {
  for (const action of ['stop', 'destroy', 'clear']) {
    test('pending playback ' + action + ' during ' + stage + ' cannot start later', async () => {
      const entered = deferred(), release = deferred();
      const stages = [];
      const { player, play, started } = controlledPlayer((step) => {
        stages.push(step);
        if (step === stage) { entered.resolve(); return release.promise; }
        return {};
      });
      const pending = play();
      await entered.promise;
      player[action]();
      release.resolve({});
      await pending;
      assert.deepEqual(started, []);
      assert.equal(stages.at(-1), stage);
      player.destroy();
    });
  }
}

test('pending playback completed in reverse order cannot replace a newer source', async () => {
  const entered = deferred(), first = deferred();
  let decodes = 0;
  const { player, play, started, calls } = controlledPlayer((step) => {
    if (step !== 'decode') return;
    if (++decodes === 1) { entered.resolve(); return first.promise; }
    return 'new';
  });
  const old = play();
  await entered.promise;
  await play();
  first.resolve('old');
  await old;
  assert.deepEqual(started, ['new']);
  assert.deepEqual(calls, []);
  player.destroy();
});
