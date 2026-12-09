// Chat: built-in chat test page. Streams from the running instance and shows speed and VRAM.
import { $, esc, ico, bad, toast, go, gb, hint, errorBlock } from '../util.js';
import { S, running, applyChat } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, lz, raw } from '../i18n.js';

const el = () => $('[data-view=chat]');
const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];
/** The chat settings as saved: no number means no limit from Plinth, and thinking is on unless switched off. */
const chatSet = () => S.settings?.chat || {};

export function msgHtml(m) {
  // The model's thinking streams before its answer (the event carries it as `thinking`, see store.js); it is shown as
  // plain text before the answer, quiet, and never mixed into what the conversation sends back.
  const think = m.thinking ? `<p class="think">${esc(m.thinking)}</p>` : '';
  // _new is set once, when the message is pushed: the bubble rises as it arrives, and a streamed patch never re-enters.
  return `<div class="msg ${m.role}${m.done === false ? ' live' : ''}${m._new ? ' enter' : ''}"><span class="who">${m.role === 'user' ? t('chat.you') : esc(S.instance.name || t('common.models'))}</span>${think}<p>${esc(m.content) || (m.done === false ? '<span class="caret"></span>' : '')}${m.done === false && m.content ? '<span class="caret"></span>' : ''}${m.cancelled ? t('chat.stopped') : ''}</p></div>`;
}

export function statsHtml() {
  const s = S.chat.stats, i = S.instance;
  return `<div class="chat-stats" aria-label="${ta('chat.status')}">
    <span class="chip">${ico('clock', true)}${th('chat.speed_tok_s', { tok_s: raw(s ? s.tok_s.toFixed(1) : '—') })} ${hint('toks', '?')}</span>
    <span class="chip">${ico('gpu', true)}${th('chat.vram_gb', { vram_mb: raw(gb((s?.vram_mb ?? i.vram_mb ?? 0) / 1024, 2)) })}</span>
    <span class="chip">${ico('terminal', true)}${th('chat.wrote_tokens', { tokens: raw(s?.tokens ?? 0) })}</span></div>`;
}

/** Stop the pending reply: tell the backend to drop the stream (it then stops generating). Also used by onboarding. */
export function stopChat() {
  const c = S.chat;
  if (c.id) api.chatCancel(c.id).catch(() => {});
  // No id yet (the command is still out): the request is already registered backend-side, and its first event
  // arrives after the id is known — send()'s finally releases busy either way once the id lands, and the
  // cancelled turn's done event finds c.id still set for it.
}

/** Clear the conversation: cancel the pending reply first (issue #83 — clearing used to leave it generating),
 *  then replace the conversation. The fresh object drops any buffered early events with it. */
export function clearChat() {
  stopChat();
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [] };
}

export async function send(text, ui = { list: '#chat-list', stats: '#chat-stats', input: '#chat-in', btn: '#chat-send' }) {
  const c = S.chat;
  if (!text.trim() || c.busy) return;
  if (!running()) return false;
  c.error = null;
  c.stats = null;
  c.id = null;
  c.early = [];
  c.messages.push({ role: 'user', content: text, done: true, _new: true });
  c.messages.push({ role: 'assistant', content: '', thinking: '', done: false, _new: true });
  c.busy = true;
  // The request goes out now and the id comes back over the same bridge the events arrive on (issue #83): an early
  // error or first chunk can reach the listener before `await api.chat` resolves. The listener buffers those in
  // c.early until the id is known (store.js), and anything buffered for another id is dropped below. If the
  // command itself fails, the catch releases `busy` — without it the page stayed busy forever.
  try {
    const id = await api.chat(c.messages.filter((m) => m.content || m.role === 'user').map(({ role, content }) => ({ role, content })));
    c.id = id;
    // Replay what arrived early, in arrival order, and only what belongs to this request.
    const early = (c.early || []).filter((p) => p.id === id);
    c.early = [];
    for (const p of early) applyChat(p);
    return true;
  } catch (e) {
    // No id came back, so no event will ever finish this turn: say why here, and drop whatever was buffered.
    c.error = e && e.code ? { code: e.code, params: e.params || {}, next: e.next || [] } : { what: e?.message || String(e), why: '' };
    c.early = [];
    return false;
  } finally {
    // A turn whose command never came back must not stay busy (the catch above set the error). A streaming turn
    // keeps its flag until its done/error event. A conversation cleared mid-flight now lives in a fresh object
    // that is not this one, so nothing here may touch it.
    if (S.chat === c && c.id == null) c.busy = false;
  }
}

