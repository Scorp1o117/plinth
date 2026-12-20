// In-memory Web Audio playback for the product surface. It never creates an <audio src=blob:>
// or any media request, so the production CSP needs no media-src or blob: exemption. Decoding is
// bounded by parseWavBytes before the browser decoder sees the bytes, and stopping releases the
// source and decoded buffer. The context is created only after an explicit user action.
import { MAX_WAV_BYTES, MAX_WAV_SECONDS, parseWavBytes } from './wav.js';

const defaultCreateContext = () => {
  const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
  if (!Ctx) throw new Error('Web Audio is unavailable in this webview');
  return new Ctx();
};

export function createMemoryAudioPlayback({
  createContext = defaultCreateContext,
  maxBytes = MAX_WAV_BYTES,
  maxSeconds = MAX_WAV_SECONDS,
} = {}) {
  let context = null;
  let source = null;
  let generation = 0;
  let ended = null;
  let destroyed = false;
  const usesAudioElement = false;

  const ensureContext = () => {
    if (destroyed) throw new Error('The audio player was destroyed');
    if (!context) context = createContext();
    return context;
  };

  const releaseSource = () => {
    generation += 1;
    const current = source;
    source = null;
    if (!current) return;
    try { current.onended = null; } catch { /* detached */ }
    try { current.stop(); } catch { /* already stopped or never started */ }
    try { current.disconnect(); } catch { /* already disconnected */ }
    try { current.buffer = null; } catch { /* older implementation */ }
  };

  const clear = () => { releaseSource(); };

  return {
    usesAudioElement,
    onEnded(fn) { ended = typeof fn === 'function' ? fn : null; },
    async preparePlayback() {
      try {
        const ctx = ensureContext();
        if (ctx.state === 'suspended') await ctx.resume?.();
      } catch { /* a later play() reports the refusal */ }
    },
    async play(blob) {
      if (destroyed) throw new Error('The audio player was destroyed');
      // Claim this play before yielding. A later play, stop, clear or destroy
      // invalidates every continuation, even when the decoder cannot be aborted.
      releaseSource();
      const mine = generation;
      const stale = () => destroyed || generation !== mine;
      try {
        if (!blob || Number(blob.size) <= 0) throw new Error('The generated WAV is empty');
        if (Number(blob.size) > maxBytes) throw new Error(`The generated WAV is larger than the ${maxBytes} byte limit`);
        const bytes = new Uint8Array(await blob.arrayBuffer());
        if (stale()) return;
        parseWavBytes(bytes, { maxBytes, maxSeconds });
        const ctx = ensureContext();
        if (ctx.state === 'suspended') await ctx.resume?.();
        if (stale()) return;
        const decoded = await ctx.decodeAudioData(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength));
        if (stale()) return;
        const next = ctx.createBufferSource();
        source = next;
        next.buffer = decoded;
        next.connect(ctx.destination);
        next.onended = () => {
          if (stale() || source !== next) return;
          releaseSource();
          ended?.();
        };
        next.start(0);
      } catch (error) {
        if (stale()) return;
        releaseSource();
        throw error;
      }
    },
    stop() {
      releaseSource();
    },
    clear,
    destroy() {
      if (destroyed) return;
      destroyed = true;
      releaseSource();
      const ctx = context;
      context = null;
      if (ctx) {
        try { const closing = ctx.close?.(); closing?.catch?.(() => {}); } catch { /* already closed */ }
      }
    },
  };
}
