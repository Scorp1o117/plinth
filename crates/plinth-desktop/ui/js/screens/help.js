// Help: replay the tutorial, the glossary, the FAQ.
import { $, $$, esc, ico, tabBar } from '../util.js';
import { TERMS, faq } from '../glossary.js';
import { S } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, raw } from '../i18n.js';

// Step to continue from, or 0 when the tutorial was never started or is finished.
const resumeStep = () => { const o = S.settings?.onboarding; return o && !o.done && o.step > 0 ? o.step : 0; };

const el = () => $('[data-view=help]');
const H = { q: '', open: new Set(), about: null, notices: false };

const match = (x) => { const q = H.q.toLowerCase(); return !q || [x.name, x.short, x.long, x.id].some((s) => s.toLowerCase().includes(q)); };

async function loadAbout() { try { H.about = await api.aboutInfo(); } catch { H.about = { failed: true }; } if (el()?.offsetParent !== null) render(); }

function aboutCard() {
  const a = H.about;
  if (!a) { loadAbout(); return ''; }
  if (a.failed) return '';
  return `<section class="card" aria-labelledby="h-about" id="about-card">
    <header><h2 class="t-card" id="h-about">${t('help.about')}</h2><span class="badge mist">${t('help.version_number', { version: a.version })}</span></header>
    <dl class="kv"><dt>${t('help.publisher')}</dt><dd>${esc(a.publisher)}</dd><dt>${t('help.license')}</dt><dd>${esc(a.license)}</dd></dl>
    <p class="t-meta">${t('help.third_party_note')}</p>
    <div class="chips"><button class="btn btn-outline sm" data-action="help-notices" aria-expanded="${H.notices}">${ico('info', true)}${H.notices ? t('help.hide_third_party_notices') : t('help.show_third_party_notices')}</button></div>
    ${H.notices ? `<pre class="mono notices" id="notices-text" tabindex="0" style="max-height:340px;overflow:auto;white-space:pre-wrap;font-size:12px">${esc(a.notices || t('help.notices_missing'))}</pre>` : ''}
  </section>`;
}

export function render() {
  const terms = TERMS.filter(match);
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">Help · Glossary</p><h1 class="t-display" id="h-help" tabindex="-1">${t('common.help')}</h1></div>
    <p class="t-meta">${t('help.every_term_you_dont_know')}</p>
  </div>
  ${tabBar('help')}
  <section class="card help-tour" aria-labelledby="h-tour">
    <div class="hl-row"><span class="thumb th-sage">${ico('start')}</span><div class="grow"><h2 class="t-card" id="h-tour">${t('help.tutorial')}</h2><p class="t-meta">${t('help.step_by_step_look_at')}</p></div>${resumeStep() ? `<button class="btn btn-primary" data-action="resume-onboarding">${ico('start', true)}${th('help.continue_step', { resumeStep: raw(resumeStep() + 1) })}</button><button class="btn btn-outline" data-action="open-onboarding">${t('help.start_over')}</button>` : `<button class="btn btn-primary" data-action="open-onboarding">${ico('start', true)}${S.settings?.onboarding?.done ? t('help.replay_the_tutorial') : t('help.start_the_tutorial')}</button>`}</div>
  </section>
  <section class="card" aria-labelledby="h-gl">
    <header><h2 class="t-card" id="h-gl">${t('help.glossary')}</h2><div class="input-row help-search"><span class="si">${ico('search')}</span><input class="input" id="help-q" type="search" placeholder="${ta('help.search_for_example_vram')}" value="${esc(H.q)}" aria-label="${ta('help.search_terms')}" autocomplete="off"></div></header>
    ${terms.length ? `<div class="acc-list">${terms.map((t) => `<div class="acc" id="term-${t.id}"><button class="acc-head" aria-expanded="${H.open.has(t.id)}" aria-controls="tb-${t.id}" data-action="help-toggle" data-id="${t.id}"><span><b>${esc(t.name)}</b> <span class="t-meta">${esc(t.short)}</span></span>${ico('chevron-down')}</button><div class="acc-body${H.open.has(t.id) ? ' open' : ''}" id="tb-${t.id}"><div><div class="in"><p class="t-meta">${esc(t.long)}</p></div></div></div></div>`).join('')}</div>` : `<p class="t-meta">${th('help.nothing_found_for_try_another', { q: H.q })}</p>`}
  </section>
  <section class="card" aria-labelledby="h-faq">
    <header><h2 class="t-card" id="h-faq">${t('help.faq')}</h2></header>
    <div class="acc-list">${faq().map(([q, a], i) => `<div class="acc"><button class="acc-head" aria-expanded="${H.open.has('f' + i)}" aria-controls="fq-${i}" data-action="help-toggle" data-id="f${i}"><span><b>${esc(q)}</b></span>${ico('chevron-down')}</button><div class="acc-body${H.open.has('f' + i) ? ' open' : ''}" id="fq-${i}"><div><div class="in"><p class="t-meta">${esc(a)}</p></div></div></div></div>`).join('')}</div>
  </section>${aboutCard()}`;
}

export const actions = {
  'help-notices'() { H.notices = !H.notices; render(); },
  'help-toggle'(b) {
    const id = b.dataset.id, open = !H.open.has(id);
    if (open) H.open.add(id); else H.open.delete(id);
    b.setAttribute('aria-expanded', String(open));
    b.nextElementSibling.classList.toggle('open', open);
  },
};
export function onInput(e) { if (e.target.id === 'help-q') { H.q = e.target.value.trim(); const pos = e.target.selectionStart; render(); const i = $('#help-q'); i.focus(); i.setSelectionRange(pos, pos); } }
