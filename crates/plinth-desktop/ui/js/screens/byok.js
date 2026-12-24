import { $, openDlg, closeDlg, confirmDialog, toast } from '../util.js';
import { api } from '../api.js';
import { t } from '../i18n.js';

// The password lives in the input until an explicit save. No drafts, settings patches or events.
export function byokActions({ $, api, t, openDlg, closeDlg, confirmDialog, toast }) {
  let previousRef = null;
  let busy = false;
  let session = 0;
  const dialog = () => $('#dlg-byok');
  const warning = () => $('#byok-warning');
  function hideWarning() {
    const el = warning();
    if (el) { el.hidden = true; el.textContent = ''; }
  }
  function showWarning() {
    const el = warning();
    if (el) { el.textContent = t('byok.draft_warning'); el.hidden = false; }
  }
  function lock(value) {
    busy = value;
    dialog().dataset.busy = String(value);
    for (const field of dialog().querySelectorAll('input, button')) field.disabled = value;
  }
  function clear() {
    previousRef = null;
    for (const input of dialog().querySelectorAll('input')) input.value = '';
    $('#byok-status').textContent = '';
    $('#byok-remove').hidden = true;
  }
  function fail(error) {
    const status = $('#byok-status');
    if (error?.raw === 'byok_too_large') {
      status.textContent = t('byok.too_large');
      return;
    }
    const urlError = {
      byok_dot_segment: 'byok.dot_segment',
      byok_url_chars: 'byok.url_chars',
      byok_url_prefix: 'byok.url_prefix',
    };
    if (Object.hasOwn(urlError, error?.raw)) {
      status.textContent = t(urlError[error.raw]);
      $('#byok-base').focus();
      return;
    }
    if (error?.raw === 'byok_invalid') {
      status.textContent = t('byok.invalid');
      return;
    }
    // A read-back error can mean that the write took effect. Require a fresh read.
    clear();
    $('#byok-save').disabled = true;
    for (const field of dialog().querySelectorAll('input')) field.disabled = true;
    status.textContent = error?.raw === 'byok_unavailable' ? t('byok.unavailable')
      : error?.raw === 'byok_stale' ? t('byok.stale') : t('byok.failed');
  }
  async function change(remove) {
    if (busy || !dialog().open || $('#byok-save').disabled || (remove && !previousRef)) return;
    const current = session;
    const key = $('#byok-key');
    if (!remove && !key.value) {
      $('#byok-status').textContent = t('byok.required');
      key.focus();
      return;
    }
    lock(true);
    try {
      if (remove) {
        const approved = await confirmDialog({ title: t('byok.remove'), body: t('byok.confirm') + ' ' + t('byok.draft_warning'), ok: t('common.remove'), danger: true });
        if (session !== current) return;
        if (!approved) {
          lock(false);
          return;
        }
        await api.deleteByok(previousRef);
      } else {
        const request = api.saveByok({
          baseUrl: $('#byok-base').value, model: $('#byok-model').value.trim(),
          apiKey: key.value, previousRef,
        });
        key.value = '';
        await request;
      }
      if (session !== current) return;
      hideWarning();
      clear();
      closeDlg(dialog());
      toast(remove ? t('byok.removed') : t('common.saved'));
    } catch (error) {
      if (session !== current) return;
      key.value = '';
      lock(false);
      fail(error);
    }
  }
  return {
    async 'byok-open'() {
      if (busy || dialog().open) return;
      clear();
      hideWarning();
      const current = ++session;
      dialog().onclose = () => { session++; clear(); hideWarning(); lock(false); };
      lock(true);
      $('#byok-status').textContent = t('byok.loading');
      openDlg(dialog());
      try {
        const profile = await api.byok();
        if (session !== current) return;
        previousRef = profile?.keyRef ?? null;
        $('#byok-base').value = profile?.baseUrl ?? '';
        $('#byok-model').value = profile?.model ?? '';
        $('#byok-status').textContent = profile ? t('byok.configured') : t('byok.empty');
        if (profile) showWarning(); else hideWarning();
        $('#byok-remove').hidden = !profile;
        $('#byok-save').textContent = profile ? t('byok.replace') : t('byok.save');
        lock(false);
        $(profile ? '#byok-key' : '#byok-base').focus();
      } catch (error) {
        if (session !== current) return;
        lock(false);
        fail(error);
      }
    },
    'byok-save': () => change(false),
    'byok-remove': () => change(true),
  };
}

export const actions = byokActions({ $, api, t, openDlg, closeDlg, confirmDialog, toast });
