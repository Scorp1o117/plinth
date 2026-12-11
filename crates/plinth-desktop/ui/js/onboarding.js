// First-run tutorial. Eight steps, skippable, resumable (step saved in settings), keyboard accessible (it is a modal <dialog>).
import { $, $$, esc, ico, toast, bad, go, fmtGb, gb, hint, verdictBadge, errorBlock, importBar, applyVars, copyButton, later, closeDlg, ENGINE_NAME, authorLabel, quantLabel, mediaLabel, candidateRows, setCandidateTicks, appControlNotice } from './util.js';
import { slideView } from './motion.js';
import { S, setCurrent, card, live, refresh, running } from './store.js';
import { api } from './api.js';
import { stagesHtml, runBlock, stepNotes, patchRun, start, volumeOptions } from './screens/prepare.js';
import { send, stopChat, msgHtml, statsHtml } from './screens/chat.js';
import { NET, diagnose, shortLine, suggestion, firstRunPending, remember, patchOf, markApplied } from './netdiag.js';
import { t, th, ta, lz, raw, msgText } from './i18n.js';

const dlg = () => $('#onb');
const O = { step: 0, picks: null, search: null, imp: null, loc: null, auto: false, guide: 'cherry', need: 0 };
const NAMES = [lz('onb.welcome'), lz('onb.your_pc'), lz('onb.pick_a_model'), lz('common.location'), lz('common.prepare_and_start'), lz('onb.try_a_chat'), lz('onb.connect_a_chat_app'), lz('common.done')];
const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('onb.help_me_translate_the_weather')];

const choice = () => S.settings?.onboarding?.choices?.model || null;
// The one line about the earlier Plinth (0.3.x): what was brought over. Shown on the first page until the tutorial is finished or skipped.
function migrationLine() {
  const m = S.settings?.migration;
  if (!m || m.seen) return '';
  if (m.error) return `<p class="t-meta" id="onb-migration">${ico('warning', true)} ${esc(t('onb.mig_failed', { part: t(m.error.part === 'backup' ? 'onb.mig_part_backup' : 'onb.mig_part_settings'), detail: m.error.message || '' }))}</p>`;
  const i = m.imported || {}, bits = [];
  const n = (m.models_pending?.length || 0) + (m.models_added || 0) || i.models || 0;
  if (n) bits.push(t('onb.mig_models', { n }));
  if (i.library) bits.push(t('onb.mig_library'));
  if (i.sources) bits.push(t('onb.mig_sources'));
  if (i.proxy) bits.push(t('onb.mig_proxy'));
  if (i.port) bits.push(t('onb.mig_port'));
  const text = bits.length ? t('onb.mig_line', { backup: m.backup, what: bits.join(t('onb.mig_sep')), skipped: t('onb.mig_skipped_generic') }) : t('onb.mig_line_nothing', { backup: m.backup });
  const failed = m.models_failed || 0;
  const more = failed ? ` ${t((m.models_pending?.length || 0) ? 'onb.mig_models_retry' : 'onb.mig_models_gave_up', { n: failed })}` : '';
  return `<p class="t-meta" id="onb-migration">${ico('info', true)} ${esc(text + more)}</p>`;
}
async function save(patch) { S.settings = await api.setSettings({ onboarding: patch, ...(patch.done && S.settings?.migration && !S.settings.migration.seen ? { migration: { seen: true } } : {}) }); }

export async function open(step = 0, replay = false) {
  O.step = Math.min(step, NAMES.length - 1); O.auto = false; O.search = null; O.imp = null;
  if (replay) await save({ done: false, skipped: false, step: O.step });
  if (!S.hw) await refresh(['hw']);
  render();
  if (!dlg().open) dlg().showModal();
  dlg().querySelector('#onb-t')?.focus({ preventScroll: true });
  dlg().addEventListener('close', onClose, { once: true });
  // The first-run network check: started here, after the dialog is on screen, so the wizard paints at once.
  if (O.step === 0 && firstRunPending() && !NET.report && !NET.busy) runFirstCheck();
}
function onClose() { if (S.settings?.onboarding?.done) return; save({ step: O.step, skipped: true }); }

async function goStep(n) {
  O.step = Math.max(0, Math.min(NAMES.length - 1, n));
  await save({ step: O.step, skipped: false });
  render();
  if (O.step === 2 && !O.picks) loadPicks();
  if (O.step === 3) loadNeed();
}

