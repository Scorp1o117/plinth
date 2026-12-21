import { describeService } from './service-discovery.mjs';

// Inject as listModels alongside checkByokTarget in externalModels. The picker
// consumes each explicit confirmation once and parses the decoded response.
// getVerified returns the current stable chatTarget.state object. The host still
// owns native approval, single-use tickets and the credential lock.
export function savedOpenAIList(getVerified, tickets) {
  return async function listModels(target, signal) {
    let id, listening = false;
    async function cancel() {
      try { await tickets.cancel(id); } catch { /* already retired or unavailable */ }
    }
    try {
      const { protocol, baseUrl, model, keyRef, modelsUrl } = target;
      if (signal.aborted || protocol !== 'openai'
          || typeof keyRef !== 'string' || !keyRef.trim()
          || typeof model !== 'string' || !model.trim()
          || modelsUrl !== describeService(protocol, baseUrl).modelsUrl
          || !modelsUrl.startsWith('https://')) throw new Error();

      // A recheck or even a same-name replacement retires this snapshot.
      const saved = getVerified();
      const matches = state => state === saved && state?.kind === 'verified'
        && (state.protocol === undefined || state.protocol === protocol)
        && state.keyRef === keyRef && state.baseUrl === baseUrl && state.model === model;
      if (!matches(saved)) throw new Error();
      id = await tickets.prepare(keyRef);
      if (typeof id !== 'string' || !id.trim()) throw new Error();
      if (signal.aborted || !matches(getVerified())) throw new Error();
      signal.addEventListener('abort', cancel, { once: true });
      listening = true;
      const payload = await tickets.review(id);
      if (signal.aborted || !matches(getVerified())) throw new Error();
      return payload;
    } catch {
      // Retire a late ticket even if reading the current profile failed.
      if (!listening && typeof id === 'string' && id.trim()) void cancel();
      // Host failures and cancellation reasons must not escape the adapter.
      throw new Error('Model list unavailable');
    } finally {
      if (listening) signal.removeEventListener('abort', cancel);
    }
  };
}
