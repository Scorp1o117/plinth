import { compact, context, canCompact } from './context.js';

const $ = id => document.getElementById(id);
let appHeight = 0;
// The layout follows what can actually be seen: in a phone's landscape the browser chrome leaves less room than
// 100vh, and the keyboard leaves less again. The draft, focus and scroll position are left to the page itself.
function fit() {
  const viewport = window.visualViewport;
  const height = viewport ? viewport.height : window.innerHeight;
  const log = $('log');
  const atBottom = log.scrollHeight - log.scrollTop - log.clientHeight < 2;
  if (height > 0 && height !== appHeight) {
    appHeight = height;
    document.documentElement.style.setProperty('--app-height', height + 'px');
    requestAnimationFrame(() => { if (atBottom) log.scrollTop = log.scrollHeight; });
  }
}
const zh = navigator.language.startsWith('zh');
const t = (cn, en) => zh ? cn : en;
document.documentElement.lang = zh ? 'zh-CN' : 'en';
$('reset').textContent = t('新对话', 'New chat');
$('retry').textContent = t('重新连接', 'Reconnect');
$('compact').textContent = t('总结旧消息并继续', 'Summarize earlier messages and continue');
$('unlock').textContent = t('连接', 'Connect');
$('key').placeholder = t('访问密钥', 'Access key');
$('draft').placeholder = t('输入消息…', 'Message…');
for (const id of ['key', 'draft']) $(id).setAttribute('aria-label', $(id).placeholder);
const errors = {
  offline: t('连接中断。请检查电脑上的 Plinth 是否运行，以及两台设备是否在同一网络。', 'Connection lost. Check that Plinth is running and both devices are on the same network.'),
  model: t('请先在电脑上的 Plinth 启动模型。', 'Start a model in Plinth on your computer first.'),
  auth: t('请输入访问密钥。请仅在可信网络中使用，HTTP 未加密。', 'Enter the access key. Use a trusted network. HTTP is unencrypted.'),
  wrong: t('访问密钥不正确，请重试。', 'Incorrect access key. Try again.'),
  limit: t('尝试次数过多，请稍后重试。', 'Too many attempts. Try again later.'),
  space: t('空间不足，无法安全容纳摘要、最近一轮、草稿和回复。请缩短草稿或新建对话。', 'Not enough room for the summary, recent turn, draft and reply. Shorten the draft or start a new chat.'),
  failed: t('生成失败，请重试或新建对话。', 'Generation failed. Retry or start a new chat.'),
  changed: t('模型已更换，请重新连接。', 'Model changed. Reconnect.'),
};
let session = '-', model = null, messages = [], job = null, status = '', needsKey = false;
const unsent = [];
const draft = () => $('draft').value;
function paint() {
  $('model').textContent = model?.name || t('本地聊天', 'Local chat');
  $('login').hidden = !needsKey;
  $('unlock').disabled = !!job;
  $('retry').hidden = !!job || !status || needsKey;
  $('send').disabled = job ? job.kind === 'connect' : !model || needsKey;
  $('send').textContent = job && job.kind !== 'connect' ? t('停止', 'Stop') : t('发送', 'Send');
  $('compact').hidden = !!job || needsKey || !model?.context || !canCompact(messages);
  const { used, max, left, estimated, warn } = context(messages, model?.context, draft());
  const counts = (estimated ? '≈ ' : '') + (used ?? '—') + ' / ' + (max ?? '—');
  $('usage').textContent = !model ? '' : !max
    ? t('上下文上限未知，无法总结。', 'Context limit unknown. Summarizing unavailable.')
    : t('上下文 ' + counts + ' · 剩余 ' + (left ?? '—'), 'Context ' + counts + ' · ' + (left ?? '—') + ' left');
  $('notice').textContent = status || (warn ? t('下一轮可能放不下。', 'The next turn may not fit.') : '');
}
function bubble(m) {
  const article = document.createElement('article');
  article.className = m.role;
  if (m.role !== 'user') {
    const label = document.createElement('small');
    label.textContent = m.role === 'system' ? t('摘要', 'Summary') : m.name || model?.name;
    article.append(label);
  }
  const text = document.createTextNode(m.content);
  article.append(text);
  $('log').append(article);
  $('log').scrollTop = $('log').scrollHeight;
  return text;
}
function redraw() {
  $('log').replaceChildren();
  messages.forEach(bubble);
  for (const item of unsent) {
    const article = bubble({role:'user', content:item.prompt}).parentElement;
    article.classList.add('unsent');
    const retry = document.createElement('button');
    retry.textContent = t('重试此问题', 'Retry this question');
    retry.disabled = !!job || needsKey || !model;
    retry.onclick = () => run('send', undefined, item);
    article.append(document.createElement('br'), retry);
  }
  $('log').scrollTop = $('log').scrollHeight;
}
async function post(path, data, signal) {
  const r = await fetch(path, {
    method: 'POST', credentials: 'omit', redirect: 'error', signal,
    headers: { 'Content-Type': 'application/json', 'X-Plinth-Chat': session },
    body: JSON.stringify(data),
  });
  if (!r.ok) throw new Error(({401: data.key ? 'wrong' : 'auth', 429: 'limit', 503: 'model'})[r.status] || 'failed');
  return r;
}
async function refresh(signal, key) {
  const data = await (await post('/chat/session', {key}, signal)).json();
  signal.throwIfAborted();
  if (data.session) session = data.session;
  needsKey = false;
  const changed = model && JSON.stringify(model) !== JSON.stringify(data.model);
  model = data.model;
  if (changed) for (const m of messages) delete m.stats;
  if (!model) throw new Error('model');
  if (changed && messages.length) throw new Error('changed');
}
async function stream(history, signal, max_tokens, append) {
  const r = await post('/v1/chat/completions', { model: model.id, generation: model.generation, messages: history, max_tokens }, signal);
  const reader = r.body.pipeThrough(new TextDecoderStream()).getReader();
  let buf = '', text = '', total, finished = false;
  try {
    while (true) {
      const {value, done} = await reader.read();
      if (done) break;
      buf += value;
      const lines = buf.split('\n');
      buf = lines.pop();
      for (const line of lines) {
        if (!line.startsWith('data:')) continue;
        const data = line.slice(5).trim();
        if (data === '[DONE]') { finished = true; break; }
        const event = JSON.parse(data);
        const choice = event.choices?.[0];
        if (event.error || (max_tokens && choice?.finish_reason === 'length')) throw new Error('failed');
        const delta = choice?.delta?.content;
        if (delta) { text += delta; append?.(text); }
        total = event.usage?.total_tokens ?? total;
      }
      if (finished) break;
    }
  } finally { await reader.cancel().catch(() => {}); }
  if (!finished || !text.trim()) throw new Error(finished ? 'failed' : 'offline');
  return { text, total };
}
function restore(op) {
  if (!op?.prompt) return;
  if (!draft()) $('draft').value = op.prompt;
  else unsent.push({prompt:op.prompt});
}
function stop() {
  restore(job);
  job?.abort();
  job = null;
  status = '';
  redraw();
  paint();
}
async function run(kind, key, retry) {
  if (job) return;
  const op = job = new AbortController();
  op.kind = kind;
  const { signal } = op;
  status = '';
  // Capture before the asynchronous session refresh so edits during it are a new draft.
  if (kind === 'send') {
    op.prompt = retry ? retry.prompt : draft();
    if (retry) unsent.splice(unsent.indexOf(retry), 1);
    else $('draft').value = '';
  }
  redraw();
  paint();
  try {
    await refresh(signal, key);
    signal.throwIfAborted();
    if (kind === 'connect') return;
    if (kind === 'compact') {
      const result = await compact({
        messages, limit: model.context, draft, current: () => job === op,
        progress(pass, n, count) {
          status = t('正在总结 · 第 ' + pass + ' 轮', 'Summarizing · pass ' + pass) + ' · ' + n + '/' + count;
          paint();
        },
        async generate(history, max) {
          const result = await stream(history, signal, max);
          await refresh(signal);
          return result.text;
        },
      });
      signal.throwIfAborted();
      messages = result;
      status = '';
    } else {
      if (!op.prompt.trim()) return;
      const user = {role:'user', content:op.prompt};
      bubble(user);
      const live = bubble({role:'assistant', content:'…'});
      const history = [...messages, user].map(({role, content}) => ({role, content}));
      const {text, total} = await stream(history, signal, undefined, value => {
        live.data = value;
        $('log').scrollTop = $('log').scrollHeight;
      });
      signal.throwIfAborted();
      messages.push(user, {role:'assistant', name:model.name, content:text, stats:{total_tokens:total}});
      op.prompt = null;
    }
  } catch (error) {
    if (job !== op) return;
    if (['auth', 'wrong', 'limit'].includes(error.message)) { needsKey = true; session = '-'; }
    status = errors[error.message] || errors.offline;
    if (kind === 'compact') status += t(' 原对话已保留。', ' Original chat retained.');
  } finally {
    if (job === op) {
      restore(op);
      job = null;
      redraw();
      paint();
    }
  }
}
$('login').onsubmit = e => {
  e.preventDefault();
  const key = $('key').value;
  $('key').value = '';
  run('connect', key);
};
$('retry').onclick = () => run('connect');
$('reset').onclick = () => { messages = []; stop(); unsent.length = 0; run('connect'); };
$('compact').onclick = () => run('compact');
$('send').onclick = () => job ? stop() : run('send');
$('draft').oninput = paint;
$('draft').onkeydown = e => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !job && !matchMedia('(pointer: coarse)').matches) {
    e.preventDefault();
    $('send').click();
  }
};
window.addEventListener('offline', () => { stop(); status = errors.offline; paint(); });
if (window.visualViewport) {
  visualViewport.addEventListener('resize', fit);
  visualViewport.addEventListener('scroll', fit);
}
window.addEventListener('resize', fit);
window.addEventListener('orientationchange', fit);
fit();
run('connect');
