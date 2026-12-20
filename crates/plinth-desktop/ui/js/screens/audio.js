// Explicit product entry for the local audio workbench. Nothing is sent or played on mount:
// the session starts only from the two explicit actions, and the view destroys its waits on leave.
import { $, esc, ico } from '../util.js';
import { getLang, t } from '../i18n.js';
import {
  loadAudioWorkbenchCopy,
  mountAudioWorkbench,
} from '../../audio-workbench/index.js';
import { createTauriAudioClient } from '../../audio-workbench/ipc-client.js';
import { createMemoryAudioPlayback } from '../../audio-workbench/playback.js';

const el = () => $('[data-view=audio]');
let generation = 0;
let mounted = null;

function unmount() {
  if (!mounted) return;
  try { mounted.destroy(); } catch { /* already detached */ }
  mounted = null;
}

export function destroy() {
  generation += 1;
  unmount();
  el()?.replaceChildren();
}

function shell(heading, body) {
  return `<div class="page-head"><div><p class="t-eyebrow">${esc(t('audio.entry_eyebrow'))}</p><h1 class="t-display" id="h-audio" tabindex="-1">${esc(heading)}</h1></div><p class="t-meta" role="status">${esc(body)}</p></div>`;
}

export async function render() {
  const root = el();
  if (!root) return;
  const mine = ++generation;
  unmount();
  root.innerHTML = shell(t('common.audio'), t('common.reading'));
  let copy;
  try {
    copy = await loadAudioWorkbenchCopy(getLang());
  } catch (error) {
    if (mine !== generation || !root.isConnected) return;
    root.innerHTML = shell(t('common.audio'), t('audio.entry_load_failed')) +
      `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(error?.message || String(error))}</p></div></div>`;
    return;
  }
  if (mine !== generation || !root.isConnected) return;
  try {
    const client = createTauriAudioClient({
      invoke: (command, args) => window.__TAURI__.core.invoke(command, args),
    });
    const playback = createMemoryAudioPlayback();
    mounted = mountAudioWorkbench(root, {
      client,
      copy,
      playback,
      catalog: {},
      idPrefix: 'audio',
      headingId: 'h-audio',
      badge: copy.ipc_connected,
    });
  } catch (error) {
    mounted = null;
    root.innerHTML = shell(t('common.audio'), t('audio.entry_load_failed')) +
      `<div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-meta">${esc(error?.message || String(error))}</p></div></div>`;
  }
}
