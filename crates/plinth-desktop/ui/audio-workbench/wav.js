// Minimal WAV header checks shared by the IPC client and the in-memory Web Audio adapter.
// Bounds every length before decoding so a malformed header cannot ask the decoder for unbounded memory.

export const MAX_WAV_BYTES = 8 * 1024 * 1024;
export const MAX_WAV_SECONDS = 120;

const u16 = (view, at) => view.getUint16(at, true);
const u32 = (view, at) => view.getUint32(at, true);
const fourcc = (bytes, at) => String.fromCharCode(bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]);

export function hasWavMagic(bytes) {
  return bytes instanceof Uint8Array && bytes.byteLength >= 12 && fourcc(bytes, 0) === 'RIFF' && fourcc(bytes, 8) === 'WAVE';
}

/**
 * Parses the RIFF/WAVE container without decoding audio. Accepts PCM and IEEE float; rejects
 * truncated chunks, unsupported containers, excessive channels/rate/duration and oversized data.
 */
export function parseWavBytes(bytes, { maxBytes = MAX_WAV_BYTES, maxSeconds = MAX_WAV_SECONDS } = {}) {
  if (!(bytes instanceof Uint8Array)) throw new Error('The WAV bytes must be a Uint8Array');
  if (bytes.byteLength === 0) throw new Error('The WAV file is empty');
  if (bytes.byteLength > maxBytes) throw new Error(`The WAV file is larger than the ${maxBytes} byte limit`);
  if (!hasWavMagic(bytes)) throw new Error('The audio data is not a RIFF/WAVE file');
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 12;
  let fmt = null;
  let dataBytes = 0;
  let dataOffset = -1;
  while (at + 8 <= bytes.byteLength) {
    const id = fourcc(bytes, at);
    const size = u32(view, at + 4);
    const body = at + 8;
    if (body + size > bytes.byteLength) throw new Error('The WAV chunk extends past the end of the file');
    if (id === 'fmt ') {
      if (size < 16) throw new Error('The WAV fmt chunk is too short');
      const format = u16(view, body);
      if (![1, 3].includes(format)) throw new Error('Only PCM and IEEE float WAV audio are accepted');
      const channels = u16(view, body + 2);
      const sampleRate = u32(view, body + 4);
      const bits = u16(view, body + 14);
      if (channels < 1 || channels > 2) throw new Error('Only mono or stereo WAV audio is accepted');
      if (sampleRate < 8000 || sampleRate > 96000) throw new Error('The WAV sample rate is outside 8000-96000 Hz');
      if (![8, 16, 24, 32].includes(bits)) throw new Error('Unsupported WAV sample width');
      if (format === 3 && bits !== 32) throw new Error('IEEE float WAV audio must be 32-bit');
      fmt = { format, channels, sampleRate, bits, bytesPerSample: bits / 8 };
    } else if (id === 'data') {
      dataBytes = size;
      dataOffset = body;
    }
    at = body + size + (size & 1);
  }
  if (!fmt) throw new Error('The WAV file has no fmt chunk');
  if (dataOffset < 0 || dataBytes <= 0) throw new Error('The WAV file has no audio samples');
  const frameBytes = fmt.channels * fmt.bytesPerSample;
  const frames = Math.floor(dataBytes / frameBytes);
  const seconds = frames / fmt.sampleRate;
  if (frames < 1) throw new Error('The WAV file has no complete audio frame');
  if (seconds > maxSeconds) throw new Error(`The WAV audio is longer than ${maxSeconds} seconds`);
  return { ...fmt, dataBytes, dataOffset, frames, seconds };
}
