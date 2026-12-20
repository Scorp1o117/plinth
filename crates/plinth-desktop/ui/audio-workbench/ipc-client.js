// Restricted Tauri IPC adapter for the audio workbench. No URL, host, port, path or custom
// header can cross this boundary; credentials stay in Rust. The request id names one task, and
// aborting the view wait sends one cancel for that exact id without reusing it.
import { AudioRequestError } from './client.js';
import { MAX_WAV_BYTES, MAX_WAV_SECONDS, hasWavMagic, parseWavBytes } from './wav.js';

export const AUDIO_IPC_LIMITS = Object.freeze({
  maxWavBytes: MAX_WAV_BYTES,
  maxWavSeconds: MAX_WAV_SECONDS,
  maxTranscriptBytes: 256 * 1024,
  maxTextChars: 256,
  maxIdentityChars: 256,
});

const abortError = () => {
  const error = new Error('The audio request was cancelled');
  error.name = 'AbortError';
  return error;
};

const bytesToBase64Url = (bytes) => {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
};

const base64UrlToBytes = (text, maxBytes) => {
  if (typeof text !== 'string') throw new AudioRequestError('The audio IPC returned no audio data');
  if (text.length > Math.ceil(maxBytes * 4 / 3) + 4) {
    throw new AudioRequestError(`The returned audio is larger than the ${maxBytes} byte limit`, { status: 413, code: 'audio_output_too_large' });
  }
  if (!/^[A-Za-z0-9_-]*$/.test(text) || text.length % 4 === 1) {
    throw new AudioRequestError('The audio IPC returned invalid base64url data');
  }
  const padded = text.replaceAll('-', '+').replaceAll('_', '/') + '='.repeat((4 - text.length % 4) % 4);
  let binary;
  try { binary = atob(padded); } catch {
    throw new AudioRequestError('The audio IPC returned invalid base64url data');
  }
  if (binary.length > maxBytes) {
    throw new AudioRequestError(`The returned audio is larger than the ${maxBytes} byte limit`, { status: 413, code: 'audio_output_too_large' });
  }
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
};

