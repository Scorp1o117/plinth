// Input method (IME) safety for every field that commits as it is typed (issue #104 item 1).
//
// The glossary search on 帮助与反馈 redraws its list from every `input` event, and a Chinese input method
// sends `input` for each half-typed pinyin syllable ("z", "zh", "zho", …) inside a composition. Rendering
// then replaced the field and the composition was lost: the letters landed as text and no Chinese could be
// typed. The rule is one sentence — nothing is committed while a composition is open — and this module keeps
// it in one place, so the shell's fan-out and every check on a keystroke agree.
//
// Two browser orders exist, and both are handled:
//   Chrome/Edge: compositionstart … input(isComposing) … compositionend → input(the final text)
//   Safari:      compositionstart … input(isComposing) … input(the final text) → compositionend
// So `compositionend` commits the field's final value itself, and the `input` that repeats the same text is
// ignored: the value is committed once, never twice.

// Fields whose composition is open right now (`compositionstart` seen, `compositionend` not yet).
const open = new WeakSet();
// The field whose composition just ended, with the text that was committed: the browser's own `input` for that
// same text is not a second commit.
let justEnded = null;

/** The element of an event, when it is one (a composition on a document-level listener names its target). */
const targetOf = (e) => (e && e.target) || null;

/** True while `el` (or the event's own target) is inside a composition, judged by this module's own record and by
 *  the event's `isComposing` flag (a synthetic event may carry neither: then `keyCode` 229 is the old signal). */
export function composing(e, el = targetOf(e)) {
  const t = el || targetOf(e);
  if (t && open.has(t)) return true;
  return Boolean(e && (e.isComposing === true || e.keyCode === 229));
}

/** Records that a composition started in `el`. */
export function imeStart(el) {
  if (el) open.add(el);
  justEnded = null;
}

/** Records that the composition in `el` ended, and returns the field whose value is now final (or null). */
export function imeEnd(el) {
  if (!el) return null;
  open.delete(el);
  const value = typeof el.value === 'string' ? el.value : '';
  justEnded = { el, value };
  return el;
}

/** True when this `input` event only repeats what `imeEnd` already committed, so the commit is not run twice. */
export function repeatsCompositionEnd(e) {
  if (!justEnded) return false;
  const el = targetOf(e);
  const value = el && typeof el.value === 'string' ? el.value : '';
  if (el !== justEnded.el || value !== justEnded.value) {
    justEnded = null;
    return false;
  }
  justEnded = null;
  return true;
}

/** True when a keystroke must not run the field's action: Enter choosing an IME candidate also reports Enter. */
export function imeKeystroke(e) {
  return composing(e);
}

/** Attaches the rule to a document (or any event target): `dispatch(e)` is the page's own fan-out — every screen's
 *  `onInput` — and it runs for a plain `input` and once for `compositionend`, never for the text inside a
 *  composition. */
export function watchInput(target, dispatch) {
  target.addEventListener('compositionstart', (e) => imeStart(e.target), true);
  target.addEventListener('compositionend', (e) => { if (imeEnd(e.target)) dispatch(e); }, true);
  target.addEventListener('input', (e) => { if (composing(e) || repeatsCompositionEnd(e)) return; dispatch(e); });
}
