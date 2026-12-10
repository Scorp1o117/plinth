// The `/admin` page. Everything it shows comes from the gateway it was served by (`/plinth/v1/...`), same origin.
// It holds no secrets: a key typed here stays in `sessionStorage` of this tab and is only sent back to this origin.
import {
  detectLang, otherLang, t, mapStatus, mapNet, mapModels, clientLine,
  showLanWarning,
} from './state.mjs';

const KEY_STORE = 'plinth-admin-key';
const state = {
  lang: detectLang(document.documentElement.lang || navigator.language),
  key: sessionStorage.getItem(KEY_STORE) || '',
  status: null,
  net: null,
  models: [],
  busy: false,
  error: '',
};

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
};

/* ---------- words ---------- */

function label(lang, key) {
  return t(lang, key);
}

function applyLanguage() {
  document.documentElement.lang = state.lang;
  document.title = `${label(state.lang, 'title')} · Plinth`;
  document.querySelectorAll('[data-i18n]').forEach((n) => {
    n.textContent = label(state.lang, n.dataset.i18n);
  });
  document.querySelectorAll('[data-i18n-attr]').forEach((n) => {
    const [attr, key] = n.dataset.i18nAttr.split('|');
    n.setAttribute(attr, label(state.lang, key));
  });
  $('lang').textContent = otherLang(state.lang) === 'zh-CN' ? '中文' : 'EN';
  render();
}

/* ---------- the gateway ---------- */

async function api(path, options = {}) {
  const headers = Object.assign({ Accept: 'application/json' }, options.headers || {});
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (state.key) headers.Authorization = `Bearer ${state.key}`;
  const r = await fetch(path, { ...options, headers, cache: 'no-store' });
  let body = null;
  try {
    body = await r.json();
  } catch {
    body = null;
  }
  return { status: r.status, body };
}

async function refreshStatus() {
  const { status, body } = await api('/plinth/v1/status');
  state.status = mapStatus(body, state.lang);
  state.httpStatus = status;
  if (status === 401) {
    $('keybar').hidden = false;
  }
  render();
}

async function refreshNet() {
  const { status, body } = await api('/plinth/v1/net');
  if (status === 401) {
    $('keybar').hidden = false;
    return;
  }
  state.net = status === 200 ? mapNet(body) : null;
  render();
}

async function refreshModels() {
  const { status, body } = await api('/plinth/v1/models');
  if (status === 401) {
    $('keybar').hidden = false;
    return;
  }
  if (status !== 200) {
    state.error = body?.error?.message || `HTTP ${status}`;
    render();
    return;
  }
  state.models = mapModels(body);
  render();
}

/* ---------- what is drawn ---------- */

function render() {
  if (!state.status) {
    $('conn').dataset.state = 'wait';
    $('conn').textContent = label(state.lang, 'connecting');
    return;
  }
  const s = state.status;
  $('conn').dataset.state = s.connected ? 'ok' : 'bad';
  $('conn').textContent = label(state.lang, s.connected ? 'online' : 'offline');

  $('model-pill').dataset.state = s.model ? 'ok' : 'idle';
  $('model-pill').textContent = s.model ? s.stateLabel : label(state.lang, 'idle');
  $('f-model').textContent = s.model || label(state.lang, 'none');
  $('f-port').textContent = s.port ? String(s.port) : '—';
  $('f-uptime').textContent = s.uptimeLabel;
  const clients = state.net?.clients?.length ? state.net.clients : s.clients;
  $('f-clients').textContent = clients.length ? `${clients.length} · ${clients[0].ip}` : label(state.lang, 'none');
  $('f-bind').textContent = s.listen || '—';
  $('f-version').textContent = s.version || state.net?.program?.version || '—';

  const log = $('log');
  log.textContent = s.recent.length ? s.recent.join('\n') : '—';

  // LAN switches and warning
  const lan = state.net?.lan || s.lan;
  $('lan-pill').dataset.state = lan.enabled ? (lan.require_key ? 'ok' : 'warn') : 'idle';
  $('lan-pill').textContent = lan.enabled ? (lan.require_key ? label(state.lang, 'lan_note_key').split('：')[0] : label(state.lang, 'lan_note_no_key').split('（')[0]) : label(state.lang, 'lan_note_off');
  $('lan-warning').hidden = !showLanWarning(lan);
  $('lan-on').checked = !!lan.enabled;
  $('lan-key').checked = !!lan.require_key;
  $('lan-on').disabled = state.busy || !state.net?.canSwitch;
  $('lan-key').disabled = state.busy || !state.net?.canSwitch || !lan.enabled;
  $('lan-note').textContent = !state.net?.canSwitch ? label(state.lang, 'lan_unavailable') : lan.enabled ? label(state.lang, lan.require_key ? 'lan_note_key' : 'lan_note_no_key') : label(state.lang, 'lan_note_off');

  drawUrls();
  drawClients(clients);
  drawModels();
  drawProgram();

  const err = state.error ? $('models-error') : null;
  if (err) {
    err.hidden = false;
    err.textContent = state.error;
  }
}

