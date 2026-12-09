// The extra launch arguments (issue #74), as typed text. The Parameters screen shows one field: a person types
// engine flags there, and this module is the one place that decides how the text becomes argv elements, so the field,
// the saved preset/profile and the command preview all mean the same list.
//
// The rules mirror the backend's (crates/plinth-engines/src/types.rs, `extra_args`), which is the authority that
// refuses a start: whitespace separates, single or double quotes group one element (contents verbatim), a backslash
// before a quote or a backslash escapes it (so a Windows path can be typed either way), an unterminated quote is an
// error naming the problem, at most 64 arguments of at most 512 characters, no empty element. Which flags an engine
// takes is the backend's call again at the start; the screen checks the same words here so the refusal is said where
// the text was typed (and the backend refuses the same list whole, so nothing is silently dropped either way).
// Tests: tools/test-extra-args.mjs.
export const EXTRA_MAX = 64;
export const EXTRA_MAX_CHARS = 512;
// Shell metacharacters that would chain or redirect a copied command line or .bat. The launch itself never runs a
// shell (argv through Command), but the preview text is copied by hand, so these are refused everywhere they appear.
const SHELL = /[&|<>^%\n\r]/;

/**
 * `text` as argv elements. Returns `{ args }` on success or `{ error }` with the sentence to show (a plain message;
 * the caller words it for its surface). An empty field is an empty list.
 */
export function parseExtraArgs(text) {
  const src = String(text ?? '');
  const out = [];
  let cur = '';
  let started = false;
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (/\s/.test(c)) {
      if (started) { out.push(cur); cur = ''; started = false; }
      i += 1;
      continue;
    }
    if (c === '\\' && (src[i + 1] === '"' || src[i + 1] === "'" || src[i + 1] === '\\')) {
      cur += src[i + 1];
      started = true;
      i += 2;
      continue;
    }
    if (c === '"' || c === "'") {
      started = true;
      const quote = c;
      i += 1;
      let closed = false;
      while (i < src.length) {
        const d = src[i];
        if (d === quote) { closed = true; i += 1; break; }
        if (quote === '"' && d === '\\' && (src[i + 1] === '"' || src[i + 1] === '\\')) { cur += src[i + 1]; i += 2; continue; }
        cur += d;
        i += 1;
      }
      if (!closed) return { error: 'extra.unterminated_quote' };
      continue;
    }
    cur += c;
    started = true;
    i += 1;
  }
  if (started) out.push(cur);
  if (out.length > EXTRA_MAX) return { error: 'extra.too_many', n: out.length };
  for (const a of out) {
    if ([...a].length > EXTRA_MAX_CHARS) return { error: 'extra.too_long', arg: a };
    if (a === '') return { error: 'extra.empty' };
    // eslint-disable-next-line no-control-regex -- a control character can never be one argv element
    if (/[\u0000-\u001f\u007f]/.test(a)) return { error: 'extra.control', arg: a };
    const bad = a.match(SHELL);
    if (bad) return { error: 'extra.shell', arg: a, ch: bad[0] };
  }
  return { args: out };
}

/** The typed text for a saved list (the field shows what was saved, one element a word apart, quoted when it must be). */
export function formatExtraArgs(args) {
  return (args || []).map((a) => (/[\s"]/.test(a) ? `"${String(a).replace(/["\\]/g, (m) => `\\${m}`)}"` : a)).join(' ');
}
