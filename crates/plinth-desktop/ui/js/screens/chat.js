// Chat: built-in chat test page. Streams from the running instance and shows speed and VRAM.
//
// Attachments (issue #239): a picture or a text file can be attached from the button, by dropping it on the card, or by
// pasting a picture. The file is read here, on this PC — nothing is uploaded — and the bytes go only to the local
// engine, through the gateway the chat has always used. js/attachments.js holds the rules (what a file is, how big it
// may be, what the chip says); this screen reads the file, keeps one copy in the message and asks the backend whether
// the running model can see (the same facts the library card shows).
import { $, esc, ico, bad, toast, gb, hint, errorBlock, redrawKeepFocus } from '../util.js';
import { S, running, applyChat } from '../store.js';
import { api, byokChanges } from '../api.js';
import { chatTarget } from './chat-target.mjs';
import { t, th, ta, lz, raw } from '../i18n.js';
import { ATTACH, IMAGE_EXT, TEXT_EXT, kindOf, problemOf, removeAt, sizeLabel, chipHtml, messageHtml, wire } from '../attachments.js';

import { compact, context, canCompact } from '../chat-context.js';
import { composing } from '../compose.js';
import { createByokRoundState } from './byok-rounds.mjs';

const el = () => $('[data-view=chat]');
const target = chatTarget(api);
const local = () => target.state.kind === 'local';
byokChanges.addEventListener('change', () => {
  dropParked(true);
  if (local()) return;
  forgetTurn();
  target.invalidate();
  if (el() && !el().hidden) render();
});

const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];
/** The chat settings as saved: no number means no limit from Plinth, and thinking is on unless switched off. */
const chatSet = () => S.settings?.chat || {};
/** What the chip and the message render with (attachments.js imports nothing). */
const h = { t, ico, esc, size: sizeLabel };
/** What the file picker offers: the same extensions js/attachments.js accepts. */
const ACCEPT = [...IMAGE_EXT, ...TEXT_EXT].map((e) => `.${e}`).join(',');
/** The text in the composer, kept across a redraw (attaching a file redraws the card, and the words must stay). */
let draft = '';
/** Per-chat draft/attachment revision counters and the active ordinary-send refusal recovery record. */
const editGenerations = new WeakMap();
function editGeneration(c) {
  let g = editGenerations.get(c);
  if (!g) { g = { draft: 0, attachments: 0 }; editGenerations.set(c, g); }
  return g;
}
let refusalRecovery = null;
/** Per-session pending/failed attachment entries, bounded reads and selection-order commits. Memory only. */
const ATTACH_READ_LIMIT = 2;
const attachSessions = new WeakMap();
function attachSession(c) {
  let st = attachSessions.get(c);
  if (!st) {
    st = { nextId: 1, nextOrder: 1, active: 0, inFlight: 0, entries: [], queue: [], orders: new WeakMap() };
    attachSessions.set(c, st);
  }
  return st;
}
/** True while any accepted-in-progress entry is still counted or any failed entry needs explicit removal. */
function attachBlocked(c) {
  const st = attachSessions.get(c);
  return !!st && (st.active > 0 || st.entries.length > 0);
}
/** Toast only for the same local session while its Chat view is actually visible; UI failure cannot break state flow. */
function notifyAttach(c, problem) {
  try {
    if (S.chat === c && local() && el() && !el().hidden) toast(t(problem.key, problem.params), 'error');
  } catch {}
}
/** Give pre-staged attachments earlier selection ordinals than new reads in this session. */
function ensureAttachmentOrders(c, st) {
  for (const att of c.attachments || []) {
    if (!st.orders.has(att)) st.orders.set(att, st.nextOrder++);
  }
}
/** Last remaining failed entry's real refusal reason, or null when none remain. */
function attachFailureProblem(st) {
  if (!st) return null;
  for (let i = st.entries.length - 1; i >= 0; i -= 1) {
    const entry = st.entries[i];
    if (entry.status === 'failed') {
      return entry.problem || { key: 'chat.attach_read_failed', params: { name: entry.name } };
    }
  }
  return null;
}
/** Release a bounded read slot once; a removed running entry releases its own slot immediately. */
function releaseAttachSlot(job, pump = true) {
  if (!job.slot) return;
  job.slot = false;
  job.st.inFlight = Math.max(0, job.st.inFlight - 1);
  if (pump && S.chat === job.c) pumpAttachQueue(job.c, job.st);
}
/** Start queued reads up to the per-session limit, skipping entries removed before they start. */
function pumpAttachQueue(c, st) {
  if (S.chat !== c) return;
  while (st.inFlight < ATTACH_READ_LIMIT && st.queue.length) {
    const job = st.queue.shift();
    if (job.entry.cancelled || !st.entries.includes(job.entry)) continue;
    job.slot = true;
    st.inFlight += 1;
    void runAttachmentJob(job).catch(() => {});
  }
}
/** Cancel a registered abortable read (FileReader) once; late callbacks stay inert. */
function abortAttachRead(job) {
  if (!job || !job.cancelRead) return;
  const cancel = job.cancelRead;
  job.cancelRead = null;
  try { cancel(); } catch {}
}
/** Cancel all attachment work for a cleared session: drop waiting Files, abort started readers, mark stale. */
function cancelAttachSession(c) {
  const st = attachSessions.get(c);
  if (!st) return;
  for (const job of st.queue) {
    job.file = null;
    job.entry = null;
  }
  st.queue.length = 0;
  for (const entry of st.entries) {
    entry.cancelled = true;
    const job = entry.job;
    if (job) {
      job.file = null;
      abortAttachRead(job);
      releaseAttachSlot(job, false);
    }
    entry.job = null;
    if (entry.counted) {
      entry.counted = false;
      st.active = Math.max(0, st.active - 1);
    }
  }
  st.entries.length = 0;
}
/** The model the capability answer belongs to: asking again on every redraw would be a loop, asking again for another
 *  model is the point. */
let capsFor = null;

/** Whether the running model can see, from the backend's own answer for this exact model. */
const vision = () => {
  const c = S.chat.caps;
  return !!(c?.vision && c.model && c.model === S.instance?.name);
};

/** Asks the backend for the running model's vision facts once per model (a start, a switch or a stop changes the key). */
function ensureCaps() {
  // the answer belongs to **this** start: a restart of the same model is another start, so its own answer is asked for
  // again (issue #282) — an answer of an instance that has stopped is never reused for the one that replaced it
  const key = `${S.instance?.state}|${S.instance?.name || ''}|${S.instance?.file || ''}|${S.instance?.started_ms || 0}`;
  if (capsFor === key) return;
  capsFor = key;
  S.chat.caps = null;
  api.chatCapabilities()
    .then((c) => {
      if (capsFor !== key) return;
      const changed = S.chat.caps?.model !== c.model || S.chat.caps?.vision !== c.vision;
      S.chat.caps = c;
      // The BYOK preview has no local-capability render consumer; keep the
      // validated local caps for returning local, but never redraw BYOK here.
      if (!local()) return;
      if (changed && el() && !el().hidden) render();
    })
    .catch(() => { if (capsFor === key) S.chat.caps = null; });
}

/** The refusals the backend answers a turn with before anything is sent (issue #282): a picture on a model that cannot
 *  see, a file this stage does not send, one too large, or too many of them. */
const REFUSAL_CODES = new Set(['chat_vision_required', 'chat_attachment_type', 'chat_attachment_size', 'chat_attachment_count']);

/** The backend's next-step buttons this screen owns. Other actions (View logs, Start it in Studio, Report)
 *  already have a global handler; without this mapping Retry is rendered with an action nobody handles. */
const ERROR_ACTIONS = { retry: 'chat-retry' };

/** A turn the backend refused: the message stays on screen (the conversation is not rewritten behind the person's
 *  back), but it is never sent again with the history — otherwise one refused picture would make every later plain
 *  text turn fail too — and its words come back to the box, so nothing typed is lost. The files stay on the refused
 *  message: putting them back in the composer would send them again with the next turn, which is the very thing that
 *  was just refused. Restoration is one-shot and only for an ordinary composer send whose chat, draft revision,
 *  attachment revision and input state (including an open composition) are unchanged; retry and example sends never
 *  establish a recovery record.
 *  Returns whether anything changed, so the caller redraws once. */
export function adoptRefusal(c) {
  const code = c?.error?.code;
  if (!code || !REFUSAL_CODES.has(code)) return false;
  const m = c.messages[c.messages.length - 2];
  if (!m || m.role !== 'user' || m.refused) return false;
  m.refused = true;
  const recovery = refusalRecovery && refusalRecovery.chat === c && refusalRecovery.user === m
    ? refusalRecovery
    : null;
  if (recovery) refusalRecovery = null;
  if (recovery && S.chat === c && m.content) {
    const g = editGeneration(c);
    const input = $('#chat-in');
    const imeOpen = !!input && composing(null, input);
    if (g.draft === recovery.draft && g.attachments === recovery.attachments && !imeOpen) draft = m.content;
  }
  return true;
}

/** The words in the composer, kept across a redraw. The page writes it through `onInput`; a test reads it here. */
export function draftText() { return draft; }

/** The chat whose ordinary-send refusal can still be restored, or null once consumed or cleared. Tests read it here. */
export function refusalRecoveryChat() { return refusalRecovery?.chat ?? null; }

/** One attachment of a message: the picture once (the same `data:` URL the request carries), or a file's text. */
function attachmentsHtml(m) {
  return m.attachments?.length ? `<div class="msg-attach">${m.attachments.map((a) => messageHtml(a, h)).join('')}</div>` : '';
}

