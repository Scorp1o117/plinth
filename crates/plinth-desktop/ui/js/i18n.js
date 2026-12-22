// Language: the catalogs (i18n/zh-CN.json, i18n/en.json), t(key, params) and the number formats.
// The template syntax is the subset of ICU MessageFormat that crates/plinth-core/src/tmpl.rs implements;
// tools/check-i18n.mjs runs the same cases against both.
//
//   t(key, params)    plain text (params are inserted as they are)
//   th(key, params)   HTML: params are escaped unless wrapped in raw(...)
//   ta(key, params)   text escaped for an attribute value
//   lz(key, params)   a lazy string for constants made at import time: it asks the catalog each time it is used
//
// The backend sends { code, params } (see msgText) instead of a sentence.

const FILES = { 'zh-CN': 'i18n/zh-CN.json', en: 'i18n/en.json' };
const CATS = {};
let lang = 'zh-CN';
let setting = 'system';
const listeners = new Set();

export class Raw { constructor(v) { this.v = v; } toString() { return String(this.v); } }
/** Marks a parameter that is already HTML (or a number) so th() does not escape it. */
export const raw = (v) => (v instanceof Raw ? v : new Raw(v));
const val = (v) => (v instanceof Raw ? v.v : v);

export const escHtml = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

/* ---------- template ---------- */
const cache = new Map();
function parseNodes(s, st, inBranch) {
  const nodes = [];
  let text = '';
  while (st.i < s.length) {
    const c = s[st.i];
    if (c === '{') {
      if (text) { nodes.push(text); text = ''; }
      st.i++;
      nodes.push(parseArg(s, st));
    } else if (c === '}') {
      if (inBranch) break;
      throw new Error('unexpected }');
    } else { text += c; st.i++; }
  }
  if (text) nodes.push(text);
  return nodes;
}
function head(s, st, stops) {
  const a = st.i;
  while (st.i < s.length && !stops.includes(s[st.i])) st.i++;
  return s.slice(a, st.i).trim();
}
function parseArg(s, st) {
  const name = head(s, st, [',', '}']);
  if (!/^\w+$/.test(name)) throw new Error('bad parameter name ' + name);
  if (st.i >= s.length) throw new Error('unclosed {');
  if (s[st.i] === '}') { st.i++; return { name, kind: 'plain' }; }
  st.i++;
  const kind = head(s, st, [',', '}']);
  let digits = 0, branches = null;
  if (kind === 'num' || kind === 'size' || kind === 'mem') {
    if (s[st.i] === ',') { st.i++; digits = parseInt(head(s, st, ['}']), 10); }
  } else if (kind === 'list') {
    // no arguments
  } else if (kind === 'plural' || kind === 'select') {
    if (s[st.i] !== ',') throw new Error(kind + ' needs branches');
    st.i++;
    branches = [];
    for (;;) {
      const key = head(s, st, ['{', '}']);
      if (st.i >= s.length) throw new Error('unclosed branch');
      if (s[st.i] === '}') break;
      st.i++;
      const body = parseNodes(s, st, true);
      if (st.i >= s.length) throw new Error('unclosed branch body');
      st.i++;
      branches.push([key, body]);
    }
    if (!branches.some(([k]) => k === 'other')) throw new Error(name + ': needs an other branch');
  } else throw new Error('unknown format ' + kind);
  if (s[st.i] !== '}') throw new Error('unclosed {');
  st.i++;
  return { name, kind, digits, branches };
}
export function parseTemplate(s) {
  let t = cache.get(s);
  if (!t) {
    const st = { i: 0 };
    t = parseNodes(s, st, false);
    if (st.i !== s.length) throw new Error('unbalanced braces');
    cache.set(s, t);
  }
  return t;
}