async function loadPicks() { O.picks = await api.starters(null); render(); }
async function loadNeed() {
  const m = choice(); if (!m) return;
  const c = await card(m.repo); const f = c.files.find((x) => x.name === m.file) || c.files[c.recommended];
  O.need = f.size_gb * 1.1 + 0.1; O.loc = O.loc || S.settings.library_root; render();
}

const dots = () => `<ol class="onb-steps" aria-label="${ta('onb.tutorial_progress')}">${NAMES.map((n, i) => `<li class="${i < O.step ? 'done' : i === O.step ? 'on' : ''}"${i === O.step ? ' aria-current="step"' : ''}><span class="sr">${n}</span></li>`).join('')}</ol>`;

/* ---------- step bodies ---------- */
function sWelcome() {
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.welcome_to_plinth')}</h2>
  <p class="t-item" id="onb-d">${t('onb.plinth_runs_ai_models_on')}</p>
  <ol class="onb-list"><li>${ico('gpu')}<span><b>${th('onb.look_at_your_pc_to')}</span></li><li>${ico('discover')}<span><b>${th('onb.pick_a_model_and_plinth')}</span></li><li>${ico('download')}<span><b>${th('onb.prepare_and_start_in_one')}</span></li><li>${ico('chat')}<span><b>${th('onb.try_a_chat_then_connect')}</span></li></ol>
  <p class="t-meta">${t('onb.about_5_minutes_terms_you')}</p>
  ${S.gateway?.mock ? `<p class="t-meta">${ico('info', true)} ${t('onb.connected_to_the_demo_backend')}</p>` : ''}${migrationLine()}${firstRunNet()}`;
}
/* First start only (0.1.8 network UX): one short check of the sources this PC can reach, with the order the check
   would use. It runs beside the wizard, never in front of it: the buttons below work whether it has answered or not,
   and the result is kept so a later start does not ask again. */
const showFirstNet = () => NET.busy || !!NET.report || firstRunPending();
function firstRunNet() {
  if (!showFirstNet()) return '';
  const rep = NET.report, sug = suggestion();
  const body = NET.busy
    ? `<p class="t-meta" id="onb-net-state">${ico('loader').replace('class="icon', 'class="icon spin')} ${t('netdiag.first.running')}</p>`
    : rep
      ? `<p class="t-meta" id="onb-net-state" data-offline="${!!rep.recommendation.offline}">${esc(shortLine(rep))}</p>`
        + (sug && !NET.kept ? `<div class="chips"><button class="btn btn-outline sm" data-action="onb-net-use">${ico('check', true)}${t('netdiag.first.use')}</button><button class="btn btn-ghost sm" data-action="onb-net-keep">${t('netdiag.first.keep')}</button></div>` : '')
        + `<p class="t-meta">${t('netdiag.first.detail')}</p>`
      : `<p class="t-meta" id="onb-net-state">${esc(NET.error || t('netdiag.first.skipped'))}</p><div class="chips"><button class="btn btn-ghost sm" data-action="onb-net-run">${ico('refresh', true)}${t('netdiag.run')}</button></div>`;
  return `<div class="notice" id="onb-net" role="status">${ico('globe')}<div class="grow"><p class="t-item">${t('netdiag.first.title')}</p>${body}</div></div>`;
}
async function runFirstCheck() {
  await diagnose({ timeout_ms: 2500 });
  if (dlg()?.open && O.step === 0) render();
  if (NET.report) await remember(NET.report);
}
function sHardware() {
  const g = S.hw?.gpus?.[0], ram = S.hw?.ram, vols = S.hw?.volumes || [];
  const best = [...vols].sort((a, b) => b.free_gb - a.free_gb)[0];
  const vram = g?.vram_gb ?? 0;
  const lvl = vram >= 20 ? t('onb.flagship_runs_most_models_smoothly') : vram >= 14 ? t('onb.high_end_models_from_7b') : vram >= 10 ? t('onb.good_models_from_7b_to') : vram >= 6 ? t('onb.mid_range_small_models_from') : t('onb.entry_pick_a_very_small');
  // A display that exists only in software is never the card the numbers come from, so it is named beside them, marked.
  const virtualTag = g?.virtual_display ? ` <span class="t-meta">${esc(t('onb.virtual_display_adapter'))}</span>` : '';
  const virtualOthers = (S.hw?.gpus || []).filter((x) => x.virtual_display && x !== g).map((x) => x.name);
  const virtualLine = virtualOthers.length ? `<p class="t-meta">${esc(t('onb.virtual_display_adapters', { names: virtualOthers.join(', ') }))}</p>` : '';
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.look_at_your_pc')}</h2>
  <p class="t-item" id="onb-d">${t('onb.whether_a_model_can_run')}</p>
  <div class="hw-grid">
    <div class="hw"><span class="thumb th-sage">${ico('gpu')}</span><div><p class="t-meta">${t('onb.graphics_card')} ${hint('vram', t('onb.what_is_vram'))}</p><p class="t-item">${esc(g ? g.name.replace('NVIDIA GeForce ', '') : t('onb.no_dedicated_graphics_card_detected'))}${virtualTag}</p>${virtualLine}<p class="t-num">${g ? `${g.vram_gb} GB` : '—'}</p></div></div>
    <div class="hw"><span class="thumb th-sand">${ico('ram')}</span><div><p class="t-meta">${t('common.memory')} ${hint('ram', '?')}</p><p class="t-item">${t('onb.gb_available', { free_gb: gb(ram?.free_gb ?? 0) })}</p><p class="t-num">${ram?.total_gb ?? '—'} GB</p></div></div>
    <div class="hw"><span class="thumb th-mist">${ico('disk')}</span><div><p class="t-meta">${t('onb.disk_space_models_take_a')}</p><p class="t-item">${best ? esc(best.mount) : ''} ${t('onb.free')}</p><p class="t-num">${best ? fmtGb(best.free_gb) : '—'}</p></div></div>
  </div>
  <div class="verdict-box" data-level="smooth">${ico('success')}<p class="t-item">${esc(lvl)}</p></div>
  <p class="t-meta">${t('onb.plinth_only_reads_this_information')}${S.hw?.source === 'mock' ? t('onb.this_is_demo_data') : ''}</p>`;
}
function pickCard(c, role) {
  const m = choice(), on = m?.repo === c.repo, f = c.files[c.recommended];
  return `<button class="row pick${on ? ' sel' : ''}" role="radio" aria-checked="${on}" data-action="onb-pick" data-repo="${esc(c.repo)}">
    <span class="grow">${role ? `<span class="t-eyebrow">${esc(t('starter.role.' + role))}</span>` : ''}<span class="t-item">${esc(c.name)}</span><span class="t-meta">${esc(msgText(c.summary))}</span><span class="t-meta">${th('onb.download_about_gb_of_vram', { quant: quantLabel(f.quant), size_gb: raw(fmtGb(f.size_gb)), vram_gb: raw(gb(c.verdict.vram_gb)) })}</span></span>
    <span class="tail">${verdictBadge(c.verdict)}${on ? `<span class="badge sage">${ico('check', true)}${t('onb.selected')}</span>` : ''}</span></button>`;
}
function sModel() {
  const list = O.picks?.picks || [];
  const sr = O.search;
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.pick_a_model_2')}</h2>
  <p class="t-item" id="onb-d">${t('onb.these_are_picked_for_your')}${hint('model', t('onb.what_is_a_model'))}</p>
  <div class="pick-list" role="radiogroup" aria-label="${ta('onb.recommended_models')}">${list.length ? list.map((p) => pickCard(p.card, p.role)).join('') : `<p class="t-meta">${ico('loader', true).replace('class="icon', 'class="icon spin')} ${t('onb.picking_models_for_your_pc')}</p>`}</div>
  <div class="onb-or"><span class="t-meta">${t('onb.or')}</span></div>
  <div class="grid g-2">
    <div class="stack-sm"><p class="t-item">${t('onb.search_for_another_model')}</p><div class="input-row"><input class="input" id="onb-q" placeholder="${ta('onb.a_name_or_a_huggingface')}" aria-label="${ta('common.search_models')}" autocomplete="off"><button class="btn btn-outline" data-action="onb-search">${ico('search', true)}${t('common.search')}</button></div>
      ${sr?.error ? errorBlock({ what: t('onb.nothing_found'), why: sr.error, next: [] }) : ''}${sr?.list ? `<div class="pick-list" role="radiogroup" aria-label="${ta('onb.search_results')}">${sr.list.slice(0, 3).map((c) => pickCard(c)).join('')}</div>` : ''}</div>
    <div class="stack-sm"><p class="t-item">${t('common.i_already_have_model_files')}</p><div class="input-row"><input class="input mono" id="onb-path" placeholder="${ta('common.d_models_some_model')}" value="${esc(O.imp?.path || '')}" aria-label="${ta('onb.model_folder')}" autocomplete="off"><button class="btn btn-outline" data-action="onb-folder">${ico('folder', true)}${t('onb.choose')}</button></div>
      ${O.imp?.error ? errorBlock({ what: t('common.this_folder_cant_be_used'), why: O.imp.error, next: [] }) : ''}${O.imp?.candidates?.length ? `<div class="stack-sm"><p class="t-item">${O.imp.candidates.length === 1 ? t('models.one_model_in_this_folder') : th('models.models_in_this_folder', { n: raw(O.imp.candidates.length) })}</p><ul class="items imp-cands">${candidateRows(O.imp.candidates, O.imp.selected || [])}</ul>${O.imp.depth_limited ? `<p class="t-meta">${t('models.scan_depth_limited')}</p>` : ''}</div>${O.imp.candidates.length > 1 ? `<button class="btn btn-ghost sm" data-action="onb-imp-toggle" data-mode="none">${ico('check', true)}${t('models.select_none')}</button>` : ''}${(O.imp.selected || []).length ? `<button class="btn btn-outline sm" data-action="onb-import-use">${ico('start', true)}${t('common.use_it')}</button>` : ''}` : ''}<div id="onb-imp">${importBar(S.importing)}</div></div>
  </div>`;
}
function sLocation() {
  const vols = S.hw?.volumes || [], root = O.loc || S.settings?.library_root || '';
  const best = [...vols].sort((a, b) => b.free_gb - a.free_gb)[0];
  const m = choice();
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.where_should_models_go')}</h2>
  <p class="t-item" id="onb-d">${m ? t('onb.this_takes_about_of_space', { need: fmtGb(O.need) }) : t('onb.go_back_and_pick_a')}${t('onb.pick_the_drive_with_the')}</p>
  <div class="pick-list" role="radiogroup" aria-label="${ta('common.location')}">${vols.map((v) => { const path = `${v.mount}Plinth`, enough = v.free_gb >= O.need * 1.05, on = root === path; return `<button class="row pick${on ? ' sel' : ''}" role="radio" aria-checked="${on}" data-action="onb-loc" data-path="${esc(path)}" ${enough ? '' : 'aria-disabled="true"'}>
    <span class="thumb th-mist">${ico('disk')}</span><span class="grow"><span class="t-item mono">${esc(path)}</span><span class="t-meta">${th('common.free', { free_gb: raw(fmtGb(v.free_gb)), total_gb: raw(fmtGb(v.total_gb)), media: mediaLabel(v.media) })}${v.system ? t('onb.system_drive') : ''}</span></span>
    <span class="tail">${best && v.mount === best.mount ? t('onb.recommended') : ''}${enough ? '' : t('onb.not_enough_space')}${on ? `<span class="badge sage">${ico('check', true)}${t('onb.selected')}</span>` : ''}</span></button>`; }).join('')}</div>
  <p class="t-meta">${t('onb.existing_model_files_arent_moved')}${hint('hardlink', t('common.what_is_a_hard_link'))}</p>`;
}
function sPrepare() {
  const r = S.run, m = choice();
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.prepare_and_start_in_one_2')}</h2>
  <p class="t-item" id="onb-d">${t('onb.click_the_button_below_and')}</p>
  <div id="onb-run">${runPart()}</div>`;
}
function runPart() {
  const r = S.run && S.run.plan.repo === choice()?.repo ? S.run : null;
  const idle = !r;
  return `${stagesHtml(r, 'onb')}
  ${appControlNotice(S.settings)}
  <div class="run-block">${r ? runBlock(r) : `<p class="t-meta">${t('onb.not_started_yet')}</p><div><button class="btn btn-primary" data-action="onb-run">${ico('start', true)}${t('onb.prepare_and_start_in_one_2')}</button></div>`}</div>
  ${stepNotes(r)}`;
}
function sChat() {
  const c = S.chat, on = running();
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.try_a_chat_2')}</h2>
  <p class="t-item" id="onb-d">${on ? th('onb.is_already_running_say_something', { name: S.instance.name }) : t('onb.the_model_isnt_running_yet')}</p>
  <div class="onb-chat"><div class="chat-list" id="onb-list" role="log" aria-live="polite">${c.messages.length ? c.messages.map(msgHtml).join('') : `<div class="chat-empty"><div class="chips">${SUGGEST.map((s) => `<button class="chip tier" data-action="onb-suggest" data-text="${esc(s)}" ${on ? '' : 'aria-disabled="true"'}>${esc(s)}</button>`).join('')}</div></div>`}</div>
  <div id="onb-stats">${statsHtml()}</div>
  <div class="composer"><textarea class="input" id="onb-in" rows="2" placeholder="${ta('onb.type_here_press_enter_to')}" aria-label="${ta('common.type_a_message')}" ${on ? '' : 'disabled'}></textarea><button class="btn ${c.busy ? 'btn-outline' : 'btn-primary'}" id="onb-send" data-action="${c.busy ? 'onb-stop' : 'onb-send'}">${c.busy ? `${ico('stop', true)}${t('common.stop')}` : `${ico('send', true)}${t('common.send')}`}</button></div></div>`;
}