export function msgHtml(m, i) {
  // The model's thinking streams before its answer (the event carries it as `thinking`, see store.js); it is shown as
  // plain text before the answer, quiet, and never mixed into what the conversation sends back.
  const think = m.thinking ? `<p class="think">${esc(m.thinking)}</p>` : '';
  // _new is set once, when the message is pushed: the bubble rises as it arrives, and a streamed patch never re-enters.
  if (m.role === 'system') {
    // A summary is local history. Only an explicit click copies its own text into the separate editable BYOK preview;
    // nothing is sent until the user reviews and confirms the host's native dialog.
    const pick = Number.isInteger(i)
      ? `<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chat-summary-byok" data-i="${i}" ${S.chat?.busy ? 'disabled' : ''}>${t('chat.summary_to_byok')}</button></div>`
      : '';
    return `<details class="msg assistant"><summary>${t('chat.summary')}</summary><p>${esc(m.content)}</p>${pick}</details>`;
  }
  const refused = m.refused ? `<p class="t-meta">${t('chat.turn_refused')}</p>` : '';
  return `<div class="msg ${m.role}${m.done === false ? ' live' : ''}${m._new ? ' enter' : ''}${m.refused ? ' refused' : ''}"><span class="who">${m.role === 'user' ? t('chat.you') : esc(m.model || S.instance.name || t('common.models'))}</span>${think}<p>${esc(m.content) || (m.done === false ? '<span class="caret"></span>' : '')}${m.done === false && m.content ? '<span class="caret"></span>' : ''}${m.cancelled ? t('chat.stopped') : ''}</p>${attachmentsHtml(m)}${refused}</div>`;
}

// Keep the global stats strip for onboarding only. Each desktop answer owns its footer.
export function replyHtml(m, i) {
  const bubble = msgHtml(m, i);
  if (m.role !== 'assistant') return bubble;
  const s = m.stats || {};
  const number = (v, digits, unit) => Number.isFinite(v) ? `${v.toFixed(digits)} ${unit}` : '—';
  const approx = (v, digits, unit) => Number.isFinite(v) && v > 0 ? '≈ ' + number(v, digits, unit) : '—';
  const speed = s.decode_tps == null ? approx(s.tok_s, 2, 'token/s') : number(s.decode_tps, 2, 'token/s');
  const generated = s.completion_tokens == null ? approx(s.tokens, 0, 'token') : number(s.completion_tokens, 0, 'token');
  const metrics = [
    [t('chat.ttft'), number(s.ttft_ms, 3, 'ms')],
    [t('chat.total'), number(s.total_tokens, 0, 'token')],
    [t('chat.prefill'), number(s.prefill_tps, 2, 'token/s')],
    [t('chat.decode'), speed],
    [t('chat.generated'), generated],
  ];
  const estimated = speed.startsWith('≈') || generated.startsWith('≈');
  const label = !m.done ? t('common.generating') : estimated ? t('chat.approx') : t('studio.measured');
  const footer = !m.stats || metrics.every(([,v]) => v === '—')
    ? (m.done ? t('chat.unavailable') : t('common.generating'))
    : `<span class="badge ${estimated ? 'mist' : 'sage'} plain">${label}</span>${metrics.map(([k, v]) => `<span>${k} <strong>${v}</strong></span>`).join('')}`;
  return `<div class="reply-block">${bubble}<div class="reply-stats" aria-label="${ta('chat.reply_stats')}" title="${ta('chat.stats_note')}">${footer}</div></div>`;
}

export function statsHtml() {
  const s = S.chat.stats, i = S.instance;
  return `<div class="chat-stats" aria-label="${ta('chat.status')}">
    <span class="chip">${ico('clock', true)}${th('chat.speed_tok_s', { tok_s: raw(s ? s.tok_s.toFixed(1) : '—') })} ${hint('toks', '?')}</span>
    <span class="chip">${ico('gpu', true)}${th('chat.vram_gb', { vram_mb: raw(gb((s?.vram_mb ?? i.vram_mb ?? 0) / 1024, 2)) })}</span>
    <span class="chip">${ico('terminal', true)}${th('chat.wrote_tokens', { tokens: raw(s?.tokens ?? 0) })}</span></div>`;
}

/** One pending or failed attachment row; a failed row renders its own stored refusal reason. */
function attachEntryHtml(e) {
  const failed = e.status === 'failed';
  const problem = failed ? (e.problem || { key: 'chat.attach_read_failed', params: { name: e.name } }) : null;
  const label = failed
    ? t(problem.key, problem.params)
    : t('chat.attach_reading_named', { name: e.name });
  return `<li class="attach-chip ${failed ? 'attach-failed' : 'attach-reading'}"><span class="attach-glyph">${ico('file', true)}</span><span class="attach-text"><span class="attach-name" title="${esc(e.name)}">${esc(e.name)}</span><span class="t-meta">${esc(label)}</span></span><button type="button" class="icon-btn attach-remove" data-action="chat-attach-entry-remove" data-id="${e.id}" aria-label="${esc(t('chat.attach_remove_named', { name: e.name }))}">${ico('close', true)}</button></li>`;
}
/** Chips, synchronous read placeholders/failed rows, the reading status and the persistent refusal. */
function attachmentAreaHtml(c) {
  const atts = c.attachments || [];
  const st = attachSessions.get(c);
  const entries = st ? st.entries.slice() : [];
  const rows = `${atts.map((a, i) => chipHtml(a, i, h)).join('')}${entries.map(attachEntryHtml).join('')}`;
  const list = rows ? `<ul class="attach-list" aria-label="${ta('chat.attachments')}">${rows}</ul>` : '';
  const reading = st && st.active > 0
    ? `<p class="t-meta attach-reading" role="status">${ico('clock', true)}<span>${esc(t('chat.attach_reading'))}</span></p>`
    : '';
  // The refusal stays on screen while any failed entry remains; removal recomputes the remaining failure.
  const err = c.attachError ? `<p class="attach-error" role="alert">${ico('warning', true)}<span>${esc(t(c.attachError.key, c.attachError.params))}</span></p>` : '';
  return `${list}${reading}${err}`;
}
/** Patch only the attachment area/space/controls, never textarea/draft/focus; a DOM refresh error cannot strand state. */
function refreshAttachments(c) {
  if (S.chat !== c || !local()) return;
  try {
    if (!el() || el().hidden) return;
    const area = $('#chat-attach-area');
    if (area) area.innerHTML = attachmentAreaHtml(c);
    const space = $('#chat-space');
    if (space) space.innerHTML = spaceHtml();
    const locked = attachBlocked(c);
    const send = $('#chat-send');
    if (send && send.dataset?.action === 'chat-send') {
      if (locked) {
        send.disabled = true;
        send.setAttribute?.('aria-disabled', 'true');
      } else {
        send.disabled = false;
        if (running()) send.removeAttribute?.('aria-disabled');
        else send.setAttribute?.('aria-disabled', 'true');
      }
    }
    const suggests = el().querySelectorAll?.('[data-action="chat-suggest"]');
    if (suggests) suggests.forEach((button) => { button.disabled = locked || !running() || c.busy; });
  } catch {}
}
/** The composer's own row: the attach button, the preview chips, the refusal in words, and the field. */
function composerHtml(on) {
  const c = S.chat;
  const locked = attachBlocked(c);
  return `<div id="chat-attach-area">${attachmentAreaHtml(c)}</div>
    <div class="composer">
      <input type="file" id="chat-file" hidden multiple accept="${esc(ACCEPT)}">
      <button type="button" class="icon-btn" data-action="chat-attach" aria-label="${ta('chat.attach_a_file')}" title="${ta('chat.attach_a_file')}" ${on ? '' : 'aria-disabled="true"'}>${ico('attach')}</button>
      <textarea class="input" id="chat-in" rows="2" placeholder="${ta('chat.type_here_enter_sends_shift')}" aria-label="${ta('common.type_a_message')}" ${on ? '' : 'disabled'}>${esc(draft)}</textarea>
      ${c.busy ? `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>` : `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${on && !locked ? '' : 'aria-disabled="true"'} ${locked ? 'disabled' : ''}>${ico('send', true)}${t('common.send')}</button>`}
    </div>`;
}

const modelKey = () => JSON.stringify([S.instance?.alias, S.instance?.file, S.instance?.pid, S.instance?.started_ms]);
function spaceHtml() {
  const c = S.chat;
  const same = !c.modelKey || c.modelKey === modelKey();
  const pendingFiles = !!c.attachments?.length || attachBlocked(c);
  const info = context(same ? c.messages : [], S.instance.ctx, draft);
  const n = v => raw(v ?? '—');
  return `<p class="t-meta">${th('chat.space_line', { used: n((info.estimated ? '≈' : '') + (info.used ?? '—')), max: n(info.max), left: n(info.left) })}</p>
    ${info.warn ? `<p class="t-item">${t('chat.space_warn')}</p>` : ''}
    ${c.summary ? `<p role="status">${esc(c.progress || '')}</p>` : ''}
    ${c.summaryError ? `<p role="alert">${t(c.summaryError)}</p>` : ''}
    ${pendingFiles ? `<p role="status">${t('chat.compact_files')}</p>` : ''}
    ${same && canCompact(c.messages) ? `<button class="btn btn-pebble sm" data-action="chat-compact" ${pendingFiles || c.busy || !info.max ? 'disabled' : ''}>${t('chat.compact')}</button>` : ''}`;
}

// External drafts and answers never enter local chat history or settings.
let external = { text: '' };
// Future optional host metadata is normalized here. Old hosts returning a
// plain string stay unmarked; only the exact finishReason value "length"
// maps to the internal boolean. Old simulated truncated flags are ignored.
function normalizeReplyResult(result) {
  if (result && typeof result === 'object' && typeof result.answer === 'string') {
    return { answer: result.answer, truncated: result.finishReason === 'length' };
  }
  return { answer: result, truncated: false };
}
// Purely local, in-memory two-round context selection and per-round preview.
// It holds no ticket, reply, local Chat message list, attachment, or system text.
const byokRounds = createByokRoundState();
const byokTargetKey = () => target.state.kind === 'verified'
  ? JSON.stringify([target.state.keyRef, target.state.baseUrl, target.state.model])
  : null;
