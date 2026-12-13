// The `/admin` page: the gateway it was served by, its models, its settings and the record of what happened.
//
// Everything it shows comes from `/plinth/v1/...` on the same origin. It holds no key: the sign-in form's value goes
// straight to `POST /plinth/v1/admin/login` and is forgotten, and the only credential this script keeps is the CSRF token
// of the session, in a variable of this page (never in storage, never in a URL). That token is what the gateway checks on
// every request that changes something, so a page on another site can drive nothing with the browser's cookie.
import {
  detectLang, otherLang, t, mapStatus, mapNet, mapModels, mapSession, mapSettings, mapAudit,
  buildPatch, validateSettings, needsLogin, canChange, canRead, loginNoteKey, gpuLine, ctxLine, tputLine, clientLine,
  showLanWarning, modelState, auditLine, fmtUptime,
} from './state.mjs';

const state = {
  lang: detectLang(document.documentElement.lang || navigator.language),
  session: null,
  status: null,
  net: null,
  models: [],
  settings: null,
  loaded: null,
  audit: [],
  busy: false,
  error: '',
  notice: '',
  fieldErrors: {},
};

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
};
const label = (key, vars) => t(state.lang, key, vars);

/* ---------- words ---------- */

function applyLanguage() {
  document.documentElement.lang = state.lang;
  document.title = `${label('title')} · Plinth`;
  document.querySelectorAll('[data-i18n]').forEach((n) => {
    // An input's placeholder and an option's text are set the same way; nothing here is markup.
    n.textContent = label(n.dataset.i18n);
  });
  document.querySelectorAll('[data-i18n-attr]').forEach((n) => {
    const [attr, key] = n.dataset.i18nAttr.split('|');
    n.setAttribute(attr, label(key));
  });
  $('lang').textContent = otherLang(state.lang) === 'zh-CN' ? '中文' : 'EN';
  render();
}

/* ---------- the gateway ---------- */

const NON_GET = (method) => method !== undefined && method.toUpperCase() !== 'GET';

/** One request. `x-plinth-csrf` rides on everything that changes something, when there is a session. */
async function api(path, options = {}) {
  const headers = Object.assign({ Accept: 'application/json' }, options.headers || {});
  if (options.body !== undefined) headers['Content-Type'] = 'application/json';
  if (NON_GET(options.method) && state.session?.csrf) headers['x-plinth-csrf'] = state.session.csrf;
  const r = await fetch(path, { ...options, headers, cache: 'no-store', credentials: 'same-origin' });
  let body = null;
  try {
    body = await r.json();
  } catch {
    body = null;
  }
  // 401 on a management route with a session that just ended: the page asks for the key again.
  if (r.status === 401 && state.session?.authenticated) {
    state.session = { ...state.session, authenticated: false, csrf: '', expiresIn: 0 };
    state.notice = 'session_expired';
  }
  return { status: r.status, body };
}

async function refreshSession() {
  const { status, body } = await api('/plinth/v1/admin/session');
  if (status !== 200) {
    state.error = body?.error?.message || `HTTP ${status}`;
    render();
    return;
  }
  state.session = mapSession(body, state.lang);
  render();
}

async function refreshStatus() {
  const { status, body } = await api('/plinth/v1/status');
  state.httpStatus = status;
  if (status === 200) state.status = mapStatus(body, state.lang);
  render();
}

async function refreshNet() {
  const { status, body } = await api('/plinth/v1/net');
  if (status === 200) state.net = mapNet(body);
  render();
}

async function refreshModels() {
  const { status, body } = await api('/plinth/v1/models');
  if (status !== 200) {
    state.error = body?.error?.message || `HTTP ${status}`;
    render();
    return;
  }
  state.models = mapModels(body);
  render();
}

async function refreshSettings() {
  const { status, body } = await api('/plinth/v1/admin/settings');
  if (status !== 200) return;
  state.settings = mapSettings(body);
  state.loaded = JSON.parse(JSON.stringify(state.settings));
  fillSettingsForm();
  render();
}

async function refreshAudit() {
  const { status, body } = await api('/plinth/v1/admin/audit?limit=50');
  if (status !== 200) return;
  state.audit = mapAudit(body);
  render();
}