const asNum = (v) => {
  v = val(v);
  if (typeof v === 'number') return v;
  if (typeof v === 'string' && v.trim() !== '' && !isNaN(+v)) return +v;
  return null;
};
/** 1234567.5 -> "1,234,568". Both languages group with a comma and use a point for decimals. */
export function fmtNum(n, digits = 0, trim = true) {
  const neg = n < 0;
  let [int, frac] = Math.abs(n).toFixed(digits).split('.');
  int = int.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  if (frac !== undefined && trim) frac = frac.replace(/0+$/, '');
  return (neg ? '-' : '') + int + (frac ? '.' + frac : '');
}
/** Bytes as "7.8 GB" or "524 MB". binary=false is decimal (what the Hub shows for files), true is GiB (what Windows shows). */
export function fmtBytes(bytes, binary = false) {
  const gb = binary ? 1073741824 : 1e9, mb = binary ? 1048576 : 1e6;
  if (bytes < gb) return `${fmtNum(Math.round(bytes / mb), 0)} MB`;
  const g = bytes / gb;
  return `${fmtNum(g, g >= 100 ? 0 : g >= 10 ? 1 : 2, false)} GB`;
}
const plainStr = (v) => {
  v = val(v);
  if (v === undefined || v === null) return '';
  if (typeof v === 'number') return Number.isInteger(v) ? String(v) : fmtNum(v, 2, true);
  return String(v);
};
const selectKey = (v) => {
  v = val(v);
  if (v === undefined || v === null || v === '') return 'none';
  return String(v);
};