// With remote access on, the guides show the LAN address and the access key (the app on this PC needs the key too).
const remoteOn = () => !!(S.remote?.enabled && S.remote.urls?.length && S.remoteKeys?.access_key);
export const URL_ = () => (remoteOn() ? S.remote.urls[0] : S.gateway?.base_url || 'http://127.0.0.1:17870/v1');
let maskKey = false;
/** The settings page shows the guides with the key hidden until the key row is revealed; copy buttons still carry the real one. */
export const maskKeys = (on) => { maskKey = on; };
export const KEY_ = () => (remoteOn() ? (maskKey ? '••••••••••••' : S.remoteKeys.access_key) : 'plinth');
export const remoteGuide = remoteOn;
export const GUIDES = {
  cherry: ['Cherry Studio', () => [t('onb.open_settings_model_services_and'), t('onb.choose_openai_as_the_provider'), th('onb.enter_as_the_api_address', { URL_: raw(URL_()) }), th('onb.enter_any_api_key_for', { KEY_: raw(KEY_()) }), th('onb.click_add_model_and_enter', { name: S.instance.name || t('onb.your_model_name') })], null],
  chatbox: ['Chatbox', () => [t('onb.open_settings_model_providers_and'), t('onb.choose_openai_api_compatible_as'), th('onb.enter_as_the_api_domain', { URL_: raw(URL_()) }), th('onb.enter_as_the_api_key', { KEY_: raw(KEY_()) })], null],
  webui: ['Open WebUI', () => [t('onb.open_admin_panel_settings_connections'), th('onb.webui_add_connection', { URL_: raw(URL_()), KEY_: raw(KEY_()) }), th('onb.webui_docker')], null],
  vscode: ['VS Code', () => [t('onb.continue_add_the_block_below')], () => `- name: ${S.instance.name || 'plinth-local'}\n  provider: openai\n  model: ${S.instance.name || 'plinth-local'}\n  apiBase: ${URL_()}\n  apiKey: ${KEY_()}`],
  claude: ['Claude Code', () => [t('onb.claude_code_uses_the_anthropic'), remoteOn() ? t('onb.the_address_has_no_v1') : t('onb.the_address_has_no_v1_2'), t('onb.plinth_converts_anthropic_format')], () => `$env:ANTHROPIC_BASE_URL = "${URL_().replace(/\/v1$/, '')}"\n$env:ANTHROPIC_AUTH_TOKEN = "${KEY_()}"\nclaude --model ${S.instance.name || 'plinth-local'}`],
};
function sConnect() {
  const [, steps, snip] = GUIDES[O.guide];
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.connect_your_chat_app')}</h2>
  <p class="t-item" id="onb-d">${t('onb.in_your_chat_app_set')}${hint('api', t('onb.what_is_the_api_address'))}</p>
  <div class="api-pill">${ico('api')}<div class="grow"><span class="t-meta">${remoteOn() ? t('onb.devices_on_your_local_network') : t('onb.only_this_pc_can_reach')}</span><code>${esc(URL_())}</code></div><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(URL_())}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button></div>
  <div class="tabs" role="tablist" aria-label="${ta('common.chat_apps')}">${Object.entries(GUIDES).map(([k, g]) => `<button class="tab" role="tab" aria-selected="${O.guide === k}" data-action="onb-guide" data-g="${k}">${g[0]}</button>`).join('')}</div>
  <div class="guide" role="tabpanel"><ol class="onb-list num">${steps().map((s) => `<li><span>${s}</span></li>`).join('')}</ol>${snip ? `<pre class="code" tabindex="0">${esc(snip())}</pre><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(snip())}">${ico('copy', true)}<span>${t('onb.copy_this')}</span></button>` : ''}</div>`;
}
function sDone() {
  const i = S.instance;
  return `<h2 class="t-display" id="onb-t" tabindex="-1">${t('onb.all_set')}</h2>
  <p class="t-item" id="onb-d">${i.state === 'running' ? th('onb.is_running', { name: i.name }) : t('onb.model_ready')}${t('onb.from_here_you_can')}</p>
  <ol class="onb-list"><li>${ico('studio')}<span>${th('onb.start_and_stop_models_in')}</span></li><li>${ico('discover')}<span>${th('onb.go_to_models_to_switch')}</span></li><li>${ico('help')}<span>${th('onb.for_terms_you_dont_know')}</span></li></ol>`;
}
const BODY = [sWelcome, sHardware, sModel, sLocation, sPrepare, sChat, sConnect, sDone];

function canNext() {
  if (O.step === 2) return !!choice();
  if (O.step === 3) return !!(O.loc || S.settings?.library_root) && O.need < (S.hw?.volumes || []).reduce((a, v) => Math.max(a, v.free_gb), 0);
  if (O.step === 4) return !!S.run?.finished && S.run.plan.repo === choice()?.repo;
  if (O.step === 5) return running();
  return true;
}

/** Re-draws the dialog after a language change. */
export function relang() { if (dlg().open) render(); }

let shownStep = null;
export function render() {
  const last = O.step === NAMES.length - 1;
  const dir = shownStep == null || shownStep === O.step ? 0 : O.step > shownStep ? 1 : -1;
  dlg().innerHTML = `<div class="onb-in">
    <header class="onb-head"><div class="onb-brand">${ico('studio')}<span class="t-meta">${th('onb.step_of', { step: raw(O.step + 1), NAMES: raw(NAMES.length), step2: raw(NAMES[O.step]) })}</span></div>${dots()}<button class="btn btn-ghost sm" data-action="onb-skip">${t('onb.later')}</button></header>
    <div class="onb-body" id="onb-body">${BODY[O.step]()}</div>
    <footer class="onb-foot"><button class="btn btn-ghost" data-action="onb-back" ${O.step === 0 ? 'aria-disabled="true"' : ''}>${t('onb.back')}</button><button class="btn btn-primary" id="onb-next" data-action="${last ? 'onb-finish' : 'onb-next'}" ${canNext() ? '' : 'aria-disabled="true"'}>${last ? t('onb.done_open_plinth') : O.step === 0 ? t('onb.start') : t('onb.next')}</button></footer></div>`;
  // The step body follows the direction of travel; the dots and the buttons stay put.
  slideView($('#onb-body'), dir);
  shownStep = O.step;
  applyVars(dlg());
  $('#onb-t')?.focus({ preventScroll: true });
}

export function update(what) {
  if (!dlg().open) return;
  if (O.step === 2 && what === 'import') { const b = $('#onb-imp'); if (b) { b.innerHTML = importBar(S.importing); applyVars(b); } return; }
  if (O.step === 4 && ['run', 'instance'].includes(what)) {
    const r = $('#onb-run');
    // A tick that only moves a bar stays in place (issue #70); a step change redraws the step once.
    const busy = S.run && !S.run.finished && !S.run.error && !S.run.cancelled;
    if (r && what === 'run' && busy && patchRun(r, S.run, null)) { /* patched in place */ }
    else if (r) { r.innerHTML = runPart(); applyVars(r); }
    const n = $('#onb-next'); if (n) n.setAttribute('aria-disabled', String(!canNext()));
    if (canNext() && !O.auto) { O.auto = true; later(() => { if (dlg().open && O.step === 4) goStep(5); }, 1100); }
  } else if (O.step === 5 && ['chat', 'instance'].includes(what)) {
    const l = $('#onb-list');
    if (l && S.chat.messages.length && l.querySelectorAll('.msg').length === S.chat.messages.length) { l.lastElementChild.outerHTML = msgHtml(S.chat.messages.at(-1)); l.scrollTop = l.scrollHeight; $('#onb-stats').innerHTML = statsHtml(); if (!S.chat.busy) { const b = $('#onb-send'); b.dataset.action = 'onb-send'; b.className = 'btn btn-primary'; b.innerHTML = `${ico('send', true)}${t('common.send')}`; } }
    else { const keep = $('#onb-in')?.value; render(); if (keep) $('#onb-in').value = keep; }
    const n = $('#onb-next'); if (n) n.setAttribute('aria-disabled', String(!canNext()));
  } else if (O.step === 6 && what === 'instance') render();
}

async function pickRepo(repo) {
  if (!repo) throw new Error(t('models.this_model_wasnt_found_search'));
  const c = await live(repo);
  // A folder imported from another disk is read where it stays; when it cannot be found, say so instead of stalling.
  if (!c) throw new Error(t('models.this_model_wasnt_found_search'));
  const f = c.files[c.recommended];
  if (f.verdict.level === 'unsupported') return toast(t('onb.this_model_isnt_supported_yet'), 'error');
  await save({ choices: { model: { repo, file: f.name, engine: f.verdict.engine || c.engines[0] || 'llama_cpp' } } });
  await setCurrent({ repo, file: f.name, engine: f.verdict.engine || c.engines[0] || 'llama_cpp' });
  render();
}

export const actions = {
  // The first-run network line: use the suggested order, keep the current one, or run the check again.
  async 'onb-net-use'() {
    const rec = suggestion();
    if (!rec) return;
    markApplied();
    try { S.settings = await api.setSettings(patchOf(rec)); toast(t('netdiag.suggest.applied')); }
    catch (e) { toast(e.message, 'error'); }
    if (NET.report) await remember(NET.report);
    render();
  },
  async 'onb-net-keep'() { NET.kept = true; if (NET.report) await remember(NET.report); render(); },
  async 'onb-net-run'() { NET.busy = true; NET.error = null; render(); await runFirstCheck(); },
  'onb-next'(b) { if (!canNext()) return bad(b, O.step === 2 ? t('common.pick_a_model_first') : O.step === 4 ? t('onb.wait_for_preparation_to_finish') : O.step === 5 ? t('onb.the_model_isnt_running_yet_2') : t('onb.this_step_isnt_finished_yet')); goStep(O.step + 1); },
  'onb-back'() { if (O.step > 0) goStep(O.step - 1); },
  'onb-skip'() { closeDlg(dlg()); toast(t('onb.the_tutorial_is_paused_you'), 'info'); },
  async 'onb-finish'() { await save({ done: true, skipped: false, step: 0 }); closeDlg(dlg()); go('workspace'); toast(t('onb.welcome_to_plinth')); },
  'onb-pick'(b) { pickRepo(b.dataset.repo).catch((e) => toast(e.message, 'error')); },
  async 'onb-search'() {
    const q = $('#onb-q').value.trim(); if (!q) return bad($('#onb-q'));
    try { O.search = { list: await api.search(q) }; O.search.list.forEach((c) => S.cards.set(c.repo, c)); } catch (e) { O.search = { error: e.message }; }
    render(); $('#onb-q').value = q;
  },
  async 'onb-folder'() { const p = await api.pickFolder(); if (p) { O.imp = { path: p }; await scanImp(); } },
  // Every model a folder holds starts ticked; this flips the whole list, with the boxes ticking in place.
  'onb-imp-toggle'(b) {
    if (!O.imp?.candidates) return;
    const all = O.imp.candidates.map((c) => c.id);
    O.imp.selected = b.dataset.mode === 'all' ? all : [];
    setCandidateTicks(dlg(), O.imp.selected);
    const none = !O.imp.selected.length;
    b.dataset.mode = none ? 'all' : 'none';
    b.innerHTML = `${ico(none ? 'plus' : 'check', true)}${none ? t('models.select_all') : t('models.select_none')}`;
    const use = dlg().querySelector('[data-action="onb-import-use"]');
    if (use) use.setAttribute('aria-disabled', String(none));
  },
  async 'onb-import-use'() {
    if (S.importing) return;
    S.importing = { pct: 0, message: null }; update('import');
    let imported;
    try { imported = await api.importFolder(O.imp.path, true, O.imp.selected || []); } catch (e) { S.importing = null; update('import'); O.imp = { path: O.imp.path, error: e.message }; return render(); }
    S.importing = null;
    // The import can finish and still leave nothing to choose (its files vanished, the library went away): the step shows
    // that instead of waiting for a model that will never appear.
    try { await refresh(['library']); await pickRepo(imported.repo || O.imp.selected?.[0]); } catch (e) { O.imp = { path: O.imp.path, error: e.message }; return render(); }
  },
  async 'onb-loc'(b) { O.loc = b.dataset.path; S.settings = await api.setSettings({ library_root: O.loc }); render(); $(`[data-path="${CSS.escape(O.loc)}"]`)?.focus(); },
  async 'onb-run'(b) {
    try { await start('prepare_and_start'); const r = $('#onb-run'); r.innerHTML = runPart(); applyVars(r); } catch (e) { bad(b, e.message); }
  },
  async 'onb-suggest'(b) { if (await send(b.dataset.text)) render(); },
  async 'onb-send'() { const box = $('#onb-in'), v = box.value; if (!v.trim()) return bad(box); box.value = ''; if (await send(v)) { render(); $('#onb-in').focus(); } },
  'onb-stop'() { stopChat(); },
  'onb-guide'(b) { O.guide = b.dataset.g; render(); $(`[data-g="${O.guide}"]`)?.focus(); },
  // errors from the run view
  'prep-retry'() { actions['onb-run']($('#onb-run')); },
  'prep-pause'() { api.downloadPause(S.run.task_id, S.run.steps.download.state !== 'paused'); },
  'prep-cancel'() { api.downloadCancel(S.run.task_id); },
  'prep-focus-loc'() { goStep(3); },
};

async function scanImp() {
  try { const r = await api.importFolder(O.imp.path, false); O.imp = { ...r, path: O.imp.path, selected: (r.candidates || []).map((c) => c.id) }; } catch (e) { O.imp = { path: O.imp.path, error: e.message }; }
  render();
}

/** The ticks of the tutorial's import step (`#onb-imp`): the screen keeps which candidates will be imported. */
export function onChange(e) {
  const box = e.target;
  if (!box?.dataset?.imp || !O.imp?.candidates) return;
  const has = O.imp.selected.includes(box.dataset.imp);
  if (box.checked && !has) O.imp.selected.push(box.dataset.imp);
  if (!box.checked && has) O.imp.selected = O.imp.selected.filter((x) => x !== box.dataset.imp);
  const all = O.imp.selected.length === O.imp.candidates.length;
  const toggle = dlg().querySelector('[data-action="onb-imp-toggle"]');
  if (toggle) { toggle.dataset.mode = all ? 'none' : 'all'; toggle.innerHTML = `${ico(all ? 'check' : 'plus', true)}${all ? t('models.select_none') : t('models.select_all')}`; }
  dlg().querySelector('[data-action="onb-import-use"]')?.setAttribute('aria-disabled', String(!O.imp.selected.length));
}

export function onKey(e) {
  if (!dlg().open) return;
  if (e.key === 'Enter' && e.target.id === 'onb-in' && !e.shiftKey) { e.preventDefault(); actions['onb-send'](); }
  if (e.key === 'Enter' && e.target.id === 'onb-q') actions['onb-search']();
  if (e.key === 'Enter' && e.target.id === 'onb-path') { O.imp = { path: e.target.value.trim() }; scanImp(); }
  if (e.key === 'ArrowRight' && e.target.closest('.tabs')) { const tabs = $$('.tabs .tab', dlg()); const i = tabs.indexOf(e.target); tabs[(i + 1) % tabs.length]?.click(); }
  if (e.key === 'ArrowLeft' && e.target.closest('.tabs')) { const tabs = $$('.tabs .tab', dlg()); const i = tabs.indexOf(e.target); tabs[(i - 1 + tabs.length) % tabs.length]?.click(); }
}
