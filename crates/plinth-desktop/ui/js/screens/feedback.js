// Feedback: Star, a pre-filled issue, and the other places to talk. Errors elsewhere call `report-issue` from here.
import { $, esc, ico, toast, bad, tabBar, infoDialog, confirmDialog, copyButton } from '../util.js';
import { S, notify } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, raw, msgText, parseCoded } from '../i18n.js';

const el = () => $('[data-view=feedback]');
const F = { info: null, preview: null, what: '', step: '', logs: true, busy: false };

const unpublished = () => F.info?.repo_published === false;
const notPublished = () => `<div class="notice" data-role="not-published">${ico('info')}<span>${esc(msgText({ code: 'fb_repo_not_published', params: {} }))}</span></div>`;

async function load() { try { F.info = await api.feedbackInfo(); } catch (e) { F.err = e.message; } }

export async function projectInfo() {
  const i = await api.feedbackInfo();
  return { links: i?.links, star: i ? starCard(i) : '' };
}

function starCard(i) {
  const g = S.gh, disabled = i.repo_published === false;
  let body = '';
  if (g?.state === 'pending') {
    body = `<div class="notice" id="gh-device">${ico('lock')}<div class="grow">
      <p class="t-item">${t('feedback.enter_this_code_on_the')}</p>
      <p class="t-display mono" id="gh-code">${esc(g.user_code)}</p>
      <p class="t-meta">${th('feedback.page_plinth_continues_here_automatically', { verification_uri: g.verification_uri, expires_in: raw(Math.round((g.expires_in || 900) / 60)) })}</p>
      <div class="chips"><button class="btn btn-outline sm" data-action="fb-open" data-url="${esc(g.verification_uri)}">${ico('external', true)}${t('feedback.open_the_page_again')}</button><button class="btn btn-ghost sm" data-action="fb-cancel-signin">${t('feedback.cancel_sign_in')}</button></div></div></div>`;
  } else if (g && ['expired', 'denied', 'error', 'cancelled'].includes(g.state)) {
    body = `<div class="notice">${ico('warning')}<span>${esc(g.message ? msgText(g.message) : t('feedback.sign_in_didnt_finish'))}</span></div>`;
  } else if (g?.state === 'starred' && g.ok !== false) {
    body = `<div class="notice ok-note">${ico('success')}<span>${esc(g.message ? msgText(g.message) : t('feedback.starred_thank_you'))}</span></div>`;
  } else if (g?.state === 'starred') {
    body = `<div class="notice">${ico('warning')}<span>${esc(g.message ? msgText(g.message) : t('feedback.couldnt_star'))}</span></div>`;
  }
  // The one-click Star (GitHub sign-in) stays in the code behind PLINTH_GITHUB_CLIENT_ID. Without it, Star only opens the repository page.
  const oauth = !!(i.can_sign_in || i.signed_in);
  return `<section class="card" aria-labelledby="h-star">
    <header><h2 class="t-card" id="h-star">${t('feedback.give_plinth_a_star')}</h2>${oauth ? `<span class="badge ${i.signed_in ? 'sage' : 'mist'}">${i.signed_in ? `${t('feedback.signed_in')}${i.login ? ` · ${esc(i.login)}` : ''}` : t('feedback.not_signed_in')}</span>` : ''}</header>
    <p class="t-meta">${t('feedback.if_plinth_is_useful_to')}${disabled ? '' : oauth ? t('feedback.after_you_sign_in_once') : t('feedback.github_sign_in_isnt_set')}</p>
    ${disabled ? notPublished() : body}
    <div class="chips"><button class="btn btn-primary" data-action="fb-star" ${disabled ? 'aria-disabled="true"' : ''}>${ico('check', true)}Star</button>${oauth ? `<button class="btn btn-outline sm" data-action="fb-star-page" ${disabled ? 'aria-disabled="true"' : ''}>${ico('external', true)}${t('feedback.open_the_repository_page_only')}</button>` : ''}${i.signed_in ? `<button class="btn btn-ghost sm" data-action="fb-signout">${t('feedback.sign_out_of_github')}</button>` : ''}</div>
  </section>`;
}

