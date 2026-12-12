// The row audit used by shoot-layout.mjs and shoot-monitor-layout.mjs. It runs inside the page (page.evaluate).
// Rows of siblings inside a grid / flex container whose boxes start at the same y but end at different y.
export const AUDIT = () => {
  const vis = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && e.getClientRects().length; };
  const name = (e) => `${e.tagName.toLowerCase()}${e.id ? '#' + e.id : ''}${[...e.classList].slice(0, 3).map((c) => '.' + c).join('')}`;
  const path = (e) => { const p = []; for (let x = e; x && x !== document.body && p.length < 3; x = x.parentElement) p.unshift(name(x)); return p.join(' > '); };
  const res = [];
  const root = document.querySelector('dialog[open]') || document.querySelector('[data-view]:not([hidden])');
  for (const c of root.querySelectorAll('*')) {
    const d = getComputedStyle(c).display;
    if (!/grid|flex/.test(d) || !vis(c)) continue;
    const kids = [...c.children].filter((k) => vis(k) && getComputedStyle(k).position !== 'absolute');
    if (kids.length < 2) continue;
    if (d.includes('flex') && getComputedStyle(c).flexDirection.startsWith('column')) continue;
    const rows = new Map();
    for (const k of kids) { const r = k.getBoundingClientRect(); const key = Math.round(r.top / 4); (rows.get(key) || rows.set(key, []).get(key)).push([k, r]); }
    for (const g of rows.values()) {
      if (g.length < 2) continue;
      const cardish = g.filter(([k]) => /(^|\s)(card|panel|mcard|hw|guide|stat|slab|mon-card|row|stack)(\s|$)/.test(k.className) || k.tagName === 'SECTION');
      if (cardish.length < 2) continue;
      // an aside that sticks to the top while the list beside it scrolls (models) is not a ragged bottom
      if (cardish.some(([k]) => getComputedStyle(k).position === 'sticky')) continue;
      // a column of stacked cards ends where its last card ends, not where the stretched column ends
      const bottoms = cardish.map(([k, r]) => Math.round(/(^|\s)stack(\s|$)/.test(k.className) && k.lastElementChild ? k.lastElementChild.getBoundingClientRect().bottom : r.bottom));
      if (Math.max(...bottoms) - Math.min(...bottoms) > 1) res.push(`${path(c)}: ${cardish.map(([k, r]) => `${name(k)}=${Math.round(r.height)}`).join(' | ')}`);
    }
  }
  return res;
};

// Labels that must stay on one line (rail entries, buttons, badges, chips, tabs, step pills) and must not be cut off or stick out of the window.
// Runs inside the page. Meant for the English pass: longer words than the Chinese ones.
export const FIT = () => {
  const res = [];
  const root = document.querySelector('dialog[open]') || document.querySelector('[data-view]:not([hidden])');
  const scope = [...(root ? root.querySelectorAll('.btn, .badge, .chip, .tab, .stage, .seg label, .status-pill, .t-eyebrow') : []), ...document.querySelectorAll('.rail-item, .top-actions .chip, .status-pill')];
  const name = (e) => `${e.tagName.toLowerCase()}${e.id ? '#' + e.id : ''}${[...e.classList].slice(0, 3).map((c) => '.' + c).join('')}`;
  for (const e of new Set(scope)) {
    const r = e.getBoundingClientRect();
    if (r.width === 0 || r.height === 0 || e.closest('[hidden]')) continue;
    const cs = getComputedStyle(e);
    const text = e.textContent.trim().replace(/\s+/g, ' ').slice(0, 48);
    if (e.scrollWidth > e.clientWidth + 1 && cs.overflow !== 'visible') { res.push(`cut off: ${name(e)} "${text}"`); continue; }
    if (r.right > innerWidth + 1) { res.push(`outside the window: ${name(e)} "${text}"`); continue; }
    // text only: the centres of the text boxes tell the lines apart (an icon beside the text does not count)
    const mids = [];
    const walker = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      if (!n.textContent.trim()) continue;
      const range = document.createRange(); range.selectNodeContents(n);
      for (const q of range.getClientRects()) if (q.width > 1 && q.height > 4) mids.push([(q.top + q.bottom) / 2, q.height]);
    }
    const lines = mids.length ? mids.filter(([m, h]) => Math.abs(m - mids[0][0]) > h * 0.7).length : 0;
    if (lines && !e.classList.contains('t-eyebrow')) res.push(`wraps to more than one line: ${name(e)} "${text}"`);
  }
  // A missing spacing token invalidates the entire padding shorthand. Measure the
  // actual text against the rounded surface, including the second line of each metric.
  for (const cell of root?.querySelectorAll('.download-metrics > span') || []) {
    const box = cell.getBoundingClientRect();
    if (!box.width || !box.height) continue;
    for (const label of cell.children) {
      const range = document.createRange();
      range.selectNodeContents(label);
      for (const r of range.getClientRects()) {
        if (r.width && (r.left - box.left < 10 || box.right - r.right < 10 ||
          r.top - box.top < 4 || box.bottom - r.bottom < 4)) {
          res.push(`download metric touches rounded edge: ${label.textContent}`);
        }
      }
    }
  }
  for (const group of root?.querySelectorAll('.row-badges') || []) {
    if (group.clientWidth && !(parseFloat(getComputedStyle(group).columnGap) > 0)) res.push('model badges have no gap');
  }
  return res;
};
