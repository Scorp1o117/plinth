import { describeService } from '../service-discovery.mjs';

// Session-only preview. A successful check is a snapshot, never permission to send.
// Local chat stays suspended until the user explicitly returns, including on failure.
export function chatTarget(api) {
  let state = { kind: 'local' };
  return {
    get state() { return state; },
    local() { state = { kind: 'local' }; },
    invalidate() {
      if (state.kind !== 'local') state = { kind: 'failed' };
    },
    async preview() {
      // A recheck must not implicitly select a replacement created in another process.
      const previous = state.kind === 'verified' ? state : null;
      const pending = { kind: 'checking' };
      state = pending;
      try {
        const saved = previous || await api.byok();
        if (state !== pending) return;
        if (!saved) {
          state = { kind: 'missing' };
          return;
        }
        const { baseUrl, model, keyRef } = saved;
        if (!keyRef || !model) throw new Error();
        const checked = await api.checkByokTarget(keyRef);
        if (state !== pending) return;
        if (checked.keyRef !== keyRef || checked.baseUrl !== baseUrl || checked.model !== model) {
          throw new Error();
        }
        const service = describeService('openai', baseUrl);
        // Keep the exact stored URL for comparison. The descriptor only formats the preview.
        state = { kind: 'verified', keyRef, model, baseUrl, displayUrl: service.baseUrl };
      } catch (error) {
        if (state !== pending) return;
        const repair = ['byok_dot_segment', 'byok_url_chars', 'byok_url_prefix'].includes(error?.raw);
        // Explicit availability errors from the local credential store are retryable; they
        // are not a confirmed missing, stale, changed or invalid profile.
        const unavailable = error?.raw === 'byok_store' || error?.raw === 'byok_unavailable';
        state = { kind: repair ? 'repair' : unavailable ? 'unavailable' : 'failed' };
      }
    },
  };
}