function syncByokTarget() {
  // A recheck of the same profile passes through `checking`; keep completed local
  // rounds until the new target is verified or the check fails, then bind/clear.
  if (target.state.kind === 'checking') return;
  byokRounds.setTarget(byokTargetKey());
}
function roundPreviewHtml(text) {
  // HTML ignores one LF immediately after a <pre> start tag. CR, LF, and CRLF
  // all normalize to that leading LF, so prefix one extra LF for any of them.
  const leadingLf = text.startsWith('\n') || text.startsWith('\r') ? '\n' : '';
  return `<pre class="round-preview" id="byok-round-preview-text" role="region" tabindex="0" aria-label="${esc(t('chat.turn_text'))}">${leadingLf}${esc(text)}</pre>`;
}

function removeRoundPreview() {
  $('#byok-round-preview-text')?.remove();
  $('#byok-round-cr-hint')?.remove();
}

function explainRounds() {
  const rounds = byokRounds.state;
  const previous = rounds.previousRound;
  const current = byokRounds.isCurrentPreview(rounds.preview) ? rounds.preview : null;
  const previousTruncated = rounds.includePrevious && previous && previous.truncated === true
    ? `<p class="t-meta" role="status" id="byok-round-truncated">${esc(t('chat.round_truncated'))}</p>`
    : '';
  const crHint = current && current.text.includes('\r')
    ? `<p class="t-meta" id="byok-round-cr-hint" role="note">${esc(t('chat.round_cr_display_hint'))}</p>`
    : '';
  return `<p class="t-meta">${esc(t('chat.round_default_no_history'))}</p>
    ${previous ? `<p class="t-meta">${esc(t('chat.round_previous_available'))}</p>` : ''}
    ${previousTruncated}
    <p class="t-meta" id="byok-round-guidance" role="status"></p>
    ${crHint}
    ${current ? roundPreviewHtml(current.text) : ''}`;
}
// Unsent text from an idle verified preview, parked only across a Chat panel navigation
// in this window. It holds no ticket or reply and must re-verify the same profile.
// Text whose outcome may already have left the app (or is unknown) keeps its existing
// warning instead of returning as an unsent draft. Cancel-before-handoff, stale and
// unverified results are definitely unsent on their own, but keep the earlier warning
// when the same draft already had a MAYBE_SENT or prior-uncertain outcome.
const MAYBE_SENT = new Set(['chat.turn_stopped', 'chat.turn_discarded', 'chat.turn_failed']);
// Set only when the same external draft previously had a MAYBE_SENT outcome and a new
// confirmation for it was cancelled before handoff. Kept as a state key (like the
// caution statuses above) so no wording is guessed from the draft text.
const CANCELLED_AFTER_UNCERTAIN = 'chat.byok_cancelled_after_uncertain';
// Earlier possible-sent / duplicate-charge guidance kept beside a later pre-handoff
// stale/unverified reason without replacing that current reason.
const PRIOR_UNCERTAIN = 'chat.byok_prior_uncertain';
let parked = null;
let parkedEpoch = 0;
// Content-free identity tag for pending cancel callbacks. Module-level factories receive
// only empty marker values and return callbacks whose lexical scope has no draft/stopped body.
const CANCEL_MARK = Symbol('byokCancelMark');
function attachCancelMark(holder, mark) {
  Object.defineProperty(holder, CANCEL_MARK, { value: mark, configurable: true, enumerable: false });
  return mark;
}
function reuseCancelMark(holder) {
  const existing = holder[CANCEL_MARK];
  return existing !== undefined ? existing : attachCancelMark(holder, {});
}
function reuseDraftCancelMark(holder) {
  const mark = reuseCancelMark(holder);
  mark.draft = true;
  return mark;
}
function cancelMarkOf(holder) {
  return holder ? holder[CANCEL_MARK] : undefined;
}
function ignoreCancelError() {}
function cancelStopReceipt(mark) {
  return (handed) => {
    if (cancelMarkOf(external) !== mark) return;
    if (!handed) {
      external.status = (external.sources && external.sources.length) ? CANCELLED_AFTER_UNCERTAIN : 'chat.turn_cancelled';
      updateTurnStatusOnly();
    }
  };
}
function cancelDraftReceipt(draftMark) {
  return (handed) => {
    let state = null;
    if (cancelMarkOf(parked) === draftMark) {
      state = parked;
    } else if (!parked && cancelMarkOf(external) === draftMark) {
      state = external;
    } else {
      return;
    }
    if (!handed) {
      state.status = state.sources && state.sources.length ? CANCELLED_AFTER_UNCERTAIN : null;
      if (!state.sources && state.tokenWarning) delete state.tokenWarning;
    } else {
      state.status = 'chat.turn_stopped';
    }
    if (state === external) updateTurnStatusOnly();
  };
}
// Page-local, in-memory only explicit-Review intent counter. Allocated once per
// valid Review before its first await; never sent to the host, persisted or clocked.
let reviewSeq = 0;
// A pending summary-preview choice stays in memory only; it never holds or renders the parked draft text.
let summaryReplace = null;
// A summary preview protects the parked draft/status until the same target verifies or the user consumes it.
let summaryProtected = null;
let summaryCheck = null;
function dropParked(redraw = false, keepTransferred = false) {
  parked = null;
  parkedEpoch++;
  if (!keepTransferred) {
    if (external.sources) delete external.sources;
    if (external.tokenWarning) delete external.tokenWarning;
  }
  summaryProtected = null;
  summaryCheck = null;
  if (summaryReplace) {
    summaryReplace = null;
    if (redraw && local() && el() && !el().hidden) render();
  }
}
function cautionStatus(status) {
  return MAYBE_SENT.has(status) || status === CANCELLED_AFTER_UNCERTAIN ? status : null;
}
function hasPriorUncertain(state) {
  return !!state && (((state.sources && state.sources.length) || 0) > 0 || cautionStatus(state.status) !== null);
}
function showPriorWarning(state) {
  return !!state && ((state.sources && state.sources.length) || 0) > 0 &&
    !MAYBE_SENT.has(state.status) && state.status !== CANCELLED_AFTER_UNCERTAIN;
}
function statusIndependent(state) {
  return !!state && state.tokenWarning !== true && state.status !== CANCELLED_AFTER_UNCERTAIN &&
    cautionStatus(state.status) !== null;
}
function appendHard(sources) {
  if (sources.length && sources[sources.length - 1].kind === 'hard') return sources;
  return collapseSources(sources.concat([{ kind: 'hard' }]));
}
function stateSources(state) {
  const out = state && state.sources ? state.sources.slice() : [];
  if (statusIndependent(state)) return appendHard(out);
  if (state && state.status === CANCELLED_AFTER_UNCERTAIN && !out.length) return appendHard(out);
  return out;
}
function collapseSources(list) {
  let lastHard = -1;
  for (let i = 0; i < list.length; i += 1) if (list[i].kind === 'hard') lastHard = i;
  return list.filter((source, i) => source.kind !== 'hard' || i === lastHard);
}
function sameParked(state, draft) {
  return !!draft && state.kind === 'verified' &&
    state.keyRef === draft.keyRef && state.baseUrl === draft.baseUrl && state.model === draft.model;
}
function forgetTurn() {
  // Any leave/recheck retires the local preview and explicit selection; a later
  // verified preview must opt in and render a fresh snapshot again.
  byokRounds.setIncludePrevious(false);
  byokRounds.invalidatePreview();
  const old = external;
  external = { text: '' };
  const canceling = old.id ? api.cancelTurn(old.id).catch(() => true) : null;
  return canceling;
}

export function destroy() {
  summaryReplace = null;
  summaryCheck = null;
  let newToken = null;
  const inheritedDraftMark = cancelMarkOf(external)?.draft === true ? cancelMarkOf(external) : null;
  if (target.state.kind === 'verified') {
    const state = target.state;
    const busy = external.busy === true;
    const possibleSent = busy && !!external.id;
    const sources = external.sources ? external.sources.slice() : [];
    const priorOnly = busy && !external.id &&
      (sources.length > 0 || cautionStatus(external.status) !== null || external.tokenWarning === true);
    const keep = possibleSent || priorOnly ||
      (!busy && (external.text || cautionStatus(external.status) || sources.length > 0 || external.tokenWarning === true));
    if (keep) {
      let parkedSources = sources;
      if (possibleSent) {
        newToken = { kind: 'token' };
        parkedSources = sources.concat([newToken]);
      }
      parked = {
        keyRef: state.keyRef, baseUrl: state.baseUrl, model: state.model,
        text: possibleSent || priorOnly ? '' : external.text,
        status: possibleSent ? 'chat.turn_stopped' : priorOnly ? null : cautionStatus(external.status),
        ...(parkedSources.length ? { sources: parkedSources } : {}),
        ...((possibleSent || (!priorOnly && external.tokenWarning === true)) ? { tokenWarning: true } : {}),
      };
      if (inheritedDraftMark) attachCancelMark(parked, inheritedDraftMark);
    } else {
      parked = null;
    }
    parkedEpoch++;
  }
  const canceling = forgetTurn();
  if (newToken && canceling) {
    void canceling.then((handed) => {
      applyCancelReceipt(newToken, handed !== false);
    }).catch(() => {
      applyCancelReceipt(newToken, true);
    });
  }
  if (!local()) el()?.replaceChildren?.();
  target.local();
}

