// Chat: built-in chat test page. Streams from the running instance and shows speed and VRAM.
//
// Attachments (issue #239): a picture or a text file can be attached from the button, by dropping it on the card, or by
// pasting a picture. The file is read here, on this PC — nothing is uploaded — and the bytes go only to the local
// engine, through the gateway the chat has always used. js/attachments.js holds the rules (what a file is, how big it
// may be, what the chip says); this screen reads the file, keeps one copy in the message and asks the backend whether
// the running model can see (the same facts the library card shows).
import { $, esc, ico, bad, toast, gb, hint, errorBlock } from '../util.js';
import { S, running, applyChat } from '../store.js';
import { api } from '../api.js';
import { t, th, ta, lz, raw } from '../i18n.js';
import { ATTACH, IMAGE_EXT, TEXT_EXT, kindOf, problemOf, addToList, removeAt, sizeLabel, chipHtml, messageHtml, wire } from '../attachments.js';

const el = () => $('[data-view=chat]');
const SUGGEST = [lz('common.introduce_yourself_in_three_sentences'), lz('chat.help_me_translate_the_weather'), lz('chat.write_a_python_function_that')];
/** The chat settings as saved: no number means no limit from Plinth, and thinking is on unless switched off. */
const chatSet = () => S.settings?.chat || {};
/** What the chip and the message render with (attachments.js imports nothing). */
const h = { t, ico, esc, size: sizeLabel };
/** What the file picker offers: the same extensions js/attachments.js accepts. */
const ACCEPT = [...IMAGE_EXT, ...TEXT_EXT].map((e) => `.${e}`).join(',');
/** The text in the composer, kept across a redraw (attaching a file redraws the card, and the words must stay). */
let draft = '';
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
  const key = `${S.instance?.state}|${S.instance?.name || ''}|${S.instance?.file || ''}`;
  if (capsFor === key) return;
  capsFor = key;
  api.chatCapabilities()
    .then((c) => {
      const changed = S.chat.caps?.model !== c.model || S.chat.caps?.vision !== c.vision;
      S.chat.caps = c;
      if (changed) update('chat');
    })
    .catch(() => { S.chat.caps = null; });
}

/** One attachment of a message: the picture once (the same `data:` URL the request carries), or a file's text. */
function attachmentsHtml(m) {
  return m.attachments?.length ? `<div class="msg-attach">${m.attachments.map((a) => messageHtml(a, h)).join('')}</div>` : '';
}

export function msgHtml(m) {
  // The model's thinking streams before its answer (the event carries it as `thinking`, see store.js); it is shown as
  // plain text before the answer, quiet, and never mixed into what the conversation sends back.
  const think = m.thinking ? `<p class="think">${esc(m.thinking)}</p>` : '';
  // _new is set once, when the message is pushed: the bubble rises as it arrives, and a streamed patch never re-enters.
  return `<div class="msg ${m.role}${m.done === false ? ' live' : ''}${m._new ? ' enter' : ''}"><span class="who">${m.role === 'user' ? t('chat.you') : esc(S.instance.name || t('common.models'))}</span>${think}<p>${esc(m.content) || (m.done === false ? '<span class="caret"></span>' : '')}${m.done === false && m.content ? '<span class="caret"></span>' : ''}${m.cancelled ? t('chat.stopped') : ''}</p>${attachmentsHtml(m)}</div>`;
}

export function statsHtml() {
  const s = S.chat.stats, i = S.instance;
  return `<div class="chat-stats" aria-label="${ta('chat.status')}">
    <span class="chip">${ico('clock', true)}${th('chat.speed_tok_s', { tok_s: raw(s ? s.tok_s.toFixed(1) : '—') })} ${hint('toks', '?')}</span>
    <span class="chip">${ico('gpu', true)}${th('chat.vram_gb', { vram_mb: raw(gb((s?.vram_mb ?? i.vram_mb ?? 0) / 1024, 2)) })}</span>
    <span class="chip">${ico('terminal', true)}${th('chat.wrote_tokens', { tokens: raw(s?.tokens ?? 0) })}</span></div>`;
}

