// Chat: built-in chat test page. Streams from the running instance and shows speed and VRAM.
import { $, esc, ico, bad, toast, go, gb, hint, errorBlock } from '../util.js';
import { S, running } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, lz, raw } from '../i18n.js';

const el = () => $('[data-view=chat]');
const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];

export function msgHtml(m) {
  return `<div class="msg ${m.role}${m.done === false ? ' live' : ''}"><span class="who">${m.role === 'user' ? t('chat.you') : esc(S.instance.name || t('common.models'))}</span><p>${esc(m.content) || (m.done === false ? '<span class="caret"></span>' : '')}${m.done === false && m.content ? '<span class="caret"></span>' : ''}${m.cancelled ? t('chat.stopped') : ''}</p></div>`;
}

export function statsHtml() {
  const s = S.chat.stats, i = S.instance;
  return `<div class="chat-stats" aria-label="${ta('chat.status')}">
    <span class="chip">${ico('clock', true)}${th('chat.speed_tok_s', { tok_s: raw(s ? s.tok_s.toFixed(1) : '—') })} ${hint('toks', '?')}</span>
    <span class="chip">${ico('gpu', true)}${th('chat.vram_gb', { vram_mb: raw(gb((s?.vram_mb ?? i.vram_mb ?? 0) / 1024, 2)) })}</span>
    <span class="chip">${ico('terminal', true)}${th('chat.wrote_tokens', { tokens: raw(s?.tokens ?? 0) })}</span></div>`;
}

export async function send(text, ui = { list: '#chat-list', stats: '#chat-stats', input: '#chat-in', btn: '#chat-send' }) {
  const c = S.chat;
  if (!text.trim() || c.busy) return;
  if (!running()) return false;
  c.error = null;
  c.messages.push({ role: 'user', content: text, done: true });
  c.messages.push({ role: 'assistant', content: '', done: false });
  c.busy = true;
  c.id = await api.chat(c.messages.filter((m) => m.content || m.role === 'user').map(({ role, content }) => ({ role, content })));
  c.stats = null;
  return true;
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
    <div id="chat-stats">${statsHtml()}</div>
    <div class="composer"><textarea class="input" id="chat-in" rows="2" placeholder="${ta('chat.type_here_enter_sends_shift')}" aria-label="${ta('common.type_a_message')}" ${on ? '' : 'disabled'}></textarea>
      ${c.busy ? `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>` : `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${on ? '' : 'aria-disabled="true"'}>${ico('send', true)}${t('common.send')}</button>`}</div>
  </section>`;
  const l = $('#chat-list'); if (l) l.scrollTop = l.scrollHeight;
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
  'chat-stop'() { api.chatCancel(S.chat.id); },
  'chat-clear'() { S.chat = { messages: [], busy: false, id: null, stats: null }; render(); },
  async 'chat-suggest'(b) { if (await send(b.dataset.text)) render(); },
};

export function onKey(e) {
  if (e.target.id === 'chat-in' && e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); actions['chat-send']($('#chat-send')); }
}