async function refreshAll() {
  await refreshSession();
  // A page that has not signed in yet on a gateway in key mode must send nothing to the management routes: each refused
  // request used to be counted as a wrong key, and four opened tabs (status and net, and each browser asking for
  // /favicon.ico) were enough to limit the address, so the sign-in's own first refresh got 429 for the rest of the minute.
  // The reads stay open on a local-only gateway, in the no-key LAN mode, and on this PC under the loopback exemption;
  // `canRead` reads the gateway's own answer for this request (`read_without_session`) for the last one, and that is the
  // local read-only panel. Write controls stay closed until a sign-in: the hint is only about reading.
  if (!canRead(state.session)) {
    render();
    return;
  }
  // Reading the dashboard is open on this PC even when nothing may be changed (0.1.7 rules); the login form is what turns
  // the switches, the model buttons and the settings on.
  await Promise.all([refreshStatus(), refreshNet()]);
  if (!canChange(state.session)) {
    render();
    return;
  }
  await Promise.all([refreshModels(), refreshSettings(), refreshAudit()]);
}

/* ---------- the sign-in ---------- */

async function signIn(event) {
  event.preventDefault();
  const key = $('logininput').value.trim();
  if (!key) return;
  $('login-error').hidden = true;
  state.busy = true;
  render();
  const { status, body } = await api('/plinth/v1/admin/login', { method: 'POST', body: JSON.stringify({ key }) });
  $('logininput').value = '';
  state.busy = false;
  if (status !== 200) {
    $('login-error').textContent = status === 429 ? label('login_locked') : status === 503 ? label('login_unavailable') : label('login_wrong');
    $('login-error').hidden = false;
    render();
    return;
  }
  state.session = mapSession(body, state.lang);
  state.notice = '';
  render();
  await refreshAll();
}

async function signOut() {
  await api('/plinth/v1/admin/logout', { method: 'POST', body: '{}' });
  state.session = null;
  state.status = null;
  state.settings = null;
  state.models = [];
  state.audit = [];
  state.notice = 'logged_out';
  await refreshSession();
  // The reads may still be open without a session (the local-only gateway, the no-key LAN mode, or this PC under the
  // loopback exemption): show that read-only panel again, rather than an empty page until a shown tab asks again.
  if (canRead(state.session)) await Promise.all([refreshStatus(), refreshNet()]);
}

/* ---------- settings form ---------- */

/** The engine picker of the models card: "auto" plus every engine the program knows. */
function drawEngineSelect() {
  const sel = $('engine-select');
  const list = state.settings?.engines || [];
  const current = sel.value;
  sel.replaceChildren(el('option', '', label('engine_auto')), ...list.map((e) => el('option', '', e.label)));
  [...sel.options].forEach((o, i) => {
    o.value = i === 0 ? '' : list[i - 1].id;
  });
  // The person's choice in the settings ("engine for new loads") is what the picker starts on; "choose for the model"
  // (the empty value) stays available.
  const preferred = state.settings?.loadDefault;
  sel.value = list.some((e) => e.id === current) ? current : list.some((e) => e.id === preferred) ? preferred : '';
  sel.disabled = !canChange(state.session);
}

function fillSettingsForm() {
  const s = state.settings;
  drawEngineSelect();
  if (!s) return;
  $('s-library').value = s.library.active;
  $('s-library-known').replaceChildren(...s.library.known.map((p) => el('option', '', p)));
  $('s-engine-default').replaceChildren(
    el('option', '', label('engine_auto')),
    ...s.engines.map((e) => el('option', '', e.label)),
  );
  const select = $('s-engine-default');
  [...select.options].forEach((o, i) => {
    o.value = i === 0 ? '' : s.engines[i - 1].id;
  });
  select.value = s.loadDefault || '';
  $('s-proxy').value = s.proxy;
  $('s-order').value = s.sources.order;
  $('s-hf-endpoints').value = s.sources.hfEndpoints;
  $('s-ms-endpoints').value = s.sources.modelscopeEndpoints;
  $('s-gh-mirrors').value = s.sources.githubMirrors;
  $('s-lan-on').checked = s.lan.enabled;
  $('s-lan-key').checked = s.lan.requireKey;
  $('s-lan-mgmt').checked = s.lan.managementRemote;
  $('s-port').value = s.lan.port;
  $('s-update-mode').value = s.updates.mode;
  $('s-update-endpoint').value = s.updates.endpoint;
  $('s-hf-token').value = '';
  $('s-ms-token').value = '';
  $('s-mgmt-key').value = '';
  $('s-access-key').value = '';
  $('s-hf-token-state').textContent = label(s.secrets.hfTokenSet ? 'secret_set' : 'secret_unset');
  $('s-ms-token-state').textContent = label(s.secrets.modelscopeTokenSet ? 'secret_set' : 'secret_unset');
  $('s-mgmt-key-state').textContent = label(s.secrets.managementKeySet ? 'secret_set' : 'secret_unset');
  $('s-access-key-state').textContent = label(s.secrets.accessKeySet ? 'secret_set' : 'secret_unset');
  setFormEnabled();
  // The engine list is redrawn from the settings answer (builds, latest, why) and keeps its own buttons.
  drawEngines();
}

