// Chinese lives in index.html. English for the same elements is the table in app.js.
// Text that changes while the page runs is given in both languages through say().
const root = document.documentElement;
const live = new Map();
const listeners = [];
const zh = new Map();

export const isEn = () => root.dataset.lang === 'en';
export const pick = (cn, en) => (isEn() ? en : cn);
export const onLang = fn => listeners.push(fn);

export function say(el, cn, en) {
  live.set(el, [cn, en]);
  el.textContent = pick(cn, en);
}

// data-t="key" replaces the content, data-ta="attribute:key" replaces an attribute.
export function applyLang(table) {
  root.lang = isEn() ? 'en' : 'zh-CN';
  document.querySelectorAll('[data-t]').forEach(el => {
    if (!zh.has(el)) zh.set(el, el.innerHTML);
    el.innerHTML = isEn() ? table[el.dataset.t] : zh.get(el);
  });
  document.querySelectorAll('[data-ta]').forEach(el => {
    const [name, key] = el.dataset.ta.split(':');
    if (!zh.has(el.dataset)) zh.set(el.dataset, el.getAttribute(name));
    el.setAttribute(name, isEn() ? table[key] : zh.get(el.dataset));
  });
  live.forEach(([cn, en], el) => { el.textContent = pick(cn, en); });
  listeners.forEach(fn => fn());
}