function cancelTurn() {
  const old = external;
  if (!old.busy) return;
  const sources = old.sources ? old.sources.slice() : [];
  const prior = sources.length > 0;
  const stopped = external = {
    text: old.text,
    status: old.id ? 'chat.turn_stopped' : (prior ? CANCELLED_AFTER_UNCERTAIN : 'chat.turn_cancelled'),
    ...(sources.length ? { sources } : {}),
  };
  const stopMark = attachCancelMark(stopped, {});
  // Keep the editable draft and explicit actions available without waiting for
  // the cancel RPC to settle. A ticket-bearing Stop is conservatively marked as
  // possibly handed until a background receipt proves pre-handoff cancellation.
  render();
  if (old.id) {
    void api.cancelTurn(old.id).then(cancelStopReceipt(stopMark)).catch(ignoreCancelError);
  }
}

function applySourceRemoval(state, token, unknown, isParked) {
  const idx = state.sources ? state.sources.indexOf(token) : -1;
  if (idx < 0) return false;
  const wasLatest = idx === state.sources.length - 1;
  if (unknown) {
    state.sources.splice(idx, 1, { kind: 'hard' });
    state.sources = collapseSources(state.sources);
    return true;
  }
  state.sources.splice(idx, 1);
  if (!state.sources.length) delete state.sources;
  const remaining = state.sources ? state.sources.length : 0;
  if (state.tokenWarning === true) {
    if (!remaining) {
      delete state.tokenWarning;
      if (isParked && !state.text) return 'clear-parked';
      state.status = null;
    } else if (wasLatest) {
      state.status = CANCELLED_AFTER_UNCERTAIN;
    } else {
      state.status = 'chat.turn_stopped';
    }
  } else if (state.status === CANCELLED_AFTER_UNCERTAIN && !remaining) {
    state.status = state.text ? 'chat.turn_cancelled' : null;
    if (isParked && !state.status && !state.text) return 'clear-parked';
  }
  return true;
}

function applyCancelReceipt(token, unknown) {
  let externalChanged = false;
  let parkedChanged = false;
  if (parked && parked.sources && parked.sources.includes(token)) {
    const result = applySourceRemoval(parked, token, unknown, true);
    if (result === 'clear-parked') {
      parked = null;
      parkedEpoch++;
      parkedChanged = true;
    } else if (result) {
      parkedChanged = true;
    }
  }
  if (external.sources && external.sources.includes(token)) {
    const beforeStatus = external.status;
    const beforePrior = showPriorWarning(external);
    applySourceRemoval(external, token, unknown, false);
    externalChanged = beforeStatus !== external.status || beforePrior !== showPriorWarning(external);
  }
  if (externalChanged) updateTurnStatusOnly();
  if (parkedChanged && summaryReplace?.target && local() && el() && !el().hidden) render();
}

function validTurnVersion(value) {
  // NEEDS_BACKEND_ALIGNMENT: byok_get_turn_version must return the instance-bound
  // slot version as an opaque non-empty string. Treat it opaquely: never parse,
  // compare, display, persist, log or put it in text/messages.
  return typeof value === 'string' && value.length > 0;
}

function settleReviewNotSent(draftText, prior, job = null) {
  // Retire only the exact active pre-prepare job (or an idle current draft when
  // the interface premise is missing); keep draft and prior possible-send warning,
  // restore editable controls and never retry/review automatically.
  if (job !== null && external !== job) return false;
  if (target.state.kind !== 'verified' || (external.busy === true && job === null)) return false;
  const sources = stateSources(job || external);
  external = {
    text: draftText,
    busy: false,
    status: 'chat.turn_not_sent',
    ...(sources.length ? { sources } : {}),
  };
  render();
  return true;
}

async function reviewTurn() {
  const profile = target.state;
  // Keep the selected/edited draft, not the DOM textarea value: browsers normalize CR/CRLF
  // line endings in a textarea for display, which must not silently rewrite an untouched draft.
  const draftText = external.text;
  if (profile.kind !== 'verified' || external.busy || !draftText?.trim() || !profile.displayUrl.startsWith('https://')) return;
  syncByokTarget();
  if (byokRounds.state.draft !== draftText) byokRounds.editDraft(draftText);
  let snapshot = byokRounds.state.preview;
  if (!byokRounds.isCurrentPreview(snapshot)) snapshot = null;
  if (!snapshot) {
    // Selecting a previous round (or editing its draft/target) needs an explicit fresh
    // round preview before the host receives the single-send request. The no-history
    // default keeps the existing one-click review flow.
    if (byokRounds.state.includePrevious) {
      // Keep the current input, hints and risk/status warnings in place; clear only a
      // stale preview node and point to the existing explicit-preview action.
      removeRoundPreview();
      const guidance = $('#byok-round-guidance');
      if (guidance) guidance.textContent = t('chat.round_preview');
      return;
    }
    try { snapshot = byokRounds.previewRound(); } catch { render(); return; }
  }
  const text = snapshot.text;
  const sources = stateSources(external);
  const prior = hasPriorUncertain(external);
  // INTERFACE PREMISE (evidence candidate; api.js candidate adds both wrappers,
  // official host wiring pending):
  //   api.byokTurnVersion() -> byok_get_turn_version -> instance-bound opaque string
  //   api.prepareTurnConditional(keyRef, text, expectedVersionString) ->
  //     byok_prepare_turn with field expectedVersion; ticket id only on version match.
  // expectedVersion is for host turn-state CAS only and must not enter the HTTPS
  // provider request envelope, text, messages, UI or logs. Missing wrappers fail closed
  // here and never fall back to legacy unconditional api.prepareTurn.
  if (typeof api.byokTurnVersion !== 'function' || typeof api.prepareTurnConditional !== 'function') {
    settleReviewNotSent(draftText, prior);
    return;
  }
  const job = external = {
    text: draftText,
    busy: true,
    status: 'chat.turn_wait',
    seq: ++reviewSeq,
    ...(sources.length ? { sources } : {}),
  };
  const same = () => job === external && target.state === profile && byokRounds.isCurrentPreview(snapshot);
  render();
  // Capture the textarea that is actually active after the busy render replaced
  // the clicked node; the old pre-render node is detached and can never match.
  const box = $('#byok-text');
  try {
    const version = await api.byokTurnVersion();
    if (job !== external || target.state !== profile || !byokRounds.isCurrentPreview(snapshot)) return;
    // First await complete: recheck the active box/composition/snapshot before any prepare.
    if (composing(null, box)) {
      if (!box?.addEventListener) { settleReviewNotSent(draftText, prior, job); return; }
      const settleAfterComposition = () => {
        if (!same()) return;
        settleReviewNotSent(draftText, prior, job);
      };
      box.addEventListener('compositionend', settleAfterComposition, { once: true });
      return;
    }
    if (!box || $('#byok-text') !== box || !validTurnVersion(version)) {
      settleReviewNotSent(draftText, prior, job);
      return;
    }
    // Conditional prepare: expectedVersion is the opaque string read above, bound
    // to this turn host instance; it stays out of text/HTTPS payloads and UI.
    const id = await api.prepareTurnConditional(profile.keyRef, text, version);
    if (!same()) {
      // A late prepare for a retired intent cleans only its own ticket; it never
      // waits on, cancels, or rewrites any newer intent or target.
      void api.cancelTurn(id).catch(() => {});
      return;
    }
    job.id = id;
    // Only the host's native question can authorize the immutable snapshot.
    const reply = normalizeReplyResult(await api.reviewTurn(id));
    if (!same()) return;
    byokRounds.completeRound(snapshot, reply.answer, reply.truncated);
    external = { text: '', answer: reply.answer, status: 'chat.turn_reply', ...(reply.truncated ? { truncated: true } : {}) };
  } catch (e) {
    if (!same()) return;
    const staleBeforeTicket = e?.raw === 'byok_stale' && job.id == null;
    const remainingSources = job.sources ? job.sources.slice() : [];
    const stillPrior = remainingSources.length > 0;
    const status = e?.raw === 'byok_cancelled' ? (stillPrior ? CANCELLED_AFTER_UNCERTAIN : 'chat.turn_cancelled')
      : e?.raw === 'byok_after_handoff' ? 'chat.turn_discarded'
      : e?.raw === 'byok_caller_unverified' ? 'chat.turn_unverified'
      : e?.raw === 'byok_stale' ? (staleBeforeTicket ? 'chat.turn_not_sent' : 'chat.turn_stale')
      : job.id == null ? 'chat.turn_not_sent' : 'chat.turn_failed';
    // STALE with no ticket is definite not-sent: no confirmation dialog opened and no
    // POST was handed off. Reuse the existing not-sent copy; do not call every STALE a
    // version conflict. STALE after a ticket keeps chat.turn_stale; priorPossibleSend
    // warning remains separate; no automatic retry.
    external = {
      text: draftText, status,
      ...(remainingSources.length ? { sources: remainingSources } : {}),
    };
  }
  if (target.state === profile) render();
}

function turnStatusText(state) {
  return [state.status ? t(state.status) : '', showPriorWarning(state) ? t(PRIOR_UNCERTAIN) : '']
    .filter(Boolean).join(' ');
}

function findTurnStatus(root) {
  if (!root || typeof root.querySelector !== 'function') return null;
  const marked = root.querySelector('[data-byok-turn-status="turn"]');
  if (marked) return marked;
  const review = root.querySelector('#byok-review');
  const sibling = review?.nextElementSibling;
  if (sibling && sibling.tagName === 'P' && sibling.id === ''
    && sibling.getAttribute?.('role') === 'status') {
    sibling.setAttribute?.('data-byok-turn-status', 'turn');
    return sibling;
  }
  return null;
}