/** The settings form is editable only for a signed-in page of a program that writes settings; otherwise it says why. */
function setFormEnabled() {
  const signedIn = canChange(state.session);
  const enabled = !!state.settings?.editable && signedIn;
  for (const n of document.querySelectorAll('#settingsform input, #settingsform select, #settingsform textarea, #settingsform button')) {
    n.disabled = !enabled;
  }
  $('settings-locked').hidden = signedIn || !state.session;
  $('settings-readonly').hidden = !state.settings || state.settings.editable || !signedIn;
}

function readForm() {
  return {
    library: $('s-library').value.trim(),
    loadDefault: $('s-engine-default').value,
    proxy: $('s-proxy').value.trim(),
    order: $('s-order').value,
    hfEndpoints: $('s-hf-endpoints').value,
    msEndpoints: $('s-ms-endpoints').value,
    ghMirrors: $('s-gh-mirrors').value,
    lanOn: $('s-lan-on').checked,
    lanKey: $('s-lan-key').checked,
    lanMgmt: $('s-lan-mgmt').checked,
    port: $('s-port').value,
    updateMode: $('s-update-mode').value,
    updateEndpoint: $('s-update-endpoint').value.trim(),
    hfToken: $('s-hf-token').value,
    modelscopeToken: $('s-ms-token').value,
    managementKey: $('s-mgmt-key').value,
    accessKey: $('s-access-key').value,
  };
}

async function saveSettings(event) {
  if (event) event.preventDefault();
  if (!state.settings || state.busy) return;
  const form = readForm();
  state.fieldErrors = validateSettings(form);
  state.error = '';
  if (Object.keys(state.fieldErrors).length) {
    $('settings-invalid').textContent = label(Object.values(state.fieldErrors)[0]);
    $('settings-invalid').hidden = false;
    render();
    return;
  }
  $('settings-invalid').hidden = true;
  const patch = buildPatch(form, state.loaded);
  const replacedManagementKey = typeof patch.secrets?.management_key === 'string';
  if (replacedManagementKey && patch.lan) {
    $('settings-invalid').textContent = label('separate_management');
    $('settings-invalid').hidden = false;
    return;
  }
  if (replacedManagementKey && !window.confirm(label('confirm_management'))) return;
  if (!Object.keys(patch).length) {
    state.notice = 'nothing_changed';
    render();
    return;
  }
  state.busy = true;
  $('settings-saved').hidden = true;
  render();
  const { status, body } = await api('/plinth/v1/admin/settings', { method: 'POST', body: JSON.stringify(patch) });
  state.busy = false;
  if (status !== 200) {
    $('settings-error').textContent = label('error_generic', { message: body?.error?.message || `HTTP ${status}` });
    $('settings-error').hidden = false;
    render();
    return;
  }
  $('settings-error').hidden = true;
  state.settings = mapSettings(body);
  state.loaded = JSON.parse(JSON.stringify(state.settings));
  fillSettingsForm();
  $('settings-saved').hidden = false;
  state.error = '';
  // A replaced access key ends every admin session at once (the gateway says so before it answers): this tab has to
  // sign in again with the new key, and the person should be told why rather than only see "session expired".
  const replacedAccessKey = typeof patch.secrets?.access_key === 'string';
  // A new port moves the listener away from this address: the page follows it, or every later poll would fail.
  const movedTo = patch.lan?.port && state.settings?.lan?.port ? state.settings.lan.port : null;
  if (movedTo && movedTo !== location.port) {
    const next = `${location.protocol}//${location.hostname}:${movedTo}/admin`;
    state.notice = 'port_note';
    render();
    setTimeout(() => location.replace(next), 1200);
    return;
  }
  await Promise.all([refreshSession(), refreshStatus(), refreshNet(), refreshAudit()]);
  if ((replacedAccessKey || replacedManagementKey) && !state.session?.authenticated) {
    state.notice = replacedManagementKey ? 'management_changed' : 'access_key_changed';
    render();
  }
}