function renderNodes(nodes, p, ctx, hash, html) {
  let out = '';
  for (const n of nodes) {
    if (typeof n === 'string') { out += hash === null ? n : n.replace(/#/g, hash); continue; }
    const v = p[n.name];
    switch (n.kind) {
      case 'plain': {
        const s = plainStr(v);
        out += html && !(v instanceof Raw) ? escHtml(s) : s;
        break;
      }
      case 'num': { const x = asNum(v); out += x === null ? '' : fmtNum(x, n.digits, true); break; }
      case 'size': { const x = asNum(v); out += x === null ? '' : fmtBytes(x, false); break; }
      case 'mem': { const x = asNum(v); out += x === null ? '' : fmtBytes(x, true); break; }
      case 'list': {
        const a = val(v);
        out += Array.isArray(a) ? a.map((x) => (html ? escHtml(plainStr(x)) : plainStr(x))).join((CATS[ctx.english ? 'en' : 'zh-CN'] || {})['sep.list'] ?? ', ') : plainStr(a);
        break;
      }
      case 'select': {
        const k = selectKey(v);
        const b = n.branches.find(([bk]) => bk === k) || n.branches.find(([bk]) => bk === 'other');
        if (b) out += renderNodes(b[1], p, ctx, hash, html);
        break;
      }
      case 'plural': {
        const x = asNum(v) ?? 0;
        const exact = n.branches.find(([bk]) => bk[0] === '=' && Number(bk.slice(1)) === x);
        const cat = ctx.english && x === 1 ? 'one' : 'other';
        const b = exact || n.branches.find(([bk]) => bk === cat) || n.branches.find(([bk]) => bk === 'other');
        if (b) out += renderNodes(b[1], p, ctx, fmtNum(x, 0, true), html);
        break;
      }
    }
  }
  return out;
}

/** Renders a template string with params for a language. */
export function render(tpl, params = {}, opts = {}) {
  let nodes;
  try { nodes = parseTemplate(tpl); } catch { return tpl; }
  return renderNodes(nodes, params, { english: opts.english ?? lang.startsWith('en') }, null, !!opts.html);
}

/* ---------- catalogs ---------- */
export async function loadCatalogs(base = '') {
  await Promise.all(Object.entries(FILES).map(async ([l, f]) => {
    const r = await fetch(base + f);
    if (!r.ok) throw new Error(`cannot load ${f}`);
    CATS[l] = await r.json();
  }));
}
/** For the checks and the tests: sets the catalogs without fetch. */
export function setCatalogs(c) { Object.assign(CATS, c); }
export const catalog = (l = lang) => CATS[l] || {};
export const hasKey = (key, l = lang) => key in catalog(l);

function lookup(key) {
  const c = CATS[lang];
  if (c && key in c) return [c[key], lang];
  const f = CATS.en;
  if (f && key in f) return [f[key], 'en'];
  return [null, lang];
}
function fmt(key, params, html) {
  const p = params || {};
  // A conflict without both parties must not render empty {alias}/{other} slots; keep the
  // rewrite local to this message so selectKey and every other catalog keep their semantics.
  const missing = (v) => v === undefined || v === null || v === '';
  if (key === 'msg.instance_alias_conflict' && (missing(p.alias) || missing(p.other))) {
    const [fallback, l] = lookup('msg.instance_alias_conflict.incomplete');
    if (fallback !== null) return render(fallback, p, { english: l.startsWith('en'), html });
  }
  const [tpl, l] = lookup(key);
  if (tpl === null) return key;
  return render(tpl, p, { english: l.startsWith('en'), html });
}
export const t = (key, params) => fmt(key, params, false);
export const th = (key, params) => fmt(key, params, true);
export const ta = (key, params) => escHtml(fmt(key, params, false));

/** A string made at import time that follows the language: `${x}`, String(x), x + '' and JSON.stringify(x) all ask the catalog. */
export class Lz {
  constructor(key, params) { this.key = key; this.params = params; }
  toString() { return t(this.key, this.params); }
  valueOf() { return this.toString(); }
  toJSON() { return this.toString(); }
  [Symbol.toPrimitive]() { return this.toString(); }
}
export const lz = (key, params) => new Lz(key, params);

/* ---------- messages from the backend ---------- */
/**
 * { code, params } from the backend. A `Text` code has `msg.<code>`; a what-and-why code has `.what` and `.why`,
 * joined the way the language writes two sentences.
 */
export function msgText(m) {
  if (m == null) return '';
  if (typeof m === 'string') return m; // plain text (engine details stay English)
  const { code, params } = m;
  const one = `msg.${code}`;
  if (lookup(one)[0] !== null) return t(one, params);
  const what = lookup(`${one}.what`)[0] !== null ? t(`${one}.what`, params) : '';
  const why = lookup(`${one}.why`)[0] !== null ? t(`${one}.why`, params) : '';
  if (!what && !why) return code || '';
  if (!why) return what;
  return what.replace(/[。.]$/, '') + t('sep.sentence') + why;
}
/** The two parts of a what-and-why message, for a block with a title and a second line. */
export function msgParts(m) {
  if (m == null) return { what: '', why: '' };
  if (typeof m === 'string') return { what: m, why: '' };
  const one = `msg.${m.code}`;
  if (lookup(one)[0] !== null) return { what: t(one, m.params), why: '' };
  return { what: t(`${one}.what`, m.params), why: lookup(`${one}.why`)[0] !== null ? t(`${one}.why`, m.params) : '' };
}
/** A Coded value, or the JSON string a failed command carries (see api.js), or an Error made from it. */
export function parseCoded(x) {
  if (x && typeof x === 'object' && typeof x.code === 'string') return x;
  if (typeof x === 'string' && x[0] === '{') { try { const o = JSON.parse(x); if (o && typeof o.code === 'string') return o; } catch { /* plain text */ } }
  return null;
}

/* ---------- language ---------- */
export const getLang = () => lang;
export const isEn = () => lang.startsWith('en');
export const getSetting = () => setting;
export const onLang = (fn) => { listeners.add(fn); return () => listeners.delete(fn); };

const fromNavigator = () => ((navigator.languages?.[0] || navigator.language || 'en').toLowerCase().startsWith('zh') ? 'zh-CN' : 'en');
/** `effective` is what the backend resolved (the Windows UI language for "system"). */
export function resolve(settingValue, effective) {
  setting = settingValue || 'system';
  if (effective === 'zh-CN' || effective === 'en') lang = effective;
  else if (setting === 'zh-CN' || setting === 'en') lang = setting;
  else lang = fromNavigator();
  if (typeof document !== 'undefined') document.documentElement.lang = lang === 'en' ? 'en' : 'zh-CN';
  return lang;
}
export function setLanguage(l) {
  lang = l;
  if (typeof document !== 'undefined') document.documentElement.lang = lang === 'en' ? 'en' : 'zh-CN';
  for (const fn of listeners) fn(lang);
}

/** Fills the static parts of index.html: data-i18n (text), data-i18n-html, data-i18n-title, data-i18n-aria-label, data-i18n-placeholder. */
export function applyStatic(root = document) {
  root.querySelectorAll('[data-i18n]').forEach((e) => { e.textContent = t(e.dataset.i18n); });
  root.querySelectorAll('[data-i18n-html]').forEach((e) => { e.innerHTML = th(e.dataset.i18nHtml); });
  for (const a of ['title', 'aria-label', 'placeholder']) {
    root.querySelectorAll(`[data-i18n-${a}]`).forEach((e) => { e.setAttribute(a, t(e.getAttribute(`data-i18n-${a}`))); });
  }
}

/* ---------- formats ---------- */
export const locale = () => (isEn() ? 'en-US' : 'zh-CN');
export const fmtTime = (ms) => new Date(ms).toLocaleTimeString(locale(), { hourCycle: 'h23' });
export const fmtDateTime = (ms) => new Date(ms).toLocaleString(locale(), { hourCycle: 'h23' });