function updateTurnStatusOnly() {
  const text = turnStatusText(external);
  const root = el();
  if (!root || typeof root.querySelector !== 'function') return false;
  let status = findTurnStatus(root);
  if (status) {
    status.textContent = text;
    return true;
  }
  // Missing status: repair beside the existing review control inside this exact
  // Chat root only; never query document-global nodes or rebuild active controls.
  const review = root.querySelector('#byok-review');
  const parent = review?.parentNode;
  if (!review || !parent || typeof parent.insertBefore !== 'function') {
    const active = document.activeElement;
    if (!(active && el()?.contains?.(active))) render();
    return false;
  }
  status = document.createElement('p');
  status.setAttribute?.('role', 'status');
  status.setAttribute?.('data-byok-turn-status', 'turn');
  status.textContent = text;
  parent.insertBefore(status, review.nextSibling || null);
  return true;
}

function turnHtml(url) {
  if (!url.startsWith('https://')) return `<p>${t('chat.turn_https')}</p>`;
  const { busy, status, answer, truncated } = external;
  const prior = showPriorWarning(external);
  const truncatedNote = truncated === true
    ? `<p class="t-meta" role="status" id="byok-turn-truncated">${esc(t('chat.turn_truncated'))}</p>`
    : '';
  const rounds = byokRounds.state;
  const previous = rounds.previousRound;
  const pick = previous
    ? `<label><input type="checkbox" id="byok-use-previous" ${rounds.includePrevious ? 'checked' : ''} ${busy ? 'disabled' : ''}> ${esc(t('chat.round_include_previous'))}</label>`
    : '';
  const preview = `<button type="button" class="btn btn-outline sm" id="byok-round-preview" ${busy || !rounds.canPreview ? 'disabled' : ''}>${t('chat.round_preview')}</button>`;
  return `<label>${esc(t('chat.turn_text'))}
      <textarea class="input" id="byok-text" rows="6" autocomplete="off" spellcheck="false" ${busy ? 'readonly' : ''}></textarea>
    </label>
    ${pick}
    ${preview}
    <button type="button" class="btn btn-primary" id="byok-review">${t(busy ? 'chat.turn_stop' : 'chat.turn_review')}</button>
    <p role="status" data-byok-turn-status="turn">${[status ? t(status) : '', prior ? t(PRIOR_UNCERTAIN) : ''].filter(Boolean).join(' ')}</p>
    ${truncatedNote}
    ${answer == null ? '' : `<div class="msg assistant"><p>${esc(answer)}</p></div>`}`;
}

function renderPreview() {
  syncByokTarget();
  const renderTargetKey = byokTargetKey();
  const renderExternal = external;
  const { kind, displayUrl, model } = target.state;
  const label = { checking: 'chat.target_checking', missing: 'chat.target_missing',
    repair: 'chat.target_repair', failed: 'chat.target_failed', unavailable: 'chat.target_failed',
    verified: 'chat.target_verified' }[kind];
  redrawKeepFocus(el(), () => {
    el().innerHTML = `
      <div class="page-head"><h1 class="t-display" id="h-chat" tabindex="-1">${t('common.chat')}</h1></div>
      <section class="card">
        <h2 class="t-card">${t('chat.target_preview')}</h2>
        ${kind === 'verified' ? `<div class="msg"><p><bdi>${esc(model)}</bdi></p><p dir="ltr">${esc(displayUrl)}/chat/completions</p></div>` : ''}
        <p role="status">${kind === 'verified' && !displayUrl.startsWith('https://') ? '' : t(label)}</p>
        ${kind === 'verified' ? turnHtml(displayUrl) : ''}
        ${kind === 'verified' ? explainRounds() : ''}
        <div class="chips">
          <button class="btn btn-primary" data-action="chat-local">${t('chat.target_return')}</button>
          ${kind === 'checking' ? '' : `<button class="btn btn-outline" data-action="chat-byok">${t('chat.target_retry')}</button>`}
        </div>
      </section>`;
    const box = $('#byok-text');
    if (box) {
      box.value = external.text;
      // Until this exact box, its draft owner and the verified target are all still current,
      // events from an older redraw must not touch the shared draft or the new preview.
      const live = () => target.state.kind === 'verified' && byokTargetKey() === renderTargetKey
        && external === renderExternal && $('#byok-text') === box;
      const syncDraft = () => {
        if (!live()) return;
        if (box.value === external.text) return;
        external.text = box.value;
        if (cancelMarkOf(external)?.draft === true) delete external[CANCEL_MARK];
        const had = !!byokRounds.state.preview;
        const changed = byokRounds.editDraft(external.text);
        // Only a committed text change invalidates the shown preview; keep focus/caret in the box.
        if (had && changed) removeRoundPreview();
        // Keep the current explicit-preview button's real disabled state in sync without replacing nodes.
        const previewButton = $('#byok-round-preview');
        if (previewButton) previewButton.disabled = external.busy || !byokRounds.state.canPreview;
        const guidance = $('#byok-round-guidance');
        if (guidance) guidance.textContent = '';
      };
      box.addEventListener('input', (e) => {
        if (!live()) return;
        if (external.busy) { void cancelTurn(); return; }
        if (composing(e, box)) return;
        syncDraft();
      });
      box.addEventListener('compositionend', () => {
        if (!live()) return;
        if (external.busy) return;
        syncDraft();
      });
      const usePrevious = $('#byok-use-previous');
      if (usePrevious) usePrevious.addEventListener('change', () => {
        if (!live()) return;
        const previous = byokRounds.state.previousRound;
        if (composing(null, box)) {
          const changed = usePrevious.checked && previous
            ? byokRounds.setIncludePrevious(true, previous.id)
            : byokRounds.setIncludePrevious(false);
          if (changed) {
            removeRoundPreview();
            if (!byokRounds.state.includePrevious) $('#byok-round-truncated')?.remove();
          }
          const guidance = $('#byok-round-guidance');
          if (guidance) guidance.textContent = '';
          return;
        }
        if (usePrevious.checked && previous) {
          byokRounds.setIncludePrevious(true, previous.id);
          try { byokRounds.editDraft(external.text); byokRounds.previewRound(); } catch { /* empty draft */ }
        } else {
          byokRounds.setIncludePrevious(false);
        }
        renderPreview();
      });
      const roundPreview = $('#byok-round-preview');
      if (roundPreview) roundPreview.addEventListener('click', () => {
        if (!live() || external.busy || composing(null, box)) return;
        try {
          byokRounds.editDraft(external.text);
          byokRounds.previewRound();
        } catch { /* empty/invalid draft */ }
        renderPreview();
      });
      $('#byok-review').addEventListener('click', () => {
        if (!live()) return;
        if (external.busy) return cancelTurn();
        if (composing(null, box)) return;
        return reviewTurn();
      });
    }
  });
}

