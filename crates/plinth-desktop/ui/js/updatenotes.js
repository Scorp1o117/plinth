// What the Updates card says about a new version: the notes the manifest carries and the page of the release.
//
// Older manifests carry only a placeholder: "Plinth <version>" (or "Plinth <version>: first release." for 0.1.0). It names
// the version the card already shows, so it is not shown as an introduction; the card still links to the release page.
// Kept separate from the DOM so the rules can be tested without a webview (tools/test-update-card.mjs).

/** The notes as plain text, with the line endings of every platform turned into one. */
function clean(text) {
  return String(text ?? '').replace(/\r\n?/g, '\n').trim();
}

/** The placeholder texts an older manifest may carry instead of release notes. */
export function notesIsPlaceholder(notes, version) {
  const text = clean(notes);
  const v = clean(version);
  return !text || text === `Plinth ${v}` || text === `Plinth ${v}: first release.`;
}

/** The notes to show: the ones that came with the check, else the ones kept with the downloaded package. */
export function shownNotes(update) {
  const u = update || {};
  const own = clean(u.notes);
  if (!notesIsPlaceholder(own, u.version)) return own;
  const pending = u.pending || null;
  const kept = clean(pending?.notes);
  return notesIsPlaceholder(kept, pending?.version || u.version) ? '' : kept;
}

/** The notes split into lines, without leading or repeated blank lines; a blank line stays a paragraph break. */
export function notesLines(text) {
  const lines = [];
  for (const raw of clean(text).split('\n')) {
    const line = raw.replace(/\s+$/, '');
    if (!line.trim() && (!lines.length || !lines[lines.length - 1].trim())) continue;
    lines.push(line);
  }
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  return lines;
}

/**
 * What the card shows: the first `max` lines, or all of them once the user expands it, and whether a toggle is needed.
 * A blank line counts, so a short note never looks cut off.
 */
export function notesView(update, open = false, max = 8) {
  const text = shownNotes(update);
  if (!text) return { text: '', total: 0, hidden: 0, open: false };
  const lines = notesLines(text);
  const cut = open ? lines.length : Math.min(lines.length, max);
  return { text: lines.slice(0, cut).join('\n'), total: lines.length, hidden: lines.length - cut, open: !!open };
}

/** Where the full release notes of the shown version are, from the status or from the kept package. */
export function releaseUrl(update) {
  const u = update || {};
  for (const c of [clean(u.release_url), clean(u.pending?.release_url)]) if (/^https:\/\//.test(c)) return c;
  return '';
}
