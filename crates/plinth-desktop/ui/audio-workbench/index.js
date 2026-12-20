// Standalone desktop audio surface. It deliberately has no route, store or public-entry imports.
// An integrator supplies the loopback client, catalog and one of these module-local catalogs.
import { esc, ico, patchText } from '../js/util.js';
import { swapIn } from '../js/motion.js';
import { createAudioSession } from './session.js';

export { createGatewayAudioClient, AudioRequestError } from './client.js';
export { createTauriAudioClient, AUDIO_IPC_LIMITS } from './ipc-client.js';
export { createMemoryAudioPlayback } from './playback.js';
export { parseWavBytes, hasWavMagic } from './wav.js';
export { createAudioSession } from './session.js';

const say = (copy, key, params = {}) => String(copy[key] ?? key).replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? `{${name}}`));
const items = (value) => (Array.isArray(value) ? value : []).map((row) => typeof row === 'string' ? { id: row, label: row } : row);

function options(rows, id, field, emptyLabel, describedBy) {
  const listId = `${id}-options`;
  const choices = items(rows).map((row) => `<option value="${esc(row.id)}">${esc(row.label ?? row.id)}</option>`).join('');
  return `<input class="input" id="${esc(id)}" data-audio-field="${esc(field)}" list="${esc(listId)}" placeholder="${esc(emptyLabel)}" aria-describedby="${esc(describedBy)}" autocomplete="off" spellcheck="false"><datalist id="${esc(listId)}">${choices}</datalist>`;
}

const retryButton = (mode, copy) => `<button type="button" class="btn btn-outline sm" data-audio-action="retry-${mode}">${ico('refresh', true)}${esc(copy.retry)}</button>`;
// Local validation errors have no request snapshot to repeat, so they must not offer a dead Retry control.
const retryControl = (mode, state, copy) => (state.request !== null && state.error?.key !== 'no_file' && state.error?.key !== 'invalid_text'
  ? retryButton(mode, copy) : '');

function errorText(mode, state, copy) {
  if (state.error?.key === 'no_file') return copy.no_file_error;
  if (state.error?.key === 'invalid_text') return copy.invalid_text_error;
  return state.error?.message || copy.request_failed;
}

/** The live part is also pure markup so the loading/error/cancel states are testable without a WebView. */
export function audioStatusHtml(mode, state, copy) {
  const isTranscription = mode === 'transcription';
  if (state.status === 'loading') {
    return `<div class="audio-loading" role="status"><p class="t-item">${ico('loader', true).replace('class="icon', 'class="icon spin')}${esc(copy[isTranscription ? 'transcribing' : 'generating'])}</p><p class="t-meta">${esc(copy.cancel_note)}</p></div>`;
  }
  if (state.status === 'idle') {
    return `<p class="t-meta" role="status">${esc(copy[isTranscription ? 'transcription_ready' : 'speech_ready'])}</p>`;
  }
  if (state.status === 'success') {
    return `<div class="notice ok-note" role="status">${ico('check', true)}<span>${esc(copy.transcription_done)}</span></div>`;
  }
  if (state.status === 'ready' || state.status === 'reading') {
    const playbackError = state.playbackError
      ? `<p class="t-meta" role="alert">${esc(say(copy, 'playback_failed', { detail: state.playbackError.message }))}</p>` : '';
    return `<div role="status"><p class="t-item">${ico(state.status === 'reading' ? 'pulse' : 'check', true)}${esc(copy[state.status === 'reading' ? 'reading_aloud' : 'speech_audio_ready'])}</p>${playbackError}</div>`;
  }
  if (state.status === 'cancelled') {
    const retry = retryControl(mode, state, copy);
    return `<div class="notice caution" role="status">${ico('stop', true)}<div class="grow"><p class="t-item">${esc(copy.cancelled)}</p><p class="t-meta">${esc(copy.cancelled_detail)}</p>${retry ? `<div class="chips">${retry}</div>` : ''}</div></div>`;
  }
  const detail = errorText(mode, state, copy);
  const meta = [
    state.error?.status ? say(copy, 'http_status', { status: state.error.status }) : '',
    state.error?.retryAfter ? say(copy, 'retry_after', { value: state.error.retryAfter }) : '',
  ].filter(Boolean);
  const retry = retryControl(mode, state, copy);
  return `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-item">${esc(copy.request_failed)}</p><p class="t-meta">${esc(detail)}</p>${meta.length ? `<p class="t-meta">${esc(meta.join(' · '))}</p>` : ''}${retry ? `<div class="chips">${retry}</div>` : ''}</div></div>`;
}

