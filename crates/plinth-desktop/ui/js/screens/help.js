// Help: replay the tutorial, the glossary, the FAQ.
import { $, $$, esc, ico, tabBar } from '../util.js';
import { topics } from '../tutorial.js';
import { TERMS, faq } from '../glossary.js';
import { S } from '../store.js';
import { t, th, ta } from '../i18n.js';

const el = () => $('[data-view=help]');
const H = { q: '', open: new Set() };

const match = (x) => { const q = H.q.toLowerCase(); return !q || [x.name, x.short, x.long, x.id].some((s) => s.toLowerCase().includes(q)); };

// The guide's progress lives in the settings, so it can change while this page is on screen: "Later", a reset from
// the backend, or a save that lands after the page was drawn. Only this one button depends on it.
const resumeWanted = () => { const o = S.settings.onboarding; return !o?.done && !!(o?.skipped || o?.step || o?.guide); };
const resumeBtn = () => `<button class="btn btn-primary" data-action="resume-onboarding">${t('guide.resume')}</button>`;

export function render() {
  const terms = TERMS.filter(match);
  el().innerHTML = `
  <div class="page-head support-head">
    <div><h1 class="t-display" id="h-help" tabindex="-1">${t('common.help')}</h1>
      <p class="t-meta">${t('help.every_term_you_dont_know')}</p>
    </div>
  </div>
  ${tabBar('help')}
  <div class="help-layout">
  <section class="card help-tour" aria-labelledby="h-tour">
    <div class="hl-row"><span class="thumb th-sage">${ico('start')}</span><div class="grow"><h2 class="t-card" id="h-tour">${t('help.tutorial')}</h2><p class="t-meta">${t('guide.intro')}</p></div>
      <span data-role="help-resume" data-on="${resumeWanted() ? '1' : ''}">${resumeWanted() ? resumeBtn() : ''}</span>
      <button class="btn btn-outline" data-action="open-onboarding">${t('help.replay_the_tutorial')}</button>
    </div>
    <div class="guide-topics">${Object.entries(topics).map(([id, icon]) => `<button class="btn btn-ghost sm" data-action="guide-topic" data-topic="${id}">${ico(icon, true)}${t('guide.topic.' + id)}</button>`).join('')}</div>
  </section>
  <section class="card help-byok" id="help-byok" aria-labelledby="h-byok-help">
    <header><h2 class="t-card" id="h-byok-help">${t('help.byok.title')}</h2></header>
    <p class="t-meta">${esc(t('help.byok.intro'))}</p>
    <ol class="onb-list num">${[1, 2, 3, 4, 5, 6].map((n) => `<li><span>${esc(t('help.byok.step' + n))}</span></li>`).join('')}</ol>
    <h3 class="t-card">${esc(t('help.byok.round_title'))}</h3>
    <ol class="onb-list num">${[1, 2, 3].map((n) => `<li><span>${esc(t('help.byok.round' + n))}</span></li>`).join('')}</ol>
  </section>
  <section class="card" aria-labelledby="h-gl">
    <header><h2 class="t-card" id="h-gl">${t('help.glossary')}</h2><div class="input-row help-search"><span class="si">${ico('search')}</span><input class="input" id="help-q" type="search" placeholder="${ta('help.search_for_example_vram')}" value="${esc(H.q)}" aria-label="${ta('help.search_terms')}" autocomplete="off"></div></header>
    ${terms.length ? `<div class="acc-list">${terms.map((t) => `<div class="acc" id="term-${t.id}"><button class="acc-head" aria-expanded="${H.open.has(t.id)}" aria-controls="tb-${t.id}" data-action="help-toggle" data-id="${t.id}"><span><b>${esc(t.name)}</b> <span class="t-meta">${esc(t.short)}</span></span>${ico('chevron-down')}</button><div class="acc-body${H.open.has(t.id) ? ' open' : ''}" id="tb-${t.id}"><div><div class="in"><p class="t-meta">${esc(t.long)}</p></div></div></div></div>`).join('')}</div>` : `<p class="t-meta">${th('help.nothing_found_for_try_another', { q: H.q })}</p>`}
  </section>
  <section class="card" aria-labelledby="h-faq">
    <header><h2 class="t-card" id="h-faq">${t('help.faq')}</h2></header>
    <div class="acc-list">${faq().map(([q, a], i) => `<div class="acc"><button class="acc-head" aria-expanded="${H.open.has('f' + i)}" aria-controls="fq-${i}" data-action="help-toggle" data-id="f${i}"><span><b>${esc(q)}</b></span>${ico('chevron-down')}</button><div class="acc-body${H.open.has('f' + i) ? ' open' : ''}" id="fq-${i}"><div><div class="in"><p class="t-meta">${esc(a)}</p></div></div></div></div>`).join('')}</div>
  </section></div>`;
}

export const actions = {
  'help-toggle'(b) {
    const id = b.dataset.id, open = !H.open.has(id);
    if (open) H.open.add(id); else H.open.delete(id);
    b.setAttribute('aria-expanded', String(open));
    b.nextElementSibling.classList.toggle('open', open);
  },
};
/** The guide can move under this page, so the resume button is refreshed on store events (main.js no longer repaints a
 *  screen that has no `update`). Only that slot is touched: the search field, the open rows and the scroll stay. */
export function update() {
  const slot = el()?.querySelector('[data-role=help-resume]');
  if (!slot) return;
  const on = resumeWanted() ? '1' : '';
  if (slot.dataset.on === on) return; // nothing changed: leave the button, and the focus on it, alone
  const had = !!document.activeElement && slot.contains(document.activeElement);
  slot.dataset.on = on;
  slot.innerHTML = on ? resumeBtn() : '';
  if (had && !on) el().querySelector('[data-action=open-onboarding]')?.focus({ preventScroll: true });
}

export function onInput(e) { if (e.target.id === 'help-q') { H.q = e.target.value.trim(); const pos = e.target.selectionStart; render(); const i = $('#help-q'); i.focus(); i.setSelectionRange(pos, pos); } }