const defaultRequestId = () => {
  const bytes = new Uint8Array(16);
  if (!globalThis.crypto?.getRandomValues) throw new AudioRequestError('Secure randomness is unavailable for the audio request id');
  globalThis.crypto.getRandomValues(bytes);
  return [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
};

const parseIpcError = (raw) => {
  if (raw instanceof AudioRequestError) return raw;
  if (raw?.name === 'AbortError') return raw;
  const text = typeof raw === 'string' ? raw : raw?.message || String(raw ?? 'The audio request failed');
  try {
    const parsed = JSON.parse(text);
    const detail = parsed?.error;
    if (detail && typeof detail === 'object') {
      const message = typeof detail.message === 'string' ? detail.message : text;
      const status = Number(detail.status) || 0;
      const code = typeof detail.code === 'string' ? detail.code : null;
      const retryAfter = detail.retry_after ?? detail.retryAfter ?? null;
      return new AudioRequestError(message, { status, code, retryAfter });
    }
    if (parsed?.code && typeof parsed.code === 'string') {
      const message = typeof parsed.message === 'string'
        ? parsed.message
        : typeof parsed.params?.detail === 'string' ? parsed.params.detail : parsed.code;
      return new AudioRequestError(message, { status: 0, code: parsed.code });
    }
  } catch { /* plain text error */ }
  return new AudioRequestError(text);
};

const validateIdentity = (value, what) => {
  if (value === '' || value == null) return '';
  if (typeof value !== 'string') throw new AudioRequestError(`The ${what} must be text`);
  if ([...value].length > AUDIO_IPC_LIMITS.maxIdentityChars) {
    throw new AudioRequestError(`The ${what} name is longer than ${AUDIO_IPC_LIMITS.maxIdentityChars} characters; nothing was sent.`, { status: 400, code: 'invalid_request' });
  }
  if (/[\u0000-\u001f\u007f]/.test(value)) {
    throw new AudioRequestError(`The ${what} name contains a control character; nothing was sent.`, { status: 400, code: 'invalid_request' });
  }
  return value;
};

const validateText = (input) => {
  if (typeof input !== 'string' || !input.trim() || input.includes('\0') || [...input].length > AUDIO_IPC_LIMITS.maxTextChars) {
    throw new AudioRequestError(`Text must be nonblank, free of NUL and at most ${AUDIO_IPC_LIMITS.maxTextChars} Unicode characters; nothing was sent.`, { status: 400, code: 'invalid_request' });
  }
  return input;
};

/**
 * `invoke` is `window.__TAURI__.core.invoke` (or a test double). Only the three fixed commands
 * `audio_transcribe`, `audio_speech` and `audio_cancel` are ever called.
 */
export function createTauriAudioClient({ invoke, newRequestId = defaultRequestId, limits = AUDIO_IPC_LIMITS } = {}) {
  if (typeof invoke !== 'function') throw new TypeError('A Tauri invoke function is required');
  const run = (command, req, signal) => new Promise((resolve, reject) => {
    let settled = false;
    const cleanup = () => signal?.removeEventListener?.('abort', onAbort);
    const finish = (fn, value) => {
      if (settled) return;
      settled = true;
      cleanup();
      fn(value);
    };
    const onAbort = () => {
      if (settled) return;
      settled = true;
      cleanup();
      try { invoke('audio_cancel', { req: { request_id: req.request_id } }).catch(() => {}); } catch { /* late cancel is a no-op */ }
      reject(abortError());
    };
    if (signal?.aborted) { settled = true; reject(abortError()); return; }
    signal?.addEventListener?.('abort', onAbort, { once: true });
    let pending;
    try { pending = invoke(command, { req }); } catch (error) { finish(reject, parseIpcError(error)); return; }
    Promise.resolve(pending).then(
      (value) => finish(resolve, value),
      (error) => finish(reject, parseIpcError(error)),
    );
  });

  return {
    async transcribe({ file, model = '' }, { signal } = {}) {
      const size = Number(file?.size);
      if (!file || !Number.isFinite(size) || size <= 0) {
        throw new AudioRequestError('Choose a non-empty WAV file first.', { status: 400, code: 'no_file' });
      }
      if (size > limits.maxWavBytes) {
        throw new AudioRequestError(`The WAV file is larger than the ${limits.maxWavBytes} byte limit; nothing was sent.`, { status: 413, code: 'audio_input_too_large' });
      }
      const exactModel = validateIdentity(model, 'model');
      const bytes = new Uint8Array(await file.arrayBuffer());
      if (bytes.length > limits.maxWavBytes) {
        throw new AudioRequestError(`The WAV file is larger than the ${limits.maxWavBytes} byte limit; nothing was sent.`, { status: 413, code: 'audio_input_too_large' });
      }
      if (!hasWavMagic(bytes)) {
        throw new AudioRequestError('The audio data is not a RIFF/WAVE file; nothing was sent.', { status: 400, code: 'audio_bad_wav' });
      }
      if (signal?.aborted) throw abortError();
      const request_id = newRequestId();
      const req = {
        request_id,
        data: bytesToBase64Url(bytes),
        filename: typeof file.name === 'string' && file.name ? file.name : 'audio.wav',
      };
      if (exactModel !== '') req.model = exactModel;
      const result = await run('audio_transcribe', req, signal);
      if (typeof result?.text !== 'string') throw new AudioRequestError('The transcription IPC returned no text field');
      if (new TextEncoder().encode(result.text).length > limits.maxTranscriptBytes) {
        throw new AudioRequestError(`The transcription text exceeded the ${limits.maxTranscriptBytes} byte limit`, { status: 413, code: 'audio_output_too_large' });
      }
      return result.text;
    },

    async speech({ input, model = '', voice = '' }, { signal } = {}) {
      const exactInput = validateText(input);
      const exactModel = validateIdentity(model, 'model');
      const exactVoice = validateIdentity(voice, 'voice');
      const request_id = newRequestId();
      const req = { request_id, input: exactInput };
      if (exactModel !== '') req.model = exactModel;
      if (exactVoice !== '') req.voice = exactVoice;
      const result = await run('audio_speech', req, signal);
      const bytes = base64UrlToBytes(result?.audio, limits.maxWavBytes);
      parseWavBytes(bytes, { maxBytes: limits.maxWavBytes, maxSeconds: limits.maxWavSeconds });
      return new Blob([bytes], { type: 'audio/wav' });
    },
  };
}