async function engineAction(id, action) {
  if (state.busy) return;
  state.busy = true;
  state.error = '';
  render();
  const { status, body } = await api('/plinth/v1/admin/engines', { method: 'POST', body: JSON.stringify({ id, action, confirm: true }) });
  state.busy = false;
  if (status !== 200) {
    state.error = body?.error?.message || `HTTP ${status}`;
  }
  await Promise.all([refreshSettings(), refreshAudit()]);
}

/* ---------- what is drawn ---------- */

function render() {
  const session = state.session;
  const online = !!state.status?.connected;
  if (!session) {
    $('conn').dataset.state = 'wait';
    $('conn').textContent = label('connecting');
  } else {
    $('conn').dataset.state = online ? 'ok' : 'bad';
    $('conn').textContent = label(online ? 'online' : 'offline');
  }

  const login = needsLogin(session);
  $('login').hidden = !login;
  const loginNote = loginNoteKey(session);
  $('login-note').textContent = loginNote ? label(loginNote) : '';
  if (session?.authenticated) {
    $('session-pill').hidden = false;
    $('session-pill').dataset.state = 'ok';
    $('session-pill').textContent = `${label('session_pill')} · ${label('session_left', { n: session.expiresIn > 0 ? fmtUptime(session.expiresIn, state.lang) : '—' })}`;
    $('logout').hidden = false;
  } else {
    $('session-pill').hidden = true;
    $('logout').hidden = true;
  }

  // The buttons that fetch a management route are offered only when this page may read one: before a sign-in on a key
  // gateway that is not yet, and the buttons must not send what the page may not ask for.
  const readable = canRead(session);
  $('refresh').disabled = !readable;
  $('audit-refresh').disabled = !readable;
  $('stop').disabled = !canChange(session) || !state.status?.model;

  if (!state.status) {
    $('model-pill').dataset.state = 'wait';
    $('model-pill').textContent = '—';
    setFormEnabled();
    drawAudit();
    return;
  }
  const s = state.status;
  $('model-pill').dataset.state = s.model ? 'ok' : 'idle';
  const pct = s.state === 'loading' && s.progress != null ? ` ${Math.round(s.progress * 100)}%` : '';
  // Worded here, not in the mapping, so switching the language updates the pill with the rest of the page.
  $('model-pill').textContent = s.model ? `${label(s.state === 'ready' ? 'running' : s.state)}${pct}` : label('idle');
  $('f-model').textContent = s.model || label('none');
  $('f-engine').textContent = s.engine || label('none');
  $('f-ctx').textContent = ctxLine(s, state.lang) || '—';
  $('f-tput').textContent = tputLine(s, state.lang) || '—';
  $('f-port').textContent = s.port ? String(s.port) : '—';
  $('f-uptime').textContent = s.connected ? fmtUptime(s.uptime, state.lang) : '—';
  $('f-version').textContent = s.version || '—';
  $('f-bind').textContent = s.listen || '—';

  drawGpus(s);
  const log = $('log');
  log.textContent = s.recent.length ? s.recent.join('\n') : '';
  $('log-empty').hidden = s.recent.length > 0;

  const lan = state.net?.lan || s.lan;
  $('lan-pill').dataset.state = lan.enabled ? (lan.require_key ? 'ok' : 'warn') : 'idle';
  $('lan-pill').textContent = lan.enabled ? label(lan.require_key ? 'lan_pill_key' : 'lan_pill_no_key') : label('lan_pill_off');
  $('lan-warning').hidden = !showLanWarning(lan);
  $('lan-note').textContent = !state.net?.canSwitch && !canChange(session) ? label('lan_unavailable') : lan.enabled ? label(lan.require_key ? 'lan_note_key' : 'lan_note_no_key') : label('lan_note_off');

  drawUrls();
  drawClients(state.net?.clients?.length ? state.net.clients : s.clients);
  drawModels();
  drawEngines();
  setFormEnabled();
  const err = state.error ? $('models-error') : null;
  if (err) {
    err.hidden = false;
    err.textContent = state.error;
  } else {
    $('models-error').hidden = true;
  }
  if (state.notice) {
    $('settings-invalid').textContent = label(state.notice);
    $('settings-invalid').hidden = false;
  }
  drawAudit();
}

