// UI-owned request lifecycle. No engine discovery, switching, automatic retry or process teardown.
// Aborting fetch cancels this view's wait; the audio host may finish its native operation (#398).

const idle = (extra = {}) => ({
  status: 'idle', error: null, request: null, run: 0, ...extra,
});

const asError = (error) => ({
  message: String(error?.message || error || 'Unknown audio error'),
  status: Number(error?.status) || 0,
  code: error?.code || null,
  retryAfter: error?.retryAfter || null,
});

export function createAudioSession({ client, playback = null, onChange = () => {} } = {}) {
  if (!client?.transcribe || !client?.speech) throw new TypeError('An audio client is required');
  const state = {
    transcription: idle({ file: null, model: '', result: '' }),
    speech: idle({ input: '', model: '', voice: '', audio: null, playbackPending: false, playbackError: false }),
  };
  const controllers = { transcription: null, speech: null };
  let destroyed = false;
  const notify = (mode) => { if (!destroyed) onChange(state, mode); };
  const current = (mode, run) => !destroyed && state[mode].run === run;

  function resetTranscription() {
    const mode = state.transcription;
    if (mode.status === 'loading') return false;
    Object.assign(mode, idle({ file: mode.file, model: mode.model, result: '' }), { run: mode.run });
    notify('transcription');
    return true;
  }

  function resetSpeech() {
    const mode = state.speech;
    if (mode.status === 'loading') return false;
    playback?.stop?.();
    playback?.clear?.();
    Object.assign(mode, idle({ input: mode.input, model: mode.model, voice: mode.voice, audio: null, playbackPending: false, playbackError: false }), { run: mode.run + 1 });
    notify('speech');
    return true;
  }

  async function runTranscription(request) {
    const mode = state.transcription;
    const run = mode.run + 1;
    const controller = new AbortController();
    controllers.transcription = controller;
    Object.assign(mode, { status: 'loading', error: null, request, result: '', run });
    notify('transcription');
    try {
      const text = await client.transcribe(request, { signal: controller.signal });
      if (!current('transcription', run)) return false;
      mode.result = text;
      mode.status = 'success';
      notify('transcription');
      return true;
    } catch (error) {
      if (!current('transcription', run)) return false;
      mode.error = asError(error);
      mode.status = 'error';
      notify('transcription');
      return false;
    } finally {
      if (current('transcription', run)) controllers.transcription = null;
    }
  }

  async function playGenerated(run) {
    const mode = state.speech;
    mode.status = 'ready';
    mode.playbackPending = !!playback?.play;
    mode.playbackError = false;
    notify('speech');
    if (!playback?.play || !current('speech', run)) return false;
    try {
      await playback.play(mode.audio);
      if (!current('speech', run)) return false;
      mode.status = 'reading';
    } catch (error) {
      // Playback refusal keeps the generated WAV available without another request.
      if (!current('speech', run)) return false;
      mode.playbackError = asError(error);
    }
    mode.playbackPending = false;
    notify('speech');
    return !mode.playbackError;
  }

  async function runSpeech(request) {
    const mode = state.speech;
    const run = mode.run + 1;
    const controller = new AbortController();
    controllers.speech = controller;
    playback?.stop?.();
    playback?.clear?.();
    Object.assign(mode, { status: 'loading', error: null, request, audio: null, playbackPending: false, playbackError: false, run });
    notify('speech');
    try {
      const audio = await client.speech(request, { signal: controller.signal });
      if (!current('speech', run)) return false;
      controllers.speech = null;
      mode.audio = audio;
      await playGenerated(run);
      return true;
    } catch (error) {
      if (!current('speech', run)) return false;
      mode.error = asError(error);
      mode.status = 'error';
      notify('speech');
      return false;
    } finally {
      if (current('speech', run)) controllers.speech = null;
    }
  }

  return {
    state,
    setTranscriptionFile(file) {
      if (state.transcription.status === 'loading') return false;
      state.transcription.file = file || null;
      return resetTranscription();
    },
    setTranscriptionModel(model) {
      if (state.transcription.status === 'loading') return false;
      state.transcription.model = model;
      return resetTranscription();
    },
    setSpeechText(input) {
      if (state.speech.status === 'loading') return false;
      state.speech.input = input;
      return resetSpeech();
    },
    setSpeechModel(model) {
      if (state.speech.status === 'loading') return false;
      state.speech.model = model;
      return resetSpeech();
    },
    setSpeechVoice(voice) {
      if (state.speech.status === 'loading') return false;
      state.speech.voice = voice;
      return resetSpeech();
    },
    startTranscription() {
      const mode = state.transcription;
      if (destroyed || mode.status === 'loading') return Promise.resolve(false);
      if (!mode.file || Number(mode.file.size) <= 0) {
        mode.status = 'error';
        mode.error = { key: 'no_file' };
        mode.request = null;
        notify('transcription');
        return Promise.resolve(false);
      }
      return runTranscription({ file: mode.file, model: mode.model });
    },
    retryTranscription() {
      const mode = state.transcription;
      if (destroyed || mode.status === 'loading' || !mode.request) return Promise.resolve(false);
      return runTranscription(mode.request);
    },
    cancelTranscription() {
      const mode = state.transcription;
      if (destroyed || mode.status !== 'loading') return false;
      mode.run += 1;
      controllers.transcription?.abort();
      controllers.transcription = null;
      mode.status = 'cancelled';
      mode.error = null;
      notify('transcription');
      return true;
    },
    startSpeech() {
      const mode = state.speech;
      if (destroyed || mode.status === 'loading') return Promise.resolve(false);
      if (!mode.input.trim() || mode.input.includes('\0') || [...mode.input].length > 256) {
        mode.status = 'error';
        mode.error = { key: 'invalid_text' };
        mode.request = null;
        notify('speech');
        return Promise.resolve(false);
      }
      return runSpeech({ input: mode.input, model: mode.model, voice: mode.voice });
    },
    retrySpeech() {
      const mode = state.speech;
      if (destroyed || mode.status === 'loading' || !mode.request) return Promise.resolve(false);
      return runSpeech(mode.request);
    },
    replaySpeech() {
      const mode = state.speech;
      if (destroyed || mode.status !== 'ready' || mode.playbackPending || !mode.audio || !playback?.play) {
        return Promise.resolve(false);
      }
      playback.preparePlayback?.();
      return playGenerated(++mode.run);
    },
    stopSpeech() {
      const mode = state.speech;
      if (destroyed || !['loading', 'ready', 'reading'].includes(mode.status)) return false;
      mode.run += 1;
      controllers.speech?.abort();
      controllers.speech = null;
      playback?.stop?.();
      if (mode.status === 'loading') {
        mode.status = 'cancelled';
        mode.error = null;
        mode.audio = null;
      } else {
        // Stopping playback never destroys the generated audio or claims to stop the host.
        mode.status = 'ready';
      }
      mode.playbackPending = false;
      mode.playbackError = false;
      notify('speech');
      return true;
    },
    speechPlaybackEnded() {
      if (destroyed || state.speech.status !== 'reading') return;
      state.speech.status = 'ready';
      notify('speech');
    },
    destroy() {
      if (destroyed) return;
      destroyed = true;
      state.transcription.run += 1;
      state.speech.run += 1;
      controllers.transcription?.abort();
      controllers.speech?.abort();
      playback?.destroy?.();
    },
  };
}