function issueCard() {
  const p = F.preview;
  return `<section class="card" aria-labelledby="h-issue">
    <header><h2 class="t-card" id="h-issue">${t('feedback.report_a_problem')}</h2>${F.info?.repo ? `<span class="badge mist">${esc(F.info.repo)}</span>` : ''}</header>
    <p class="t-meta">${t('feedback.one_click_opens_a_new')}</p>
    ${unpublished() ? `${notPublished()}<div class="chips"><button class="btn btn-outline sm" data-action="diag-export">${ico('save', true)}${t('common.export_diagnostics_bundle')}</button></div>` : ''}
    <div class="field"><label for="fb-what">${t('feedback.what_happened')} <span class="hint">${t('feedback.optional_you_can_write_it')}</span></label><textarea class="input" id="fb-what" rows="3" placeholder="${ta('feedback.for_example_got_stuck_halfway')}">${esc(F.what)}</textarea></div>
    <div class="field"><label for="fb-step">${t('feedback.failed_step')} <span class="hint">${t('feedback.optional')}</span></label><input class="input" id="fb-step" value="${esc(F.step)}" placeholder="${ta('feedback.download_conversion_start_chat')}"></div>
    <label class="switch"><input type="checkbox" id="fb-logs" ${F.logs ? 'checked' : ''}><span class="track"></span><span>${t('feedback.include_recent_warnings')}</span></label>
    ${p ? `<dl class="kv" id="issue-preview"><dt>${t('feedback.title')}</dt><dd>${esc(p.title)}</dd><dt>${t('feedback.version')}</dt><dd>${esc(p.version)}</dd><dt>${t('feedback.hardware')}</dt><dd>${esc(p.hardware)}</dd><dt>${t('feedback.failed_step')}</dt><dd>${esc(p.step)}</dd><dt>${t('common.logs')}</dt><dd>${t('feedback.lines', { log_lines_included: p.log_lines_included, log_lines_total: p.log_lines_total })}${p.logs_text ? `<pre class="mono" id="issue-logs">${esc(p.logs_text)}</pre>` : ''}</dd><dt>${t('feedback.url_length')}</dt><dd id="issue-len">${t('feedback.characters', { p: p.length, limit: p.limit })}</dd></dl>
    ${p.attach_diagnostics ? `<div class="notice" id="issue-attach">${ico('warning')}<div class="grow"><p class="t-item">${t('feedback.the_log_is_too_long')}</p><p class="t-meta">${t('feedback.export_the_diagnostics_bundle_and')}</p>${S.diag ? `<p class="t-meta" id="issue-diag">${th('feedback.diagnostics_bundle_saved', { path: S.diag.path })}</p>` : ''}<div class="chips"><button class="btn btn-outline sm" data-action="diag-export">${ico('save', true)}${t('common.export_diagnostics_bundle')}</button>${S.diag ? `<button class="btn btn-ghost sm" data-action="diag-reveal">${ico('folder', true)}${t('common.show_in_folder')}</button>` : ''}</div></div></div>` : ''}` : ''}
    <div class="chips"><button class="btn btn-primary" data-action="fb-issue" ${unpublished() ? 'aria-disabled="true"' : ''}>${ico('feedback', true)}${t('feedback.open_the_pre_filled_issue')}</button><button class="btn btn-outline sm" data-action="fb-preview" ${unpublished() ? 'aria-disabled="true"' : ''}>${t('feedback.preview_what_will_be_filled')}</button></div>
  </section>`;
}

function linksCard() {
  const l = F.info?.links || {};
  const rows = [['feature', t('feedback.feature_request'), t('feedback.ask_for_one_more_thing')], ['discussions', t('feedback.discussions'), t('feedback.questions_about_usage_ideas_and')], ['hf_discussions', t('feedback.model_discussion_page_hugging_face'), t('feedback.questions_and_feedback_about_the')], ['issues', t('feedback.existing_issues'), t('feedback.see_what_others_ran_into')]];
  return `<section class="card" aria-labelledby="h-links">
    <header><h2 class="t-card" id="h-links">${t('feedback.other_places')}</h2></header>
    <ul class="items">${rows.map(([k, ttl, n]) => `<li>${ico('external', true)}<span class="grow"><span class="t-item">${ttl}</span><span class="t-meta">${n}${l[k] ? ` · <span class="mono">${esc(l[k])}</span>` : ''}</span></span><button class="btn btn-outline sm" data-action="fb-open" data-url="${esc(l[k] || '')}" data-link="${k}" ${l[k] ? '' : 'aria-disabled="true"'}>${t('feedback.open')}</button></li>`).join('')}</ul>
  </section>`;
}

export async function render() {
  if (!F.info) await load();
  el().innerHTML = `
  <div class="page-head">
    <div><h1 class="t-display" id="h-feedback" tabindex="-1">${t('common.help')}</h1></div>
    <p class="t-meta">${t('feedback.for_problems_ideas_or_just')}</p>
  </div>
  ${tabBar('help')}
  <div class="grid g-2"><div class="stack">${linksCard()}</div><div class="stack">${issueCard()}</div></div>`;
}

