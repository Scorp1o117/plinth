import { describeService, parseModels } from './service-discovery.mjs';

// Session-only candidates. The caller owns the local selection and must invalidate
// this session on profile changes or revocation. Nothing here saves or sends a turn.
// The injected host must bind the exact request under its credential gate before
// starting one GET, honor cancellation, and return decoded success JSON only.
// No redirects, retries or fallback. There is intentionally no default transport.
export function externalModels(host) {
  let state = Object.freeze({ kind: 'idle' });
  let controller;

  function cancel() {
    const old = controller;
    controller = undefined;
    state = Object.freeze({ kind: 'idle' });
    old?.abort();
  }

  function prepare(profile) {
    cancel();
    const { protocol, baseUrl, keyRef, model } = profile;
    const { modelsUrl } = describeService(protocol, baseUrl);
    // Anonymous endpoints omit keyRef. Never downgrade an invalid binding.
    const anonymous = keyRef === undefined && model === undefined;
    if (!anonymous && (!modelsUrl.startsWith('https://')
        || typeof keyRef !== 'string' || !keyRef.trim()
        || typeof model !== 'string' || !model.trim())) {
      throw new TypeError('Invalid external profile');
    }
    const binding = anonymous ? {} : { keyRef, model };
    // Keep the exact stored base for checkByokTarget, including a trailing slash.
    const target = Object.freeze({ protocol, baseUrl, modelsUrl, ...binding });
    state = Object.freeze({ kind: 'preview', target, expires: performance.now() + 60_000 });
    return state;
  }

  async function verify(target) {
    if (target.keyRef === undefined) return;
    const saved = await host.checkByokTarget(target.keyRef);
    if (saved?.keyRef !== target.keyRef || saved.baseUrl !== target.baseUrl
        || saved.model !== target.model) throw new Error('Profile changed');
  }

  async function confirm(preview) {
    if (state.kind !== 'preview' || preview !== state) return;
    const { target } = preview;
    const pending = Object.freeze({ kind: 'loading', target });
    state = pending;
    const request = new AbortController();
    controller = request;
    try {
      await verify(target);
      if (state !== pending) return;
      if (performance.now() >= preview.expires) throw new Error('Confirmation expired');
      const payload = await host.listModels(target, request.signal);
      if (state !== pending) return;
      await verify(target);
      if (state !== pending) return;
      const models = parseModels(target.protocol, payload);
      state = Object.freeze({ kind: 'ready', target, models: Object.freeze(models.map(Object.freeze)) });
    } catch {
      // Host errors may contain sensitive input. Leave diagnostics to the host.
      if (state === pending) state = Object.freeze({ kind: 'failed' });
    } finally {
      if (controller === request) controller = undefined;
    }
  }

  // Require a row from this exact listing, even when different sources share IDs.
  async function select(row) {
    if (state.kind !== 'ready' || !state.models.includes(row)) return;
    const { target } = state;
    const pending = Object.freeze({ kind: 'selecting', target });
    state = pending;
    try {
      await verify(target);
      if (state !== pending) return;
      state = Object.freeze({ kind: 'selected', target, model: row.id });
    } catch {
      if (state === pending) state = Object.freeze({ kind: 'failed' });
    }
  }

  return { get state() { return state; }, prepare, confirm, select, cancel, revoke: cancel };
}