function drawUrls() {
  const box = $('urls');
  box.replaceChildren();
  const port = state.net?.port || state.status?.port;
  const api = state.net?.urls?.length ? state.net.urls : port ? [`http://127.0.0.1:${port}/v1`] : [];
  const admin = state.net?.adminUrls?.length ? state.net.adminUrls : port ? [`http://127.0.0.1:${port}/admin`] : [];
  for (const [kind, list] of [['api_url', api], ['admin_url', admin]]) {
    for (const url of list) {
      const li = el('li');
      const left = el('div', 'grow');
      left.append(el('div', 't-meta', label(state.lang, kind)), el('code', '', url));
      const b = el('button', 'btn ghost sm', label(state.lang, 'copy'));
      b.type = 'button';
      b.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(url);
          b.textContent = label(state.lang, 'copied');
          setTimeout(() => (b.textContent = label(state.lang, 'copy')), 1500);
        } catch {
          b.textContent = url;
        }
      });
      li.append(left, b);
      box.append(li);
    }
  }
  if (!box.children.length) box.append(el('li', 'empty', '—'));
}

function drawClients(clients) {
  const box = $('clients');
  box.replaceChildren();
  $('clients-empty').hidden = clients.length > 0;
  for (const c of clients) {
    const line = clientLine(c, state.lang);
    const li = el('li');
    const who = el('div', 'who');
    who.append(el('code', '', line.ip), el('span', 'when', `${line.detail} · ${line.ago}${line.path ? ` · ${line.path}` : ''}`));
    li.append(who);
    box.append(li);
  }
}

function drawModels() {
  const box = $('modellist');
  box.replaceChildren();
  $('models-empty').hidden = state.models.length > 0;
  $('stop').disabled = state.busy || !state.status?.model;
  for (const m of state.models) {
    const li = el('li', `model${m.loaded ? ' running' : ''}`);
    const info = el('div', 'grow');
    info.append(el('div', 'name', m.name), el('div', 'sub', `${m.size}${m.shards > 1 ? ` · ${label(state.lang, 'shards').replace('{n}', m.shards)}` : ''}${m.loaded ? ` · ${label(state.lang, 'running')}` : ''}`));
    const b = el('button', 'btn sm', m.loaded ? label(state.lang, 'running') : m.id === state.status?.model ? label(state.lang, 'switch') : label(state.lang, 'load'));
    b.type = 'button';
    b.disabled = state.busy || m.loaded;
    b.addEventListener('click', () => loadModel(m.id));
    li.append(info, b);
    box.append(li);
  }
}

function drawProgram() {
  const p = state.net?.program;
  $('f-library').textContent = p?.library || label(state.lang, 'none');
  $('f-engines').textContent = Array.isArray(p?.engines) && p.engines.length
    ? p.engines.map((e) => (typeof e === 'string' ? e : `${e.label || e.id}${e.installed === false ? ' (—)' : ''}`)).join(', ')
    : label(state.lang, 'none');
  $('f-proxy').textContent = p?.proxy || label(state.lang, 'none');
}

/* ---------- actions ---------- */

async function loadModel(id) {
  if (state.busy) return;
  state.busy = true;
  state.error = '';
  render();
  const { status, body } = await api('/plinth/v1/models/load', { method: 'POST', body: JSON.stringify({ model: id }) });
  state.busy = false;
  if (status !== 200 && status !== 202) {
    state.error = body?.error?.message || `HTTP ${status}`;
  }
  await refreshStatus();
  await refreshModels();
}

async function stopModel() {
  if (state.busy) return;
  state.busy = true;
  state.error = '';
  render();
  const { status, body } = await api('/plinth/v1/stop', { method: 'POST', body: '{}' });
  state.busy = false;
  if (status !== 200) state.error = body?.error?.message || `HTTP ${status}`;
  await refreshStatus();
  await refreshModels();
}

async function setLan(enabled, requireKey) {
  state.busy = true;
  state.error = '';
  render();
  const { status, body } = await api('/plinth/v1/net', { method: 'POST', body: JSON.stringify({ enabled, require_key: requireKey }) });
  state.busy = false;
  if (status !== 200) {
    state.error = body?.error?.message || (status === 501 ? label(state.lang, 'lan_unavailable') : `HTTP ${status}`);
  }
  await refreshStatus();
  await refreshNet();
}

/* ---------- wiring ---------- */

$('lang').addEventListener('click', () => {
  state.lang = otherLang(state.lang);
  applyLanguage();
});
$('refresh').addEventListener('click', async () => {
  await Promise.all([refreshStatus(), refreshModels()]);
});
$('stop').addEventListener('click', stopModel);
$('lan-on').addEventListener('change', (e) => setLan(e.target.checked, $('lan-key').checked));
$('lan-key').addEventListener('change', (e) => setLan($('lan-on').checked, e.target.checked));
$('keyform').addEventListener('submit', async (e) => {
  e.preventDefault();
  state.key = $('keyinput').value.trim();
  if (state.key) sessionStorage.setItem(KEY_STORE, state.key);
  $('keyinput').value = '';
  $('keybar').hidden = true;
  await Promise.all([refreshStatus(), refreshNet(), refreshModels()]);
});

if (state.key) $('keybar').hidden = true;
applyLanguage();
refreshStatus();
refreshNet();
refreshModels();
setInterval(() => {
  if (!document.hidden) refreshStatus();
}, 4000);
setInterval(() => {
  if (!document.hidden) refreshNet();
}, 15000);