/**
 * Static shell; live values are patched in place so file inputs, text selection and focus survive updates.
 * Catalog rows are request identifiers supplied by the host, never a discovered text-model or engine choice.
 */
export function renderAudioWorkbench({ copy, catalog = {}, idPrefix = 'audio-workbench', headingId = `${idPrefix}-title`, badge = null }) {
  if (!copy) throw new TypeError('A module-local audio copy catalog is required');
  const warnings = items(catalog.warnings).map((row) => row.label ?? row.id);
  const warningHtml = warnings.length ? `<div class="notice caution" role="status">${ico('warning')}<div class="grow"><p class="t-item">${esc(copy.warnings_title)}</p>${warnings.map((warning) => `<p class="t-meta">${esc(warning)}</p>`).join('')}</div></div>` : '';
  const connection = badge || copy.not_connected;
  return `<section class="audio-workbench" aria-labelledby="${esc(headingId)}">
    <div class="page-head"><div><p class="t-eyebrow">${esc(copy.eyebrow)}</p><h1 class="t-display" id="${esc(headingId)}" tabindex="-1">${esc(copy.title)}</h1></div><p class="t-meta">${esc(copy.intro)}</p><span class="badge mist audio-connection">${ico('info', true)}${esc(connection)}</span></div>
    ${warningHtml}
    <div class="audio-grid">
      <section class="card audio-mode-panel" data-audio-mode="transcription" aria-labelledby="${esc(idPrefix)}-transcription-title">
        <header><h2 class="t-card" id="${esc(idPrefix)}-transcription-title">${ico('file', true)} ${esc(copy.transcription_title)}</h2><span class="t-meta">${esc(copy.transcription_note)}</span></header>
        <form data-audio-form="transcription" novalidate>
          <div class="field"><label for="${esc(idPrefix)}-transcription-model">${esc(copy.model)}</label>${options(catalog.transcriptionModels, `${idPrefix}-transcription-model`, 'transcription-model', copy.engine_default_model, `${idPrefix}-model-hint`)}<span class="hint" id="${esc(idPrefix)}-model-hint">${esc(copy.model_hint)}</span></div>
          <div class="field"><label for="${esc(idPrefix)}-audio-file">${esc(copy.audio_file)}</label><input class="input" id="${esc(idPrefix)}-audio-file" data-audio-field="transcription-file" type="file" accept=".wav,audio/wav" aria-describedby="${esc(idPrefix)}-wav-hint"><span class="hint" id="${esc(idPrefix)}-wav-hint">${esc(copy.wav_hint)}</span></div>
          <div class="chips"><button class="btn btn-primary" type="submit" data-audio-action="start-transcription">${ico('start', true)}${esc(copy.start_transcription)}</button><button class="btn btn-outline" type="button" data-audio-action="cancel-transcription" hidden>${ico('stop', true)}${esc(copy.cancel_transcription)}</button></div>
        </form>
        <div class="bar indet" data-audio-progress="transcription" role="progressbar" aria-label="${esc(copy.loading_transcription)}" hidden><i></i></div>
        <div class="audio-status" data-audio-status="transcription" aria-live="polite">${audioStatusHtml('transcription', { status: 'idle' }, copy)}</div>
        <pre class="audio-output" data-audio-result="transcription" tabindex="0" aria-label="${esc(copy.transcript_label)}" hidden></pre>
      </section>

      <section class="card audio-mode-panel" data-audio-mode="speech" aria-labelledby="${esc(idPrefix)}-speech-title">
        <header><h2 class="t-card" id="${esc(idPrefix)}-speech-title">${ico('pulse', true)} ${esc(copy.speech_title)}</h2><span class="t-meta">${esc(copy.speech_note)}</span></header>
        <form data-audio-form="speech" novalidate>
          <div class="field"><label for="${esc(idPrefix)}-speech-model">${esc(copy.model)}</label>${options(catalog.speechModels, `${idPrefix}-speech-model`, 'speech-model', copy.engine_default_model, `${idPrefix}-speech-model-hint`)}<span class="hint" id="${esc(idPrefix)}-speech-model-hint">${esc(copy.model_hint)}</span></div>
          <div class="field"><label for="${esc(idPrefix)}-voice">${esc(copy.voice)}</label>${options(catalog.voices, `${idPrefix}-voice`, 'speech-voice', copy.engine_default_voice, `${idPrefix}-voice-hint`)}<span class="hint" id="${esc(idPrefix)}-voice-hint">${esc(copy.voice_hint)}</span></div>
          <div class="field"><label for="${esc(idPrefix)}-speech-text">${esc(copy.text)}</label><textarea class="input" id="${esc(idPrefix)}-speech-text" data-audio-field="speech-text" aria-describedby="${esc(idPrefix)}-text-hint ${esc(idPrefix)}-char-count"></textarea><div class="audio-field-meta"><span class="hint" id="${esc(idPrefix)}-text-hint">${esc(copy.text_hint)}</span><span class="hint" id="${esc(idPrefix)}-char-count" data-audio-char-count>${esc(say(copy, 'characters', { count: 0 }))}</span></div></div>
          <div class="chips">
            <button class="btn btn-primary" type="submit" data-audio-action="start-speech">${ico('start', true)}${esc(copy.read_aloud)}</button>
            <button class="btn btn-outline" type="button" data-audio-action="replay-speech" hidden>${ico('start', true)}${esc(copy.replay_speech)}</button>
            <button class="btn btn-outline" type="button" data-audio-action="stop-speech" hidden>${ico('stop', true)}${esc(copy.stop_speech)}</button>
          </div>
        </form>
        <div class="bar indet" data-audio-progress="speech" role="progressbar" aria-label="${esc(copy.loading_speech)}" hidden><i></i></div>
        <div class="audio-status" data-audio-status="speech" aria-live="polite">${audioStatusHtml('speech', { status: 'idle' }, copy)}</div>
        <audio class="audio-playback" data-audio-playback controls preload="none" aria-label="${esc(copy.playback_label)}" hidden></audio>
      </section>
    </div>
  </section>`;
}