export function render() {
  const c = S.chat, on = running(), i = S.instance;
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${on ? esc(i.name) : t('common.no_model_is_running')}</p><h1 class="t-display" id="h-chat" tabindex="-1">${t('common.chat')}</h1></div>
    <div class="chips">${on ? `<span class="chip">${ico('lock', true)}${t('chat.processed_on_this_pc_only')}</span>` : ''}<button class="btn btn-ghost sm" data-action="chat-clear" ${c.messages.length ? '' : 'aria-disabled="true"'}>${ico('reset', true)}${t('chat.clear_conversation')}</button></div>
  </div>
  <section class="card chat-card" aria-label="${ta('common.chat')}">
    ${on ? '' : `<div class="notice">${ico('info')}<span>${t('chat.start_a_model_first_to')}<button class="link" data-action="goto" data-to="workspace">${t('chat.go_to_studio_to_start')}</button></span></div>`}
    <div class="chat-list" id="chat-list" role="log" aria-live="polite" aria-label="${ta('chat.conversation')}">${c.messages.length ? c.messages.map(msgHtml).join('') : `<div class="chat-empty"><p class="t-item">${t('chat.say_something')}</p><p class="t-meta">${t('chat.click_an_example_below_to')}</p><div class="chips">${SUGGEST.map((s) => `<button class="chip tier" data-action="chat-suggest" data-text="${esc(s)}" ${on ? '' : 'aria-disabled="true"'}>${esc(s)}</button>`).join('')}</div></div>`}</div>
    ${c.error ? errorBlock(c.error) : ''}
    <div class="chips chat-opts">
      <label class="switch"><input type="checkbox" data-chat="thinking" ${chatSet().thinking !== false ? 'checked' : ''}><span class="track"></span><span>${t('chat.thinking')}<span class="hint"> ${t('chat.thinking_hint')}</span></span></label>
      <label class="field chat-max"><span class="lbl">${t('chat.longest_answer')}</span><input class="input mono" id="chat-max" type="number" min="1" max="1048576" data-chat="max_tokens" value="${chatSet().max_tokens ?? ''}" placeholder="${ta('chat.no_limit')}"><span class="hint">${t('chat.no_limit_means_the_engine')}</span></label>
    </div>
    <div id="chat-stats">${statsHtml()}</div>
    <div class="composer"><textarea class="input" id="chat-in" rows="2" placeholder="${ta('chat.type_here_enter_sends_shift')}" aria-label="${ta('common.type_a_message')}" ${on ? '' : 'disabled'}></textarea>
      ${c.busy ? `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>` : `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${on ? '' : 'aria-disabled="true"'}>${ico('send', true)}${t('common.send')}</button>`}</div>
  </section>`;
  const l = $('#chat-list'); if (l) l.scrollTop = l.scrollHeight;
  // every message was on screen at that point: only a message pushed later rises in
  for (const m of c.messages) delete m._new;
}

export function update(what) {
  if (what !== 'chat') return render();
  // streaming: patch the last message and stats, keep the composer and its focus alone
  const c = S.chat, l = $('#chat-list');
  if (!l) return render();
  const msgs = [...l.querySelectorAll('.msg')];
  if (msgs.length !== c.messages.length) return render();
  l.lastElementChild.outerHTML = msgHtml(c.messages[c.messages.length - 1]);
  l.scrollTop = l.scrollHeight;
  $('#chat-stats').innerHTML = statsHtml();
  if (!c.busy) render();
}

export const actions = {
  async 'chat-send'(b) {
    const box = $('#chat-in'); const text = box.value;
    if (!text.trim()) return bad(box);
    box.value = '';
    if ((await send(text)) === false) { bad(b, t('chat.no_model_is_running_yet')); return; }
    render(); $('#chat-in').focus();
  },
  'chat-stop'() { stopChat(); },
  'chat-clear'() { clearChat(); render(); },
  async 'chat-suggest'(b) { if (await send(b.dataset.text)) render(); },
};

export function onChange(e) {
  const box = e.target;
  if (!el()?.contains(box) || !box.dataset?.chat) return;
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
  if (e.target.id === 'chat-in' && e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); actions['chat-send']($('#chat-send')); }
}