export function render() {
  if (!local()) return renderPreview();
  const c = S.chat, on = running(), i = S.instance;
  if (on) ensureCaps();
  else { capsFor = null; c.caps = null; }
  const known = on && c.caps?.model === i.name && !!c.caps;
  const expanded = $('#chat-settings')?.open;
  const badge = (enabled, pending = false) => `<span class="badge ${enabled ? 'sage' : 'mist'} plain">${pending ? '—' : enabled ? t('chat.available') : t('chat.unsupported')}</span>`;
  const old = $('#chat-list');
  const scroll = old && old.clientHeight && old.scrollHeight - old.scrollTop - old.clientHeight > 36 ? old.scrollTop : null;
  const summaryResolved = summaryReplaceResolved();
  const emptyRisk = summaryEmptyRisk();
  redrawKeepFocus(el(), () => {
    el().innerHTML = `
    <div class="page-head">
      <div><div class="page-title-row"><h1 class="t-display" id="h-chat" tabindex="-1">${t('common.chat')}</h1>
        ${on ? `<span class="badge ink">${t('downloads.server_running')}</span>` : ''}</div>
        <p class="t-meta">${on ? t('chat.intro') : t('common.no_model_is_running')}</p></div>
      ${on ? `<div class="chips"><span class="chip chat-name" title="${esc(i.file)}">${esc(i.name)}</span><span class="chip">${ico('lock', true)}${t('chat.processed_on_this_pc_only')}</span></div>` : ''}
    </div>
    <div class="chat-layout">
    <section class="card chat-card" aria-label="${ta('common.chat')}">
      <p class="attach-drop" aria-hidden="true">${ico('attach', true)}<span>${t('chat.drop_to_attach')}</span></p>
      <header><h2 class="t-card">${t('chat.conversation')}</h2>
        <div class="chips"><button class="btn btn-ghost sm" data-action="chat-clear" ${c.messages.length ? '' : 'disabled'}>${t('chat.clear_conversation')}</button>
        ${on ? `<button class="btn btn-pebble sm" data-action="goto" data-to="models/downloaded">${t('chat.switch_model')}</button>` : ''}</div>
      </header>
      ${on ? '' : `<div class="notice">${ico('info')}<span>${t('chat.start_a_model_first_to')} <button class="link" data-action="goto" data-to="workspace">${t('chat.go_to_studio_to_start')}</button></span></div>`}
      <div class="chat-list" id="chat-list" role="log" aria-live="polite" aria-label="${ta('chat.conversation')}">${c.messages.length ? c.messages.map((m, i) => replyHtml(m, i)).join('') : `<div class="chat-empty"><p class="t-item">${t('chat.say_something')}</p><p class="t-meta">${t('chat.type_here_enter_sends_shift')}</p></div>`}</div>
      ${summaryReplace ? `<div class="notice" role="alert" id="chat-summary-replace">${ico('info')}<div><span>${t(summaryResolved ? 'chat.summary_replace_empty_risk_resolved_prompt' : emptyRisk ? 'chat.summary_replace_empty_risk_prompt' : 'chat.summary_replace_prompt')}</span>${parked?.status ? `<p class="t-meta">${t(parked.status)}</p>` : ''}${showPriorWarning(parked) ? `<p class="t-meta">${t(PRIOR_UNCERTAIN)}</p>` : ''}<div class="chips"><button type="button" class="btn btn-outline sm" data-action="chat-summary-replace-cancel">${t(summaryResolved ? 'chat.summary_replace_empty_risk_resolved_cancel' : emptyRisk ? 'chat.summary_replace_empty_risk_cancel' : 'chat.summary_replace_cancel')}</button><button type="button" class="btn btn-primary sm" data-action="chat-summary-replace-confirm">${t(summaryResolved ? 'chat.summary_replace_empty_risk_resolved_confirm' : emptyRisk ? 'chat.summary_replace_empty_risk_confirm' : 'chat.summary_replace_confirm')}</button></div></div></div>` : ''}
      ${c.error ? errorBlock(c.error, ERROR_ACTIONS) : ''}
      ${composerHtml(on)}
    </section>
    <aside class="chat-side">
      <section class="card chat-opts">
        <header><h2 class="t-card">${t('chat.controls')}</h2><span id="chat-stats" class="chat-stats">${hint('toks', '?')}</span></header>
        <div class="chips"><span class="chip">${t('chat.target_local')}</span>
          <button class="btn btn-outline sm" data-action="chat-byok" ${c.busy ? 'disabled' : ''}>${t('chat.target_preview')}</button></div>
        ${on ? `<div id="chat-space">${spaceHtml()}</div>` : ''}
        <label class="switch"><input type="checkbox" id="chat-thinking" data-chat="thinking" ${chatSet().thinking !== false ? 'checked' : ''}><span class="track"></span><span>${t('chat.thinking')}</span></label>
        <label class="chat-limit"><span>${t('chat.longest_answer')}</span><input class="input mono" id="chat-max" type="number" min="1" max="1048576" data-chat="max_tokens" value="${chatSet().max_tokens ?? ''}" placeholder="${ta('chat.no_limit')}"></label>
        <details id="chat-settings" ${expanded ? 'open' : ''}><summary>${t('chat.context')}</summary>
          <p class="t-meta">${t('chat.stats_note')}</p><p class="t-meta">${t('chat.no_limit_means_the_engine')}</p><p class="t-meta">${t('chat.thinking_hint')}</p>
          ${on && i.ctx > 0 ? `<p class="t-item">${th('hub.context', { context: i.ctx })}</p>` : ''}
          <button class="btn btn-ghost sm" data-action="goto" data-to="monitor">${t('common.monitor')}</button>
        </details>
      </section>
      <section class="card"><h2 class="t-card">${t('chat.capabilities')}</h2>
        <div class="split">${t('chat.text')}${badge(on, !on)}</div>
        <div class="split">${t('chat.image')}${badge(known && vision(), !known)}</div>
        ${known && !vision() ? `<p class="t-meta attach-hint">${t('chat.pictures_need_a_vision_model')}</p>` : ''}
      </section>
      <section class="card"><h2 class="t-card">${t('chat.examples')}</h2>
        <div class="chips">${SUGGEST.map((s,j) => `<button class="btn btn-pebble sm" id="chat-example-${j}" data-action="chat-suggest" data-text="${esc(s)}" ${on && !c.busy && !attachBlocked(c) ? '' : 'disabled'}>${t('chat.example_' + j)}</button>`).join('')}</div>
      </section>
    </aside>
    </div>`;
  });
  const l = $('#chat-list'); if (l) l.scrollTop = scroll ?? l.scrollHeight;
  // every message was on screen at that point: only a message pushed later rises in
  for (const m of c.messages) delete m._new;
}

export function update(what) {
  const byokBox = $('#byok-text');
  if (!local() && byokBox && composing(null, byokBox)) return;
  if (!local() && document.activeElement?.id === 'byok-text') return;
  if (!local() || what !== 'chat') return render();
  // streaming: patch the last message and stats, keep the composer and its focus alone
  const c = S.chat, l = $('#chat-list');
  // a turn the backend refused is marked once, here: the message stays, the history drops it, the words come back
  if (adoptRefusal(c)) return render();
  if (!l) return render();
  // Nothing to patch in an empty conversation (the capability answer can arrive before the first message): a redraw
  // is the whole change. Without this the patch read a message that is not there and threw.
  if (!c.messages.length) return render();
  const msgs = [...l.querySelectorAll('.msg')];
  if (msgs.length !== c.messages.length) return render();
  const follow = l.scrollHeight - l.scrollTop - l.clientHeight < 36;
  l.lastElementChild.outerHTML = replyHtml(c.messages.at(-1), c.messages.length - 1);
  if (follow) l.scrollTop = l.scrollHeight;
  if (!c.busy) render();
}

/** Stop the pending reply: tell the backend to drop the stream (it then stops generating). Also used by onboarding. */
export function stopChat() {
  const c = S.chat;
  if (c.summary) { c.summary.cancel(); return; }
  if (c.id && c.busy) api.chatCancel(c.id).catch(() => {});
  else if (c.busy) c.stopPending = true;
  // No id yet (the command is still out): the request is already registered backend-side, and its first event
  // arrives after the id is known — send()'s finally releases busy either way once the id lands, and the
  // cancelled turn's done event finds c.id still set for it.
}

/** Clear the conversation: cancel the pending reply first (issue #83 — clearing used to leave it generating),
 *  then replace the conversation. The fresh object drops any buffered early events with it, and any staged file. */
export function clearChat() {
  refusalRecovery = null;
  cancelAttachSession(S.chat);
  destroy();
  dropParked();
  stopChat();
  byokRounds.reset();
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: S.chat.caps, attachError: null };
  draft = '';
}

/** `replay` is a history retry; `ordinary` is false for the example shortcut so its refusal never restores its text. */
export async function send(text, ui = { list: '#chat-list', stats: '#chat-stats', input: '#chat-in', btn: '#chat-send' }, replay = null, ordinary = true) {
  const c = S.chat;
  if (!local()) return false;
  if (!replay && attachBlocked(c)) return false;
  const atts = replay ? (replay.attachments || []) : (c.attachments || []);
  if (!text.trim() && !atts.length) return;
  if (c.busy) return;
  if (!running()) return false;
  refusalRecovery = null;
  c.summaryError = null;
  c.modelKey = modelKey();
  c.error = null;
  c.stats = null;
  c.id = null;
  c.early = [];
  // The message keeps the one copy of the file's bytes (its text, or its `data:` URL): the composer's list is the same
  // objects, and it lets go of them here. History and the request read that one copy; nothing is stored twice.
  // A retried turn brings its own attachments and leaves the composer's current draft and staged files untouched.
  const user = { role: 'user', content: text, done: true, _new: true, ...(atts.length ? { attachments: atts } : {}) };
  c.messages.push(user);
  const g = editGeneration(c);
  if (!replay) {
    c.attachments = [];
    c.attachError = null;
    g.attachments += 1;
  }
  const reply = { role: 'assistant', model: S.instance.name, content: '', thinking: '', done: false, _new: true };
  c.messages.push(reply);
  if (!replay && ordinary) refusalRecovery = { chat: c, user, draft: g.draft, attachments: g.attachments };
  c.stopPending = false;
  c.busy = true;
  // The request goes out now and the id comes back over the same bridge the events arrive on (issue #83): an early
  // error or first chunk can reach the listener before `await api.chat` resolves. The listener buffers those in
  // c.early until the id is known (store.js), and anything buffered for another id is dropped below. If the
  // command itself fails, the catch releases `busy` — without it the page stayed busy forever.
  try {
    // A message the backend refused is never sent again (issue #282): its picture would make every later turn fail,
    // plain text included. It stays on screen and in the conversation, but not in the request.
    const history = c.messages
      .filter((m) => !m.refused && (m.content || m.role === 'user'))
      .map((m) => ({ role: m.role, content: m.content, ...(m.attachments?.length ? { attachments: m.attachments.map(wire) } : {}) }));
    const id = await api.chat(history);
    if (S.chat !== c || c.stopPending) api.chatCancel(id).catch(() => {});
    if (S.chat !== c) return false;
    c.id = reply.requestId = id;
    // Replay what arrived early, in arrival order, and only what belongs to this request.
    const early = (c.early || []).filter((p) => p.id === id);
    c.early = [];
    for (const p of early) applyChat(p);
    return true;
  } catch (e) {
    // No id came back, so no event will ever finish this turn: say why here, and drop whatever was buffered.
    reply.done = reply.failed = true;
    c.error = e && e.code ? { code: e.code, params: e.params || {}, next: e.next || [] } : { what: e?.message || String(e), why: '' };
    c.early = [];
    // the command itself refused the turn (no id, so no event will ever finish it): the same rule as the event path
    adoptRefusal(c);
    return false;
  } finally {
    // A turn whose command never came back must not stay busy (the catch above set the error). A streaming turn
    // keeps its flag until its done/error event. A conversation cleared mid-flight now lives in a fresh object
    // that is not this one, so nothing here may touch it.
    if (S.chat === c && c.id == null) c.busy = false;
  }
}

/* ---------- files ---------- */

/** A file's bytes as the `data:` URL the request carries (the CSP allows `data:` images, and so does the engine). */
const dataUrl = (file, onReader) => new Promise((resolve, reject) => {
  const r = new FileReader();
  let settled = false;
  const finish = (fn, value) => {
    if (settled) return;
    settled = true;
    try { onReader?.(null); } catch {}
    fn(value);
  };
  const abort = () => {
    if (settled) return;
    try { r.abort(); } catch {}
    finish(reject, new Error('read cancelled'));
  };
  try { onReader?.(abort); } catch {}
  r.onload = () => finish(resolve, String(r.result));
  r.onerror = () => finish(reject, r.error || new Error('read failed'));
  r.onabort = () => finish(reject, new Error('read cancelled'));
  try { r.readAsDataURL(file); } catch (e) { finish(reject, e); }
});