function drawGpus(status) {
  const box = $('gpus');
  box.replaceChildren();
  const cards = status?.gpu?.cards || [];
  $('gpus-empty').hidden = cards.length > 0;
  for (const c of cards) {
    const li = el('li');
    li.append(el('span', 'grow', gpuLine(c, state.lang)));
    box.append(li);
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
      left.append(el('div', 't-meta', label(kind)), el('code', '', url));
      const b = el('button', 'btn ghost sm', label('copy'));
      b.type = 'button';
      b.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(url);
          b.textContent = label('copied');
          setTimeout(() => (b.textContent = label('copy')), 1500);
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
  const can = canChange(state.session);
  $('stop').disabled = state.busy || !can || !state.status?.model;
  for (const m of state.models) {
    const view = modelState(state.status, m);
    const li = el('li', `model${m.loaded ? ' running' : ''}`);
    const info = el('div', 'grow');
    const sub = [`${m.size}${m.shards > 1 ? ` · ${label('shards', { n: m.shards })}` : ''}`];
    if (m.loaded) sub.push(label('running'));
    if (view.state === 'loading') sub.push(view.pct != null ? label('loading_pct', { pct: Math.round(view.pct * 100) }) : label('loading'));
    if (view.state === 'failed') sub.push(label('failed'));
    info.append(el('div', 'name', m.name), el('div', 'sub', sub.join(' · ')));
    const b = el('button', 'btn sm', m.loaded ? label('running') : label('switch'));
    b.type = 'button';
    b.disabled = state.busy || !can || m.loaded || view.state === 'loading';
    b.addEventListener('click', () => loadModel(m.id));
    li.append(info, b);
    box.append(li);
  }
  if (state.status?.error) {
    const li = el('li', 'notice error');
    li.textContent = state.status.error;
    box.append(li);
  }
}

function drawEngines() {
  const box = $('engines');
  if (!box) return;
  box.replaceChildren();
  const s = state.settings;
  if (!s) return;
  const can = canChange(state.session) && s.editable;
  for (const e of s.engines) {
    const li = el('li');
    const info = el('div', 'grow');
    const installed = e.builds.length ? e.builds.map((b) => `${b.version || '—'}${b.current ? ' •' : ''}`).join(', ') : label('engine_none');
    const bits = [installed];
    if (e.latest) bits.push(`${label('engine_latest')} ${e.latest}`);
    info.append(el('div', 'name', e.label), el('div', 'sub', bits.join(' · ')));
    li.append(info);
    const row = el('div', 'row-actions');
    if (e.updateAvailable && e.canUpdate) {
      const b = el('button', 'btn sm', label('engine_update'));
      b.type = 'button';
      b.disabled = !can || state.busy;
      b.addEventListener('click', () => engineAction(e.id, 'update'));
      row.append(b);
    }
    if (e.builds.length > 1) {
      const b = el('button', 'btn ghost sm', label('engine_rollback'));
      b.type = 'button';
      b.disabled = !can || state.busy;
      b.addEventListener('click', () => engineAction(e.id, 'rollback'));
      row.append(b);
    }
    if (e.canUpdate && !e.latest) {
      const b = el('button', 'btn ghost sm', label('engine_check'));
      b.type = 'button';
      b.disabled = !can || state.busy;
      b.addEventListener('click', () => engineAction(e.id, 'check'));
      row.append(b);
    }
    if (!e.canUpdate && e.why) info.append(el('div', 'sub warn', label('engine_why', { why: e.why })));
    li.append(row);
    box.append(li);
  }
}

function drawAudit() {
  const box = $('auditlist');
  box.replaceChildren();
  $('audit-empty').hidden = state.audit.length > 0;
  for (const e of state.audit) {
    const line = auditLine(e, state.lang);
    const tr = el('tr', e.ok ? '' : 'bad');
    tr.append(el('td', 'mono', line.time), el('td', '', line.action), el('td', 'mono', line.model), el('td', 'mono', line.remote), el('td', 'mono', line.actor), el('td', '', line.result));
    box.append(tr);
  }
}

/* ---------- actions ---------- */

async function loadModel(id) {
  if (state.busy) return;
  state.busy = true;
  state.error = '';
  render();
  const engine = $('engine-select').value;
  const body = { model: id };
  if (engine) body.engine = engine;
  const { status, body: answer } = await api('/plinth/v1/models/load', { method: 'POST', body: JSON.stringify(body) });
  state.busy = false;
  if (status !== 200 && status !== 202) {
    state.error = answer?.error?.message || `HTTP ${status}`;
  }
  await Promise.all([refreshStatus(), refreshModels(), refreshAudit()]);
}

async function stopModel() {
  if (state.busy) return;
  state.busy = true;
  state.error = '';
  render();
  const { status, body } = await api('/plinth/v1/stop', { method: 'POST', body: '{}' });
  state.busy = false;
  if (status !== 200) state.error = body?.error?.message || `HTTP ${status}`;
  await Promise.all([refreshStatus(), refreshModels(), refreshAudit()]);
}

/* ---------- wiring ---------- */

$('lang').addEventListener('click', () => {
  state.lang = otherLang(state.lang);
  applyLanguage();
  // The selects and the secret states are worded here, not by `data-i18n`.
  if (state.settings) fillSettingsForm();
});
$('refresh').addEventListener('click', () => {
  if (!canRead(state.session)) return;
  return Promise.all([refreshStatus(), refreshModels()]);
});
$('audit-refresh').addEventListener('click', () => {
  if (!canRead(state.session)) return;
  return refreshAudit();
});
$('stop').addEventListener('click', stopModel);
$('loginform').addEventListener('submit', signIn);
$('logout').addEventListener('click', signOut);
$('settingsform').addEventListener('submit', saveSettings);

applyLanguage();
drawEngineSelect();
refreshAll();

// A tab that is shown again may have been hidden across a sign-in (the shared cookie) or a sign-out/session end in
// another tab. Ask the session now (that route is never counted), and load the dashboard only when this page may read
// it; nothing polls while the tab is hidden. A tab that could only read before (the local read-only panel) has to load
// the model list, the settings and the audit when a sign-in elsewhere makes it able to change too.
document.addEventListener('visibilitychange', async () => {
  if (document.hidden) return;
  const wasReadable = canRead(state.session);
  const couldChange = canChange(state.session);
  await refreshSession();
  if (!canRead(state.session)) return;
  if (!wasReadable || (!couldChange && canChange(state.session))) await refreshAll();
  else await Promise.all([refreshStatus(), refreshNet()]);
});

// The dashboard keeps itself current; nothing polls while the tab is hidden.
setInterval(() => {
  if (!document.hidden && canChange(state.session)) refreshStatus();
}, 4000);
setInterval(() => {
  if (!document.hidden && canChange(state.session)) refreshModels();
}, 8000);
setInterval(() => {
  if (!document.hidden && canChange(state.session)) refreshNet();
}, 15000);
setInterval(() => {
  if (!document.hidden && canChange(state.session)) refreshAudit();
}, 15000);
setInterval(async () => {
  if (document.hidden) return;
  const readable = canRead(state.session);
  const couldChange = canChange(state.session);
  await refreshSession();
  // A sign-in in another tab lives in the same cookie, so this page learns of it on its next session answer. Load the
  // dashboard then instead of waiting for the four-second timer, so a tab opened before the sign-in catches up too —
  // also when it could read all along (the local panel) and only the change controls became available.
  const nowReadable = canRead(state.session);
  if ((!readable && nowReadable) || (!couldChange && canChange(state.session))) await refreshAll();
}, 60000);
