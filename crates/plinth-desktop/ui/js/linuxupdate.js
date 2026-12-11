// The Linux package update (0.1.7): an AppImage replaces itself, a .deb is only downloaded.
//
// The state comes from `linux_update_status` / `linux_update_check` / `linux_update_download` (src/real/linuxupd.rs) and
// from the `linux_update://state` and `linux_update://progress` events. This module is the pure half: it maps that state
// to the card's words (js/i18n.js keys) and to the buttons the card offers, so tools/test-linux-update.mjs can pin the
// mapping without a webview. No DOM here, like js/updatebadge.js.
//
// The two packages do not share a flow, and the card must not pretend they do:
//   appimage  download beside the running file, verify sha256+size, replace it, keep `<name>.old`, offer a restart
//   deb       download and verify only; the person installs it with the `sudo apt install ./...` command shown
// The packages themselves are unsigned. The trust line names the signed latest.json (its detached minisign signature is
// checked before any URL, sha256 or size is used), the sha256/size that must match, and the approved hosts (the GitHub
// release asset or a configured mirror). The app never elevates.

/** The package kinds this flow owns; anything else (`unmanaged`) keeps the Windows-style card. */
export const LINUX_KINDS = ['appimage', 'deb'];

/** Whether the Linux card replaces the app's own update card on this install. */
export const linuxVisible = (s) => !!s && LINUX_KINDS.includes(String(s.kind || ''));

/** The card's words for each state; `refused` asks the reason table instead. */
const STATE_KEYS = {
  idle: 'settings.linux_idle',
  checking: 'settings.checking',
  up_to_date: 'settings.youre_on_the_latest_version',
  available: 'settings.linux_available',
  downloading: 'settings.downloading_and_verifying',
  ready: 'settings.linux_appimage_ready',
  downloaded: 'settings.linux_deb_ready',
  error: 'settings.linux_failed',
};

/**
 * The reason a release was refused, worded. Every code the backend can send is here; an unknown one falls back to the
 * plain failure line rather than showing a code.
 */
const REASON_KEYS = {
  no_entry: 'settings.linux_reason_no_entry',
  bad_version: 'settings.linux_reason_bad_version',
  not_https: 'settings.linux_reason_not_https',
  endpoint_https: 'settings.linux_reason_not_https',
  not_release_host: 'settings.linux_reason_not_release_host',
  signature: 'settings.linux_reason_signature',
  stale: 'settings.linux_reason_stale',
  downgrade: 'settings.linux_reason_downgrade',
  bad_file_name: 'settings.linux_reason_bad_file_name',
  unmanaged: 'settings.linux_reason_unmanaged',
  no_repo: 'settings.linux_reason_no_repo',
  unreachable: 'settings.linux_failed',
  download_failed: 'settings.linux_failed',
};

/** The package name as a person reads it. */
const KIND_KEYS = { appimage: 'settings.linux_kind_appimage', deb: 'settings.linux_kind_deb' };

const baseName = (p) => String(p || '').split(/[\\/]/).filter(Boolean).pop() || '';

/**
 * Everything the card draws for one Linux status. `show` decides the buttons: `check` always (unless a download is
 * running), `download` for an announced package, `relaunch` only after an AppImage replacement, `folder` once a file is
 * on disk, `copy` only for the deb command; `integrityKey` is the unsigned-package line both packages share.
 */
export function linuxView(s) {
  if (!linuxVisible(s)) return { visible: false };
  const kind = String(s.kind);
  const state = String(s.state || 'idle');
  const reason = String(s.reason || '');
  const version = String(s.version || '');
  const pct = Math.max(0, Math.min(1, Number(s.pct) || 0));
  // The command belongs to the file that was downloaded: the status also carries it while the .deb is only announced,
  // and showing it then would name a file that is not on disk yet.
  const command = state === 'downloaded' ? String(s.command || '').trim() : '';
  const stateKey = state === 'refused' ? REASON_KEYS[reason] || 'settings.linux_failed' : STATE_KEYS[state] || 'settings.linux_failed';
  const oldName = baseName(s.old);
  return {
    visible: true,
    kind,
    kindKey: KIND_KEYS[kind],
    state,
    stateKey,
    // The words that name a version only get one when the state has one.
    stateParams: { version },
    current: String(s.current || ''),
    version,
    file: String(s.file || ''),
    detail: state === 'error' || state === 'refused' ? String(s.detail || '') : '',
    sha256: String(s.sha256 || ''),
    size: Number(s.size) || 0,
    notes: String(s.notes || ''),
    releaseUrl: String(s.release_url || ''),
    command,
    folder: String(s.folder || ''),
    path: String(s.path || ''),
    oldName,
    pct,
    // The trust line: the package is unsigned, but latest.json is signed by the build's embedded key (or accepted
    // unsigned only during the 0.1.5-0.1.7 migration window, which the words say), and the signed sha256/size must match.
    integrityKey: s.manifest_signed ? 'settings.linux_manifest_signed' : 'settings.linux_unsigned',
    elevationKey: 'settings.linux_no_elevation',
    show: {
      // No second check while one is running or a download is in flight; the backend has its own guard as well.
      check: state !== 'downloading' && state !== 'checking',
      download: state === 'available',
      relaunch: state === 'ready' && kind === 'appimage',
      // The folder button belongs to the downloaded .deb: an AppImage never lands in the downloads folder, and its
      // "ready" state offers the restart instead.
      folder: state === 'downloaded' && !!(s.folder || s.path),
      copy: state === 'downloaded' && !!command,
    },
  };
}

/** The text the copy button puts on the clipboard for a downloaded `.deb`; empty when there is nothing to copy. */
export const linuxCopyText = (s) => (s?.state === 'downloaded' ? String(s.command || '').trim() : '');
