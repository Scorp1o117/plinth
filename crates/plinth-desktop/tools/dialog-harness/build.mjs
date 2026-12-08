// Builds the throwaway page the dialog check renders: the real dialogs out of ui/index.html, the real ui/vendor/mockup.css
// and ui/css/desktop.css, and a body of the size a real "continue download" confirm carries. No webview, no build, no app.
//   node tools/dialog-harness/build.mjs                 (HARNESS_DIR overrides where the page and shots go)
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const UI = path.join(here, '..', '..', 'ui');
export const OUT = process.env.HARNESS_DIR || path.join(os.tmpdir(), 'plinth-dialog-harness');

const html = readFileSync(path.join(UI, 'index.html'), 'utf8');
// the dialog markup, verbatim from index.html (the first <dialog> through the last one)
const from = html.indexOf('<dialog');
const to = html.lastIndexOf('</dialog>') + '</dialog>'.length;
const dialogs = html.slice(from, to);
// the shell above it (rail, topbar, main), so the dialog is painted over a real page and not over a blank one
const shell = html.slice(html.indexOf('<body>') + '<body>'.length, from);

export const HARNESS = path.join(OUT, 'harness.html');

const page = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>Plinth dialog harness</title>
<base href="file:///${UI.replace(/\\/g, '/')}/">
<link rel="stylesheet" href="vendor/tokens.css">
<link rel="stylesheet" href="css/fonts.css">
<link rel="stylesheet" href="vendor/mockup.css">
<link rel="stylesheet" href="css/desktop.css">
<style>/* harness only: the shell the real app draws, so the dialog is over something. No effect on the dialog. */
.rail-item { display: block; padding: 8px 16px; }</style>
</head>
<body>
${shell}
${dialogs}
<script>
${readFileSync(path.join(here, 'content.js'), 'utf8')}
</script>
<script>
// what the checker reads; measure.mjs decides what passes
window.__measure = (id) => {
  const d = document.getElementById(id);
  const r = d.getBoundingClientRect();
  const inView = (x) => x.left >= -1 && x.top >= -1 && x.right <= innerWidth + 1 && x.bottom <= innerHeight + 1;
  const h2 = d.querySelector('h2');
  const h2r = h2 ? h2.getBoundingClientRect() : null;
  return {
    id,
    viewport: { w: innerWidth, h: innerHeight, dpr: devicePixelRatio },
    dialog: { top: r.top, bottom: r.bottom, left: r.left, right: r.right, w: r.width, h: r.height },
    inViewport: inView(r),
    scrollTop: d.scrollTop, clientH: d.clientHeight, scrollH: d.scrollHeight,
    clientW: d.clientWidth, scrollW: d.scrollWidth,
    canScroll: d.scrollHeight > d.clientHeight + 1,
    title: h2r ? { top: h2r.top, bottom: h2r.bottom } : null,
    titleInView: !!h2r && h2r.top >= r.top - 1 && h2r.bottom <= Math.min(r.bottom, innerHeight) + 1,
    // the footer buttons: inside the window AND inside the part of the dialog the window shows
    buttons: [...d.querySelectorAll('.foot button, .foot a')].map((b) => {
      const br = b.getBoundingClientRect();
      return {
        text: b.textContent.trim(), top: br.top, bottom: br.bottom, left: br.left, right: br.right,
        inViewport: inView(br) && br.top >= r.top - 1 && br.bottom <= Math.min(r.bottom, innerHeight) + 1 && br.left >= r.left - 1 && br.right <= Math.min(r.right, innerWidth) + 1,
      };
    }),
    widest: (() => {
      let worst = null;
      for (const n of d.querySelectorAll('*')) {
        const nr = n.getBoundingClientRect();
        if (nr.width > (worst ? worst.w : 0)) worst = { sel: n.tagName.toLowerCase() + (typeof n.className === 'string' && n.className.trim() ? '.' + n.className.trim().split(/\\s+/).join('.') : ''), w: nr.width };
      }
      return worst;
    })(),
  };
};
window.__scrollToBottom = (id) => { const d = document.getElementById(id); d.scrollTop = d.scrollHeight; return d.scrollTop; };
window.__settle = async () => { await Promise.all(document.getAnimations().map((a) => a.finished.catch(() => {}))); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); };
</script>
</body>
</html>`;

mkdirSync(OUT, { recursive: true });
writeFileSync(HARNESS, page);
console.log(`wrote ${HARNESS} (${dialogs.length} bytes of dialog markup from ui/index.html)`);