/** Native audio element adapter; object URLs are revoked on replacement and destroy. */
export function createAudioElementPlayback(audio, urlApi = globalThis.URL) {
  let objectUrl = '';
  const clear = () => {
    try { audio.pause(); } catch { /* an already detached element */ }
    audio.removeAttribute('src');
    try { audio.load(); } catch { /* older WebView */ }
    audio.hidden = true;
    if (objectUrl) urlApi.revokeObjectURL(objectUrl);
    objectUrl = '';
  };
  return {
    async play(blob) {
      clear();
      objectUrl = urlApi.createObjectURL(blob);
      audio.src = objectUrl;
      audio.hidden = false;
      audio.load();
      await audio.play();
    },
    stop() {
      try { audio.pause(); audio.currentTime = 0; } catch { /* no current source */ }
    },
    clear,
    destroy: clear,
  };
}

async function defaultCopyLoader(locale, fetchImpl) {
  const language = String(locale).toLowerCase().startsWith('zh') ? 'zh-CN' : 'en';
  const response = await fetchImpl(new URL(`./i18n/${language}.json`, import.meta.url), { cache: 'no-cache' });
  if (!response.ok) throw new Error(`Could not load the ${language} audio copy (${response.status})`);
  return response.json();
}

export async function loadAudioWorkbenchCopy(locale = 'en', fetchImpl = globalThis.fetch) {
  if (typeof fetchImpl !== 'function') throw new TypeError('fetchImpl is required');
  return defaultCopyLoader(locale, fetchImpl);
}

/**
 * Mount only into a caller-provided element. No public navigation is added and no backend is contacted
 * until one of the two explicit start actions. Returns the session and an idempotent destroy function.
 */