/** The composer's own row: the attach button, the preview chips, the refusal in words, and the field. */
function composerHtml(on) {
  const c = S.chat;
  const atts = c.attachments || [];
  const chips = atts.length
    ? `<ul class="attach-list" aria-label="${ta('chat.attachments')}">${atts.map((a, i) => chipHtml(a, i, h)).join('')}</ul>`
    : '';
  // The refusal stays on screen until the next file that works: a toast alone disappears before it can be read twice.
  const err = c.attachError ? `<p class="attach-error" role="alert">${ico('warning', true)}<span>${esc(t(c.attachError.key, c.attachError.params))}</span></p>` : '';
  // A text-only model says so once, quietly, instead of letting a picture be refused with no explanation. Only once the
  // backend has answered for this same model: a redraw before the answer must not claim the model cannot see.
  const known = S.chat.caps && S.chat.caps.model === S.instance?.name;
  const noVision = on && known && !vision() ? `<p class="t-meta attach-hint">${ico('eye-off', true)}<span>${t('chat.pictures_need_a_vision_model')}</span></p>` : '';
  return `${chips}${err}${noVision}
    <div class="composer">
      <input type="file" id="chat-file" hidden multiple accept="${esc(ACCEPT)}">
      <button type="button" class="icon-btn" data-action="chat-attach" aria-label="${ta('chat.attach_a_file')}" title="${ta('chat.attach_a_file')}" ${on ? '' : 'aria-disabled="true"'}>${ico('attach')}</button>
      <textarea class="input" id="chat-in" rows="2" placeholder="${ta('chat.type_here_enter_sends_shift')}" aria-label="${ta('common.type_a_message')}" ${on ? '' : 'disabled'}>${esc(draft)}</textarea>
      ${c.busy ? `<button class="btn btn-outline" id="chat-send" data-action="chat-stop">${ico('stop', true)}${t('common.stop')}</button>` : `<button class="btn btn-primary" id="chat-send" data-action="chat-send" ${on ? '' : 'aria-disabled="true"'}>${ico('send', true)}${t('common.send')}</button>`}
    </div>`;
}

