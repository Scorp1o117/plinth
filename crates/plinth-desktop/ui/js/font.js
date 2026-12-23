// One optional, locally installed interface font family name. The value is always a single quoted CSS family
// followed by the bundled Resource Han Rounded / system fallback, so missing glyphs fall back without touching
// monospace or loading a font file. Stored values and drafts are validated here, never parsed as CSS lists or URLs.
export const MAX_FONT_NAME_LENGTH = 200;
export const DEFAULT_TEXT_STACK = '"Resource Han Rounded", "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", system-ui, sans-serif';
export const DEFAULT_DISPLAY_STACK = '"Resource Han Rounded", "Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI", system-ui, sans-serif';

function hasLoneSurrogate(value) {
  for (let i = 0; i < value.length; i++) {
    const c = value.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff) {
      const next = value.charCodeAt(i + 1);
      if (!(next >= 0xdc00 && next <= 0xdfff)) return true;
      i++;
    } else if (c >= 0xdc00 && c <= 0xdfff) {
      return true;
    }
  }
  return false;
}

/** Validates one raw family-name value. Invalid stored values collapse to empty (the default). */
export function fontInputState(raw) {
  if (typeof raw !== 'string') return { value: '', error: null };
  if (/[\u0000-\u001F\u007F-\u009F\u2028\u2029]/.test(raw)) return { value: '', error: 'control' };
  const value = raw.trim();
  if (!value) return { value: '', error: null };
  if (value.length > MAX_FONT_NAME_LENGTH) return { value: '', error: 'length' };
  if (hasLoneSurrogate(value)) return { value: '', error: 'encoding' };
  return { value, error: null };
}

/** The value stored/applied for a setting, or empty for the bundled default. */
export function normalizeUiFont(raw) {
  return fontInputState(raw).value;
}

/** Quotes one family name as a CSS string; it can never become a second family or a CSS function. */
export function cssFontFamily(value) {
  const safe = String(value)
    .replace(/[\\"]/g, '\\$&')
    .replace(/[\u0000-\u001F\u007F-\u009F\u2028\u2029]/g, (c) => `\\${c.charCodeAt(0).toString(16)} `);
  return `"${safe}"`;
}

/** Full stacks for the CSS custom properties; invalid/empty values return the unchanged default stacks. */
export function composeFontStacks(raw) {
  const { value } = fontInputState(raw);
  if (!value) return { value: '', text: DEFAULT_TEXT_STACK, display: DEFAULT_DISPLAY_STACK };
  const family = cssFontFamily(value);
  return { value, text: `${family}, ${DEFAULT_TEXT_STACK}`, display: `${family}, ${DEFAULT_DISPLAY_STACK}` };
}

export function previewFontFamily(raw) {
  return composeFontStacks(raw).text;
}

/** Applies the saved value (or removes the override) on the document root; looks monospace/theme tokens untouched. */
export function applyUiFont(raw, root = globalThis.document?.documentElement) {
  const style = root?.style;
  if (!style) return '';
  const { value, text, display } = composeFontStacks(raw);
  if (!value) {
    if (typeof style.removeProperty === 'function') {
      style.removeProperty('--font-text');
      style.removeProperty('--font-display');
    } else if (typeof style.setProperty === 'function') {
      style.setProperty('--font-text', '');
      style.setProperty('--font-display', '');
    }
    return '';
  }
  style.setProperty('--font-text', text);
  style.setProperty('--font-display', display);
  return value;
}
