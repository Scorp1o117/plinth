// Loopback-only client for the two audio routes in #398. This module is not wired to api.js.
// Omission, never null or a guessed name, delegates model/voice selection to the loaded audio host.

export class AudioRequestError extends Error {
  constructor(message, { status = 0, code = null, retryAfter = null, cause = null } = {}) {
    super(message, { cause });
    this.name = 'AudioRequestError';
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

const LOOPBACK = new Set(['127.0.0.1', 'localhost', '::1', '[::1]']);
const audioBase = (value) => {
  const url = new URL(value);
  if (!['http:', 'https:'].includes(url.protocol) || !LOOPBACK.has(url.hostname)
      || url.username || url.password || url.search || url.hash) {
    throw new AudioRequestError('The audio gateway must be a credential-free loopback URL');
  }
  url.pathname = url.pathname.replace(/\/+$/, '') || '/';
  return url;
};

const route = (base, leaf) => {
  const url = new URL(base);
  const prefix = url.pathname.replace(/\/+$/, '');
  url.pathname = `${prefix}${prefix.endsWith('/v1') ? '' : '/v1'}/audio/${leaf}`;
  return url.href;
};

const errorMessage = (payload, fallback) => {
  if (typeof payload?.error === 'string') return payload.error;
  if (typeof payload?.error?.message === 'string') return payload.error.message;
  if (typeof payload?.message === 'string') return payload.message;
  return fallback;
};

async function responseError(response) {
  const fallback = `The audio request failed with HTTP ${response.status}`;
  const raw = (await response.text()).slice(0, 4096);
  let payload = null;
  try { payload = raw ? JSON.parse(raw) : null; } catch { /* the plain response is the detail */ }
  throw new AudioRequestError(errorMessage(payload, raw || fallback), {
    status: response.status,
    code: typeof payload?.error?.code === 'string' ? payload.error.code : null,
    retryAfter: response.headers.get('retry-after'),
  });
}

const requestOptions = (method, body, signal) => ({
  method,
  body,
  signal,
  cache: 'no-store',
  credentials: 'omit',
  redirect: 'error',
  referrerPolicy: 'no-referrer',
});

/**
 * `baseUrl` may be the gateway origin or its `/v1` base. Optional headers are for the
 * integrator's existing local authorization mechanism; this module never logs or persists them.
 */
export function createGatewayAudioClient({ baseUrl, fetchImpl = globalThis.fetch, headers = {} } = {}) {
  if (typeof fetchImpl !== 'function') throw new TypeError('fetchImpl is required');
  const base = audioBase(baseUrl);
  const call = async (leaf, options) => {
    const response = await fetchImpl(route(base, leaf), options);
    if (!response.ok) return responseError(response);
    return response;
  };

  return {
    async transcribe({ file, model = '' }, { signal } = {}) {
      const form = new FormData();
      // The bytes and filename cross unchanged: no implicit decode, resample or conversion.
      form.append('file', file, file?.name || 'audio.wav');
      if (model !== '') form.append('model', model);
      const requestHeaders = new Headers(headers);
      requestHeaders.set('accept', 'application/json');
      const response = await call('transcriptions', {
        ...requestOptions('POST', form, signal),
        headers: requestHeaders,
      });
      if (!response.headers.get('content-type')?.toLowerCase().includes('application/json')) {
        throw new AudioRequestError('The transcription host returned a non-JSON response');
      }
      const body = await response.json();
      if (typeof body?.text !== 'string') {
        throw new AudioRequestError('The transcription response has no text field');
      }
      return body.text;
    },

    async speech({ input, model = '', voice = '' }, { signal } = {}) {
      const body = { input, response_format: 'wav' };
      if (model !== '') body.model = model;
      if (voice !== '') body.voice = voice;
      const requestHeaders = new Headers(headers);
      requestHeaders.set('accept', 'audio/wav');
      requestHeaders.set('content-type', 'application/json');
      const response = await call('speech', {
        ...requestOptions('POST', JSON.stringify(body), signal),
        headers: requestHeaders,
      });
      const mime = response.headers.get('content-type')?.split(';', 1)[0].trim().toLowerCase();
      if (mime !== 'audio/wav') throw new AudioRequestError('The speech host did not return audio/wav');
      const bytes = await response.arrayBuffer();
      const view = new DataView(bytes);
      const riff = bytes.byteLength >= 12 && view.getUint32(0, false) === 0x52494646
        && view.getUint32(8, false) === 0x57415645;
      if (!riff) throw new AudioRequestError('The speech host returned an invalid or empty WAV');
      return new Blob([bytes], { type: 'audio/wav' });
    },
  };
}