export function render() {
  const c = S.chat, on = running(), i = S.instance;
  if (on) ensureCaps();
  el().innerHTML = `
  <div class="page-head">
    <div><p class="t-eyebrow">${on ? esc(i.name) : t('common.no_model_is_running')}</p><h1 class="t-display" id="h-chat" tabindex="-1">${t('common.chat')}</h1></div>
    <div class="chips">${on ? `<span class="chip">${ico('lock', true)}${t('chat.processed_on_this_pc_only')}</span>` : ''}${on ? `<button class="btn btn-outline sm" data-action="goto" data-to="models/downloaded">${ico('refresh', true)}${t('chat.switch_model')}</button>` : ''}<button class="btn btn-ghost sm" data-action="chat-clear" ${c.messages.length ? '' : 'aria-disabled="true"'}>${ico('reset', true)}${t('chat.clear_conversation')}</button></div>
  </div>
  <section class="card chat-card" aria-label="${ta('common.chat')}">
    <p class="attach-drop" aria-hidden="true">${ico('attach', true)}<span>${t('chat.drop_to_attach')}</span></p>
    ${on ? '' : `<div class="notice">${ico('info')}<span>${t('chat.start_a_model_first_to')}<button class="link" data-action="goto" data-to="workspace">${t('chat.go_to_studio_to_start')}</button></span></div>`}
    <div class="chat-list" id="chat-list" role="log" aria-live="polite" aria-label="${ta('chat.conversation')}">${c.messages.length ? c.messages.map(msgHtml).join('') : `<div class="chat-empty"><p class="t-item">${t('chat.say_something')}</p><p class="t-meta">${t('chat.click_an_example_below_to')}</p><div class="chips">${SUGGEST.map((s) => `<button class="chip tier" data-action="chat-suggest" data-text="${esc(s)}" ${on ? '' : 'aria-disabled="true"'}>${esc(s)}</button>`).join('')}</div></div>`}</div>
    ${c.error ? errorBlock(c.error) : ''}
    <div class="chips chat-opts">
      <label class="switch"><input type="checkbox" data-chat="thinking" ${chatSet().thinking !== false ? 'checked' : ''}><span class="track"></span><span>${t('chat.thinking')}<span class="hint"> ${t('chat.thinking_hint')}</span></span></label>
      <label class="field chat-max"><span class="lbl">${t('chat.longest_answer')}</span><input class="input mono" id="chat-max" type="number" min="1" max="1048576" data-chat="max_tokens" value="${chatSet().max_tokens ?? ''}" placeholder="${ta('chat.no_limit')}"><span class="hint">${t('chat.no_limit_means_the_engine')}</span></label>
    </div>
    <div id="chat-stats">${statsHtml()}</div>
    ${composerHtml(on)}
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
  // Nothing to patch in an empty conversation (the capability answer can arrive before the first message): a redraw
  // is the whole change. Without this the patch read a message that is not there and threw.
  if (!c.messages.length) return render();
  const msgs = [...l.querySelectorAll('.msg')];
  if (msgs.length !== c.messages.length) return render();
  l.lastElementChild.outerHTML = msgHtml(c.messages[c.messages.length - 1]);
  l.scrollTop = l.scrollHeight;
  $('#chat-stats').innerHTML = statsHtml();
  if (!c.busy) render();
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
 *  then replace the conversation. The fresh object drops any buffered early events with it, and any staged file. */
export function clearChat() {
  stopChat();
  S.chat = { messages: [], busy: false, id: null, stats: null, early: [], attachments: [], caps: S.chat.caps, attachError: null };
  draft = '';
}

export async function send(text, ui = { list: '#chat-list', stats: '#chat-stats', input: '#chat-in', btn: '#chat-send' }) {
  const c = S.chat;
  const atts = c.attachments || [];
  if (!text.trim() && !atts.length) return;
  if (c.busy) return;
  if (!running()) return false;
  c.error = null;
  c.stats = null;
  c.id = null;
  c.early = [];
  // The message keeps the one copy of the file's bytes (its text, or its `data:` URL): the composer's list is the same
  // objects, and it lets go of them here. History and the request read that one copy; nothing is stored twice.
  c.messages.push({ role: 'user', content: text, done: true, _new: true, ...(atts.length ? { attachments: atts } : {}) });
  c.attachments = [];
  c.attachError = null;
  c.messages.push({ role: 'assistant', content: '', thinking: '', done: false, _new: true });
  c.busy = true;
  // The request goes out now and the id comes back over the same bridge the events arrive on (issue #83): an early
  // error or first chunk can reach the listener before `await api.chat` resolves. The listener buffers those in
  // c.early until the id is known (store.js), and anything buffered for another id is dropped below. If the
  // command itself fails, the catch releases `busy` — without it the page stayed busy forever.
  try {
    const history = c.messages
      .filter((m) => m.content || m.role === 'user')
      .map((m) => ({ role: m.role, content: m.content, ...(m.attachments?.length ? { attachments: m.attachments.map(wire) } : {}) }));
    const id = await api.chat(history);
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

/* ---------- files ---------- */

/** A file's bytes as the `data:` URL the request carries (the CSP allows `data:` images, and so does the engine). */
const dataUrl = (file) => new Promise((resolve, reject) => {
  const r = new FileReader();
  r.onload = () => resolve(String(r.result));
  r.onerror = () => reject(r.error || new Error('read failed'));
  r.readAsDataURL(file);
});

/** Reads one accepted file into the attachment the message keeps. Text is read up to the included part only. */
async function readAttachment(f) {
  const kind = kindOf(f.name, f.type);
  if (kind === 'image') return { kind, name: f.name, size: f.size, mime: f.type || '', url: await dataUrl(f) };
  // A few bytes past the cap, so the backend's cut can land on a character boundary instead of splitting a letter.
  const text = await f.slice(0, ATTACH.include_bytes + 4).text();
  return { kind, name: f.name, size: f.size, mime: f.type || '', text };
}

/** Adds files the person picked, dropped or pasted, refusing each with the reason in words. */
async function addFiles(files) {
  if (!files?.length) return;
  if (!running()) { toast(t('chat.no_model_is_running_yet'), 'error'); return; }
  const c = S.chat;
  let list = c.attachments || [];
  let refused = null;
  for (const f of files) {
    const problem = problemOf(f, { vision: vision(), count: list.length });
    if (problem) { refused = problem; toast(t(problem.key, problem.params), 'error'); continue; }
    try {
      list = addToList(list, await readAttachment(f));
    } catch {
      refused = { key: 'chat.attach_read_failed', params: { name: f.name } };
      toast(t(refused.key, refused.params), 'error');
    }
  }
  c.attachments = list;
  c.attachError = refused;
  render();
  $('#chat-in')?.focus();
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

export const actions = {
  async 'chat-send'(b) {
    const box = $('#chat-in'); const text = box.value;
    if (!text.trim() && !(S.chat.attachments || []).length) return bad(box);
    if (!running()) { bad(b, t('chat.no_model_is_running_yet')); return; }
    draft = '';
    box.value = '';
    if ((await send(text)) === false) { bad(b, t('chat.no_model_is_running_yet')); return; }
    render(); $('#chat-in').focus();
  },
  'chat-stop'() { stopChat(); },
  'chat-clear'() { clearChat(); render(); },
  async 'chat-suggest'(b) { if (await send(b.dataset.text)) render(); },
  'chat-attach'() { $('#chat-file')?.click(); },
  'chat-unattach'(b) {
    S.chat.attachments = removeAt(S.chat.attachments, Number(b.dataset.i));
    S.chat.attachError = null;
    render();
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
  if (e.target?.id === 'chat-in') draft = e.target.value;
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
