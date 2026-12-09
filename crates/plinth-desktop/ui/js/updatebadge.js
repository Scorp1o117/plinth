// The quiet update badge in the top-right (issue #79) and the panel it opens.
//
// The badge is a second face of the state the Updates card already watches (`S.update`, fed by
// `update://state` / `update://progress` events and `api.updateStatus()`): it shows only while an update
// is on its way, and every word it uses is the card's own. Clicking it opens a small panel with the new
// version's notes (the same text latest.json carries, through js/updatenotes.js) and the card's update
// buttons; the settings card stays the place with the full details. No second poll is started here:
// `checking` is shown only while a check the app already started is running, and this module never
// asks for one on its own. Kept free of DOM writes in its pure half (badgeView) so
// tools/test-update-badge.mjs can pin the state mapping without a webview.

// The states in which the badge is visible at all: an update exists (announced, downloading, downloaded
// and verifying for the next start, or installing). Idle, checking, none and no_source stay hidden - the
// card says those words in Settings, and a permanent pill would only nag.
export const BADGE_STATES = ['available', 'downloading', 'ready', 'installing'];

/** Whether the badge shows for this update status. */
export const badgeVisible = (u) => !!u && BADGE_STATES.includes(u.state || '');

/** The version the badge and panel name: the announced one, else the downloaded package's. */
export function badgeVersion(u) {
  const v = String(u?.version || u?.pending?.version || '').trim();
  return v;
}

/**
 * What the badge and its panel show for one update status - the pure mapping the shell renders.
 * `statusKey`/`statusParams` name the card's own wording (js/i18n.js keys, the same ones the Updates
 * card uses) so the badge never invents a second set of words; `label` is the pill's short text.
 * `installNow`/`installLater` say which of the card's two buttons the panel offers.
 */
export function badgeView(u) {
  const s = u?.state || 'idle';
  const version = badgeVersion(u);
  const base = { state: s, version, visible: badgeVisible(u), progressPct: null, installNow: false, installLater: false, releaseUrl: '' };
  switch (s) {
    case 'available':
      return { ...base, labelKey: 'app.new_version_available', statusKey: 'settings.new_version', statusParams: { version }, installNow: true, installLater: true };
    case 'downloading':
      return { ...base, labelKey: 'app.downloading_update', statusKey: 'settings.downloading_and_verifying', statusParams: {}, progressPct: Math.max(0, Math.min(1, Number(u?.pct) || 0)) };
    case 'ready':
      return { ...base, labelKey: 'app.update_ready', statusKey: 'settings.downloaded_and_signature_verified_it', statusParams: {}, installNow: true };
    case 'installing':
      return { ...base, labelKey: 'app.installing_update', statusKey: 'settings.installing_plinth_will_reopen', statusParams: {} };
    case 'error':
      // Not on the badge itself (a failure is not an update on its way), but the panel must still be
      // able to say so honestly if it was open when the download failed.
      return { ...base, labelKey: 'settings.failed', statusKey: 'settings.failed', statusParams: {} };
    default:
      return { ...base, labelKey: '', statusKey: '', statusParams: {} };
  }
}