export function update(what) {
  if (what === 'github' || what === 'diag' || what === 'refresh') { F.info = null; const a = document.activeElement; if (a && el().contains(a) && /^(INPUT|TEXTAREA)$/.test(a.tagName)) return; render(); }
}

export function onChange(e) { if (e.target.id === 'fb-logs') F.logs = e.target.checked; }

export function onInput(e) {
  if (e.target.id === 'fb-what') F.what = e.target.value;
  if (e.target.id === 'fb-step') F.step = e.target.value;
}

/** The text the user is about to send, as the dialog shows it. */
function previewBody(p) {
  const row = (k, v) => `<dt>${k}</dt><dd>${esc(v || '')}</dd>`;
  return `<p>${t('feedback.nothing_is_sent_until')}</p><dl class="kv" id="issue-confirm">${row(t('feedback.title'), p.title)}${row(t('feedback.version'), p.version)}${row(t('feedback.hardware'), p.hardware)}${row(t('feedback.failed_step'), p.step)}</dl>
    <p class="t-meta">${t('common.logs')} · ${t('feedback.lines', { log_lines_included: p.log_lines_included, log_lines_total: p.log_lines_total })}</p><pre class="mono" id="issue-confirm-logs">${esc(p.logs_text || t('feedback.no_log_lines'))}</pre>
    <p class="t-meta">${t('feedback.turn_logs_off_in_help')}</p>`;
}

/** Open the pre-filled issue for an error (used by every "Report this problem" button): build it, show it, open it only on OK. */
export async function report(what, why, step, coded) {
  const p = await api.issuePrefill(what || '', why || '', step || '', coded, { include_logs: F.logs });
  F.preview = p;
  const ok = await confirmDialog({ title: t('feedback.review_before_the_browser_opens'), body: previewBody(p), ok: t('feedback.open_the_issue_page') });
  if (!ok) { render(); return null; }
  const v = await api.issueOpen(what || '', why || '', step || '', coded, { include_logs: F.logs, preview_id: p.preview_id });
  F.preview = v;
  if (!v.opened) { render(); return null; }
  if (v.attach_diagnostics) {
    infoDialog({
      title: t('feedback.the_issue_page_is_open'),
      body: `<p>${t('feedback.the_log_is_too_long_2', { v: v.length, limit: v.limit, log_lines_included: v.log_lines_included })}</p><p>${t('feedback.choose_export_diagnostics_bundle_then')}</p>`,
      buttons: [{ label: t('common.export_diagnostics_bundle'), action: 'diag-export', primary: true }],
    });
  } else {
    toast(t('feedback.opened_the_pre_filled_issue'), 'feedback');
  }
  return v;
}

export const actions = {
  async 'report-issue'(b) { try { if (await report(b.dataset.what, b.dataset.why, b.dataset.step, parseCoded(b.dataset.code))) notify('github'); } catch (e) { bad(b, e.message); } },
  async 'fb-issue'(b) { try { if (await report(F.what, '', F.step)) notify('github'); } catch (e) { bad(b, e.message); } },
  async 'fb-preview'(b) { try { F.preview = await api.issuePrefill(F.what, '', F.step, undefined, { include_logs: F.logs }); render(); } catch (e) { bad(b, e.message); } },
  async 'fb-star'(b) {
    try {
      const r = await api.star('auto');
      if (r.action === 'signin') { S.gh = { state: 'pending', ...r.device }; toast(t('feedback.enter_the_sign_in_code'), 'info'); }
      else if (r.action === 'starred') { S.gh = { state: 'starred', ...r.result }; toast(t('feedback.starred_thank_you')); }
      else toast(t('feedback.opened_the_repository_page_in'), 'external');
      F.info = null; notify('github');
    } catch (e) { bad(b, e.message); F.info = null; notify('github'); }
  },
  async 'fb-star-page'(b) { try { await api.star('page'); toast(t('feedback.opened_the_repository_page_in_2'), 'external'); } catch (e) { bad(b, e.message); } },
  async 'fb-cancel-signin'() { await api.signinCancel(); S.gh = { state: 'cancelled', message: t('feedback.sign_in_cancelled') }; notify('github'); },
  async 'fb-signout'() { await api.signout(); S.gh = null; F.info = null; notify('github'); toast(t('feedback.signed_out_of_github')); },
  async 'fb-open'(b) { try { await api.openUrl(b.dataset.url); } catch (e) { bad(b, e.message); } },
};