export function mountAudioWorkbench(root, {
  client, copy, catalog = {}, idPrefix = 'audio-workbench', headingId = `${idPrefix}-title`, badge = null, playback = null,
} = {}) {
  if (!root) throw new TypeError('A mount root is required');
  root.innerHTML = renderAudioWorkbench({ copy, catalog, idPrefix, headingId, badge });
  const q = (selector) => root.querySelector(selector);
  const audio = q('[data-audio-playback]');
  const player = playback || createAudioElementPlayback(audio);
  const signatures = { transcription: '', speech: '' };
  let session;
  let destroyed = false;

  const paint = (state, mode) => {
    if (destroyed) return;
    const current = state[mode];
    const panel = q(`[data-audio-mode="${mode}"]`);
    const loading = current.status === 'loading';
    panel.dataset.state = current.status;
    panel.setAttribute('aria-busy', String(loading));
    q(`[data-audio-progress="${mode}"]`).hidden = !loading;
    const status = q(`[data-audio-status="${mode}"]`);
    status.innerHTML = audioStatusHtml(mode, current, copy);
    const signature = JSON.stringify([current.status, current.error, current.playbackError]);
    if (signatures[mode] && signatures[mode] !== signature) swapIn(status);
    signatures[mode] = signature;
    const start = q(`[data-audio-action="start-${mode}"]`);
    start.setAttribute('aria-disabled', String(loading));
    panel.querySelectorAll('[data-audio-field]').forEach((field) => { field.disabled = loading; });
    const invalid = current.status === 'error' ? current.error?.key : null;
    if (mode === 'transcription') {
      const fileField = q('[data-audio-field="transcription-file"]');
      if (fileField) {
        if (invalid === 'no_file') fileField.setAttribute('aria-invalid', 'true');
        else fileField.removeAttribute('aria-invalid');
      }
      q('[data-audio-action="cancel-transcription"]').hidden = !loading;
      const result = q('[data-audio-result="transcription"]');
      result.hidden = current.status !== 'success';
      patchText(result, current.result);
    } else {
      const textField = q('[data-audio-field="speech-text"]');
      if (textField) {
        if (invalid === 'invalid_text') textField.setAttribute('aria-invalid', 'true');
        else textField.removeAttribute('aria-invalid');
      }
      const memory = player.usesAudioElement === false;
      const canReplay = memory && current.audio && current.status === 'ready' && !current.playbackPending;
      q('[data-audio-action="replay-speech"]').hidden = !canReplay;
      q('[data-audio-action="stop-speech"]').hidden = !!canReplay || !['loading', 'ready', 'reading'].includes(current.status);
      audio.hidden = !current.audio || memory;
      patchText(q('[data-audio-char-count]'), say(copy, 'characters', { count: [...current.input].length }));
    }
  };
  session = createAudioSession({ client, playback: player, onChange: paint });
  player.onEnded?.(() => session.speechPlaybackEnded());

  const focusInvalid = (mode) => {
    const current = session.state[mode];
    const field = current.error?.key === 'no_file' ? 'transcription-file'
      : current.error?.key === 'invalid_text' ? 'speech-text' : '';
    if (field) q(`[data-audio-field="${field}"]`)?.focus();
  };
  const onSubmit = (event) => {
    const form = event.target.closest?.('[data-audio-form]');
    if (!form) return;
    event.preventDefault();
    const mode = form.dataset.audioForm;
    if (mode === 'transcription') {
      session.startTranscription();
      focusInvalid('transcription');
    }
    if (mode === 'speech') {
      player.preparePlayback?.();
      session.startSpeech();
      focusInvalid('speech');
    }
  };
  const onClick = (event) => {
    const button = event.target.closest?.('[data-audio-action]');
    if (!button || button.getAttribute('aria-disabled') === 'true') return;
    const action = button.dataset.audioAction;
    if (action === 'start-speech' || action === 'retry-speech') player.preparePlayback?.();
    if (action === 'cancel-transcription') session.cancelTranscription();
    if (action === 'stop-speech') session.stopSpeech();
    if (action === 'replay-speech') session.replaySpeech();
    if (action === 'retry-transcription') session.retryTranscription();
    if (action === 'retry-speech') session.retrySpeech();
    if (action.startsWith('retry-') || action === 'cancel-transcription') {
      const mode = action.endsWith('speech') ? 'speech' : 'transcription';
      q(`[data-audio-action="start-${mode}"]`)?.focus({ preventScroll: true });
    }
  };
  const onChange = (event) => {
    const field = event.target.dataset?.audioField;
    if (field === 'transcription-file') session.setTranscriptionFile(event.target.files?.[0] || null);
    if (field === 'transcription-model') session.setTranscriptionModel(event.target.value);
    if (field === 'speech-model') session.setSpeechModel(event.target.value);
    if (field === 'speech-voice') session.setSpeechVoice(event.target.value);
  };
  const onInput = (event) => {
    if (event.target.dataset?.audioField === 'speech-text') session.setSpeechText(event.target.value);
  };
  const onEnded = () => session.speechPlaybackEnded();
  root.addEventListener('submit', onSubmit);
  root.addEventListener('click', onClick);
  root.addEventListener('change', onChange);
  root.addEventListener('input', onInput);
  audio.addEventListener('ended', onEnded);
  paint(session.state, 'transcription');
  paint(session.state, 'speech');

  return {
    session,
    destroy() {
      if (destroyed) return;
      destroyed = true;
      root.removeEventListener('submit', onSubmit);
      root.removeEventListener('click', onClick);
      root.removeEventListener('change', onChange);
      root.removeEventListener('input', onInput);
      audio.removeEventListener('ended', onEnded);
      session.destroy();
    },
  };
}