/** Reads one accepted file into the attachment the message keeps. Text is read up to the included part only. */
async function readAttachment(f, onReader) {
  const kind = kindOf(f.name, f.type);
  if (kind === 'image') return { kind, name: f.name, size: f.size, mime: f.type || '', url: await dataUrl(f, onReader) };
  // A few bytes past the cap, so the backend's cut can land on a character boundary instead of splitting a letter.
  const text = await f.slice(0, ATTACH.include_bytes + 4).text();
  return { kind, name: f.name, size: f.size, mime: f.type || '', text };
}

/** Reads one reserved file; successful merge commits in selection order and removes its placeholder only after merge. */
async function runAttachmentJob(job) {
  const { c, st, entry, file } = job;
  let att = null;
  let problem = null;
  let committed = false;
  try {
    try {
      att = await readAttachment(file, (cancel) => {
        if (!cancel) { job.cancelRead = null; return; }
        if (entry.cancelled || S.chat !== c || !st.entries.includes(entry)) {
          try { cancel(); } catch {}
          return;
        }
        job.cancelRead = cancel;
      });
    } catch {
      problem = { key: 'chat.attach_read_failed', params: { name: entry.name } };
    }
    if (S.chat !== c || entry.cancelled || !st.entries.includes(entry)) return;
    if (!problem) {
      const current = c.attachments || [];
      if (current.length >= ATTACH.count) {
        problem = { key: 'chat.attach_too_many', params: { count: ATTACH.count } };
      } else {
        ensureAttachmentOrders(c, st);
        const candidate = current.slice();
        let at = candidate.length;
        for (let i = 0; i < candidate.length; i += 1) {
          const ord = st.orders.get(candidate[i]);
          if (ord !== undefined && ord > entry.order) { at = i; break; }
        }
        candidate.splice(at, 0, att);
        st.orders.set(att, entry.order);
        c.attachments = candidate;
        editGeneration(c).attachments += 1;
        committed = true;
        const entryIndex = st.entries.indexOf(entry);
        if (entryIndex >= 0) st.entries.splice(entryIndex, 1);
        return;
      }
    }
    entry.status = 'failed';
    entry.problem = problem;
    c.attachError = problem;
    editGeneration(c).attachments += 1;
    notifyAttach(c, problem);
  } catch {
    if (committed) {
      const entryIndex = st.entries.indexOf(entry);
      if (entryIndex >= 0) st.entries.splice(entryIndex, 1);
    } else if (!entry.cancelled && st.entries.includes(entry)) {
      if (!problem) problem = { key: 'chat.attach_add_failed', params: { name: entry.name } };
      entry.status = 'failed';
      entry.problem = problem;
      c.attachError = problem;
      editGeneration(c).attachments += 1;
      notifyAttach(c, problem);
    }
  } finally {
    job.cancelRead = null;
    if (entry.counted) {
      entry.counted = false;
      st.active = Math.max(0, st.active - 1);
    }
    if (S.chat !== c) {
      const entryIndex = st.entries.indexOf(entry);
      if (entryIndex >= 0) {
        st.entries.splice(entryIndex, 1);
        editGeneration(c).attachments += 1;
      }
    }
    releaseAttachSlot(job);
    if (S.chat === c && !entry.cancelled) refreshAttachments(c);
  }
}

/** Adds files picked/dropped/pasted. Valid files synchronously reserve visible entries, then queued reads start. */
async function addFiles(files) {
  if (!local() || !files?.length) return;
  if (!running()) { toast(t('chat.no_model_is_running_yet'), 'error'); return; }
  const c = S.chat;
  const st = attachSession(c);
  ensureAttachmentOrders(c, st);
  let refused = null;
  let added = 0;
  let count = (c.attachments || []).length + st.entries.filter((e) => e.status === 'reading').length;
  for (const f of files) {
    const problem = problemOf(f, { vision: vision(), count });
    if (problem) {
      refused = problem;
      c.attachError = problem;
      notifyAttach(c, problem);
      continue;
    }
    const entry = {
      id: st.nextId++,
      name: String(f?.name || ''),
      status: 'reading',
      cancelled: false,
      counted: true,
      order: st.nextOrder++,
      problem: null,
      job: null,
    };
    st.entries.push(entry);
    st.active += 1;
    count += 1;
    added += 1;
    const job = { c, st, entry, file: f, slot: false, cancelRead: null };
    entry.job = job;
    st.queue.push(job);
  }
  if (added > 0 || refused !== null) editGeneration(c).attachments += 1;
  if (refused === null && added > 0 && !st.entries.some((e) => e.status === 'failed')) c.attachError = null;
  refreshAttachments(c);
  $('#chat-in')?.focus();
  pumpAttachQueue(c, st);
}

/* A drop anywhere on the chat card attaches; the window's own handler is off (tauri.conf.json dragDropEnabled:
   false), so the page sees the files instead of Tauri swallowing the drop. */
const dropTarget = () => el()?.querySelector('.chat-card');
const carriesFiles = (e) => [...(e.dataTransfer?.types || [])].includes('Files');
document.addEventListener('dragover', (e) => {
  if (!el() || el().hidden || !carriesFiles(e)) return;
  e.preventDefault();
  dropTarget()?.classList.add('dropping');
});
document.addEventListener('dragleave', (e) => { if (e.relatedTarget === null) dropTarget()?.classList.remove('dropping'); });
document.addEventListener('drop', (e) => {
  const card = dropTarget();
  if (!card || el().hidden || !carriesFiles(e)) return;
  e.preventDefault();
  card.classList.remove('dropping');
  addFiles([...(e.dataTransfer?.files || [])]);
});
// A pasted picture (a screenshot, a copied image) is an attachment; pasted text stays the field's own business.
document.addEventListener('paste', (e) => {
  if (!el() || el().hidden) return;
  const files = [...(e.clipboardData?.files || [])];
  if (!files.length) return;
  e.preventDefault();
  addFiles(files);
});

// Summary streams are isolated from applyChat. Buffer bridge events until the id arrives.
export async function summarize() {
  if (!local()) return;
  const c = S.chat, key = modelKey(), original = c.messages, limit = S.instance?.ctx;
  if (c.attachments?.length || attachBlocked(c) || c.busy || !running() || (c.modelKey && key !== c.modelKey)) return;
  const job = { cancelled: false, receive() {}, cancel() {
    this.cancelled = true;
    if (this.id) api.chatCancel(this.id).catch(() => {});
    this.reject?.(new Error('cancelled'));
  } };
  const current = () => !c.attachments?.length && !attachBlocked(c) && !job.cancelled && S.chat === c && c.summary === job && c.messages === original && running() && key === modelKey() && limit === S.instance.ctx;
  const draw = () => { if (S.chat === c && el() && !el().hidden) render(); };
  c.summary = job;
  c.busy = true;
  c.summaryError = c.progress = null;
  try {
    const result = await compact({
      messages: original, limit, draft: () => draft, current,
      progress(pass, part, total) { c.progress = t('chat.compacting', { pass, part, total }); draw(); },
      async generate(messages, max) {
        const early = [];
        job.receive = p => early.push(p);
        job.id = await api.chat(messages, max);
        if (!current()) { job.cancel(); throw new Error('cancelled'); }
        return new Promise((resolve, reject) => {
          let text = '';
          job.reject = reject;
          job.receive = p => {
            if (p.id !== job.id) return;
            if (p.error || p.cancelled || !current()) return reject(new Error('failed'));
            text += p.delta || '';
            if (p.done) resolve(text);
          };
          early.forEach(job.receive);
        });
      },
    });
    if (current()) { c.messages = result; c.stats = c.error = null; }
  } catch (error) {
    if (!job.cancelled) c.summaryError = error.message === 'space' ? 'chat.compact_space' : 'chat.compact_fail';
  } finally {
    c.busy = false;
    c.summary = null;
    draw();
  }
}

function summaryEmptyRisk() {
  return typeof parked?.text === 'string' && parked.text === '' &&
    (hasPriorUncertain(parked) || parked.tokenWarning === true);
}

function summaryReplaceResolved() {
  return !!summaryReplace?.target &&
    (parked === null || (parked === summaryReplace.riskDraft && !summaryEmptyRisk()));
}

function summaryReplaceNeeded(text) {
  return typeof parked?.text === 'string' && parked.text !== text &&
    (parked.text.length > 0 || hasPriorUncertain(parked) || parked.tokenWarning === true);
}

async function previewSummary(text, expectedTarget = null) {
  const draft = parked;
  const revision = parkedEpoch;
  if (draft) summaryProtected = draft;
  const job = { draft, revision, text };
  summaryCheck = job;
  forgetTurn();
  const cleared = external;
  const pending = target.preview();
  render();
  await pending;
  if (summaryCheck === job) summaryCheck = null;
  if (external !== cleared) return;
  if (target.state.kind === 'verified') {
    const targetOwner = expectedTarget || draft;
    if (targetOwner && !sameParked(target.state, targetOwner)) {
      if (parkedEpoch === revision) dropParked();
      else if (summaryProtected === draft) summaryProtected = null;
    } else {
      external.text = text;
      byokRounds.editDraft(text);
      if (draft && draft.text === text) {
        if (draft.status) external.status = draft.status;
        if (draft.sources) external.sources = draft.sources.slice();
        if (draft.tokenWarning === true) external.tokenWarning = true;
      }
      if (parkedEpoch === revision) dropParked(false, true);
      else if (summaryProtected === draft) summaryProtected = null;
    }
  }
  if (!local() && el() && !el().hidden) render();
}

