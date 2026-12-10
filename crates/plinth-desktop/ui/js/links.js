// The clipboard text of a set of download links (issue #80): one URL per line, in the order the backend
// built them (the model file first, its companions after it). Blank lines, non-strings and repeated URLs are
// dropped, so a paste into a browser or a download tool is a plain list of addresses and nothing else.
// No DOM and no imports: tools/test-download-links.mjs imports this module as a data URL and checks the text.

/** The URLs of `links` as one clipboard string, or '' when there is nothing to copy. */
export function linksText(links) {
  const seen = new Set();
  const lines = [];
  for (const link of Array.isArray(links) ? links : []) {
    if (typeof link !== 'string') continue;
    const url = link.trim();
    if (!url || seen.has(url)) continue;
    seen.add(url);
    lines.push(url);
  }
  return lines.join('\n');
}