export const actions = {
  async 'chat-byok'() {
    if (S.chat.busy || target.state.kind === 'checking') return;
    summaryReplace = null;
    // A verified recheck or a return from navigation requires the same keyRef, URL and model
    // in preview(). Retire the ticket immediately; only unsent text can survive that exact check.
    let draft = null;
    const before = external;
    if (target.state.kind === 'verified') {
      const inheritedDraftMark = cancelMarkOf(before)?.draft === true ? cancelMarkOf(before) : null;
      const beforeRisk = (before.sources && before.sources.length > 0) ||
        cautionStatus(before.status) !== null || before.tokenWarning === true ||
        (before.busy && before.id);
      draft = (before.text || beforeRisk) ? {
        keyRef: target.state.keyRef, baseUrl: target.state.baseUrl, model: target.state.model, text: before.text,
        status: before.busy ? (before.id ? 'chat.turn_stopped' : null) : cautionStatus(before.status),
        ...(before.sources && before.sources.length ? { sources: before.sources.slice() } : {}),
        ...(!before.busy && before.tokenWarning === true ? { tokenWarning: true } : {}),
      } : null;
      parked = draft;
      if (parked && inheritedDraftMark) attachCancelMark(parked, inheritedDraftMark);
      parkedEpoch++;
    } else if (local() || target.state.kind === 'unavailable' || (parked && summaryProtected === parked)) {
      draft = parked;
    } else {
      dropParked();
    }
    const revision = parkedEpoch;
    const canceling = forgetTurn();
    const cleared = external;
    if (canceling && draft && before.busy && before.id) {
      const draftMark = reuseDraftCancelMark(draft);
      // Update the parked draft only if that exact recheck intent is still current;
      // never wait for the old cancel receipt before restoring the draft/actions.
      void canceling.then(cancelDraftReceipt(draftMark)).catch(ignoreCancelError);
    }
    const pending = target.preview();
    render();
    await pending;
    if (external !== cleared) return;
    if (parkedEpoch === revision) {
      if (sameParked(target.state, draft)) {
        external.text = draft.text;
        byokRounds.editDraft(external.text);
        if (draft.status) external.status = draft.status;
        if (draft.sources && draft.sources.length) external.sources = draft.sources.slice();
        if (draft.tokenWarning === true) external.tokenWarning = true;
        attachCancelMark(external, reuseDraftCancelMark(draft));
        // This branch consumed the parked stash into external; keep those just-transferred
        // sources/tokenWarning. Default dropParked remains the real clear on leave/switch/config/clear.
        dropParked(false, true);
      } else if (target.state.kind === 'verified') {
        // No parked draft survived to this target (including an explicit return to
        // local chat). Keep byokRounds.draft in step with the visible external draft
        // so canPreview/preview button cannot stay enabled for an empty textarea,
        // while the same-target parked-draft branch above still preserves drafts.
        byokRounds.editDraft(external.text);
        dropParked();
      } else if (target.state.kind !== 'unavailable' && !(draft && summaryProtected === draft)) {
        dropParked();
      }
    }
    if (!local() && el() && !el().hidden) render();
  },
  async 'chat-summary-byok'(b) {
    if (!local() || S.chat.busy || external.busy || target.state.kind === 'checking') return;
    const i = Number(b?.dataset?.i);
    const m = S.chat.messages[i];
    if (!m || m.role !== 'system' || typeof m.content !== 'string' || !m.content.trim()) return;
    if (summaryReplaceNeeded(m.content)) {
      const emptyTarget = summaryEmptyRisk()
        ? { keyRef: parked.keyRef, baseUrl: parked.baseUrl, model: parked.model }
        : null;
      summaryReplace = {
        index: i, content: m.content, target: emptyTarget,
        riskDraft: emptyTarget ? parked : null,
      };
      render();
      return;
    }
    summaryReplace = null;
    await previewSummary(m.content);
  },
  'chat-summary-replace-cancel'() {
    if (!summaryReplace) return;
    summaryReplace = null;
    render();
  },
  async 'chat-summary-replace-confirm'() {
    const choice = summaryReplace;
    summaryReplace = null;
    if (!choice) return;
    if (!local() || S.chat.busy || external.busy || target.state.kind === 'checking') { render(); return; }
    const m = S.chat.messages[choice.index];
    if (!m || m.role !== 'system' || m.content !== choice.content) { render(); return; }
    if (choice.target) {
      if (parked !== null && parked !== choice.riskDraft) { render(); return; }
      const resolved = parked === null || !summaryEmptyRisk();
      if (!summaryReplaceNeeded(m.content) && !resolved) { render(); return; }
      await previewSummary(m.content, choice.target);
      return;
    }
    if (!summaryReplaceNeeded(m.content)) { render(); return; }
    await previewSummary(m.content);
  },
  'chat-local'() {
    const keepParked = !!parked && summaryProtected === parked;
    destroy();
    if (!keepParked) dropParked();
    render();
  },
  async 'chat-send'(b) {
    if (!local()) return;
    if (S.chat.busy) return;
    if (attachBlocked(S.chat)) return;
    const box = $('#chat-in'); const text = box.value;
    if (!text.trim() && !(S.chat.attachments || []).length) return bad(box);
    if (!running()) { bad(b, t('chat.no_model_is_running_yet')); return; }
    draft = '';
    box.value = '';
    const request = send(text);
    render();
    $('#chat-list').scrollTop = $('#chat-list').scrollHeight;
    $('#chat-in').focus();
    await request;
    if (!el().hidden) render();
  },
  'chat-retry'() {
    const c = S.chat;
    if (!local() || c.busy || !c.error) return;
    if (!running()) { toast(t('chat.no_model_is_running_yet'), 'error'); return; }
    // A retry belongs to the exact local running instance and failed turn that showed it. A switch, restart,
    // another model or a new conversation must never send the old text or attachments to the new target.
    if (c.modelKey !== modelKey()) return;
    const last = c.messages.at(-1), user = c.messages.at(-2);
    if (!last || last.role !== 'assistant' || !last.failed || last.cancelled || !user || user.role !== 'user' || user.refused) return;
    c.messages.splice(-2, 2);
    const request = send(user.content, undefined, { attachments: user.attachments || [] });
    render();
    const list = $('#chat-list');
    if (list) list.scrollTop = list.scrollHeight;
    $('#chat-in')?.focus();
    return request.then(() => { if (el() && !el().hidden) render(); });
  },
  'chat-compact'() { return summarize(); },
  'chat-stop'() { stopChat(); },
  'chat-clear'() { clearChat(); render(); },
  async 'chat-suggest'(b) {
    if (!local() || attachBlocked(S.chat)) return;
    const request = send(b.dataset.text, undefined, null, false);
    render();
    $('#chat-list').scrollTop = $('#chat-list').scrollHeight;
    $('#chat-in')?.focus();
    await request;
    if (!el().hidden) render();
  },
  'chat-attach'() { $('#chat-file')?.click(); },
  'chat-unattach'(b) {
    const next = removeAt(S.chat.attachments, Number(b.dataset.i));
    if (next !== S.chat.attachments) {
      S.chat.attachments = next;
      editGeneration(S.chat).attachments += 1;
    }
    S.chat.attachError = attachFailureProblem(attachSessions.get(S.chat));
    render();
    $('#chat-in')?.focus();
  },
  'chat-attach-entry-remove'(b) {
    const c = S.chat;
    const st = attachSessions.get(c);
    const id = Number(b?.dataset?.id);
    if (!st) return;
    const at = st.entries.findIndex((e) => e.id === id);
    if (at < 0) return;
    const entry = st.entries[at];
    entry.cancelled = true;
    st.entries.splice(at, 1);
    editGeneration(c).attachments += 1;
    if (entry.counted) {
      entry.counted = false;
      st.active = Math.max(0, st.active - 1);
    }
    c.attachError = attachFailureProblem(st);
    const job = entry.job;
    entry.job = null;
    if (job) {
      const queuedAt = st.queue.indexOf(job);
      if (queuedAt >= 0) {
        st.queue.splice(queuedAt, 1);
        job.entry = null;
      }
      job.file = null;
      abortAttachRead(job);
      releaseAttachSlot(job);
    }
    refreshAttachments(c);
    pumpAttachQueue(c, st);
    $('#chat-in')?.focus();
  },
};

export function onChange(e) {
  const box = e.target;
  if (!el()?.contains(box)) return;
  if (box.id === 'chat-file') {
    addFiles([...(box.files || [])]);
    box.value = ''; // the same file can be chosen again after a removal
    return;
  }
  if (!box.dataset?.chat) return;
  const cur = chatSet();
  const key = box.dataset.chat;
  if (key === 'thinking') {
    save({ ...cur, thinking: box.checked });
    return;
  }
  const v = box.value.trim();
  const n = Number(v);
  if (v && !(Number.isInteger(n) && n >= 1 && n <= 1048576)) return bad(box, t('chat.the_longest_answer_must_be'));
  save({ ...cur, max_tokens: v ? n : null });
}

/** Keeps what was typed across a redraw (attaching a file rebuilds the card). */
export function onInput(e) {
  if (e.target?.id === 'chat-in') {
    if (S.chat) editGeneration(S.chat).draft += 1;
    draft = e.target.value;
    const box = $('#chat-space');
    if (box) box.innerHTML = spaceHtml();
  }
}

async function save(chat) {
  try {
    S.settings = await api.setSettings({ chat });
    toast(t('settings.settings_saved'));
  } catch (err) {
    toast(err.message, 'error');
    S.settings = await api.settings().catch(() => S.settings);
    render();
  }
}

export function onKey(e) {
  if (e.target.id === 'chat-in' && e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); actions['chat-send']($('#chat-send')); }
}
