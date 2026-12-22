// Monitor: live resource and model numbers (15 minutes of samples), and the request history with filters, charts and CSV export.
// Charts are drawn in SVG by js/charts.js. The page only updates when a sample arrives (once per second at most), and not at
// all while the window is hidden: Rust sends no samples then, and `visibilitychange` in store.js asks for a fresh snapshot on return.
import { $, esc, ico, toast, bad, go, tabBar, tabOf, hint, later, fmtMs, fmtTps, fmtNum, setVar, applyVars, gatewayBase } from '../util.js';
import { fadeIn, swapIn, tweenText } from '../motion.js';
import { S, syncMonitor } from '../store.js';
import { api } from '../api.js';
import { H, ensureModels, ensureBench, loadResults, rowOf, idOf, visionBadge, autoBadge, benchPanel, patchBench, loadInfo, liveTps, isLiveTps, engineName, buildText, optionsText, benchStats } from '../hub.js';
import { sparkHtml, sparkUpdate, barsHtml, lineHtml } from '../charts.js';
import { logsPanelHtml, scrollLogBox, appendLogLine, setLogLevel, copyLogLines, refreshLogLines, gatewayErrorHtml } from './logs.js';
import { t, th, ta, lz, raw, fmtTime } from '../i18n.js';

const el = () => $('[data-view=monitor]');
let lastModelState;
const M = { tab: 'live', range: '24h', model: '', hist: null, loading: false, exporting: false, exported: null, error: null, timer: null };

export const STATE = {
  idle: ['mist', 'info', lz('monitor.no_model_loaded')],
  loading: ['sand', 'clock', lz('monitor.loading')],
  ready: ['sage', 'success', lz('monitor.ready')],
  generating: ['ink', 'start', lz('common.generating')],
  error: ['rose', 'error', lz('common.error')],
};
/** The model state as a pill: colour by meaning, plus a glyph and a word, never colour alone. */
export const statePill = (state) => { const [c, i, t] = STATE[state] || STATE.idle; return `<span class="badge ${c} plain">${ico(i, true)}${esc(t)}</span>`; };
const pill = (kind, text) => `<span class="badge ${kind} plain">${esc(text)}</span>`;

const gib = (mib) => (mib / 1024).toFixed(mib >= 10240 ? 1 : 2);
const clock = (ms) => fmtTime(ms);
const stamp = (ms) => { const d = new Date(ms), p = (n) => String(n).padStart(2, '0'); return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`; };
const since = (ms) => { const s = Math.max(0, Math.round((Date.now() - ms) / 1000)); return s < 60 ? t('common.s', { s }) : s < 3600 ? t('common.min', { s: Math.floor(s / 60) }) : t('monitor.h', { s: Math.floor(s / 3600) }); };
const mean = (a) => { const v = a.filter((x) => x != null); return v.length ? v.reduce((x, y) => x + y, 0) / v.length : null; };
const set = (id, text) => { const e = document.getElementById(id); if (e && e.textContent !== text) e.textContent = text; };
/* A measured number moves to its new value instead of jumping to it (js/motion.js: monotone, exact landing). */
const setNum = (id, text) => tweenText(document.getElementById(id), text);
const setHtml = (id, html) => { const e = document.getElementById(id); if (e && e.dataset.k !== html) { e.dataset.k = html; e.innerHTML = html; } };
/** A small chart whose content was replaced: it fades in instead of blinking (a chart is read, so it never travels). */
const setChart = (id, html) => {
  const e = document.getElementById(id);
  if (!e || e.dataset.k === html) return;
  e.dataset.k = html; e.innerHTML = html; fadeIn(e);
};

/* ---------- page ---------- */
export function render() {
  M.tab = tabOf('monitor');
  if (!['live', 'api', 'bench', 'logs'].includes(M.tab)) M.tab = 'live';
  el().innerHTML = `
  <div class="page-head">
    <div><h1 class="t-display" id="h-monitor" tabindex="-1">${t('common.monitor')}</h1></div>
    <div class="chips" id="m-chips"></div>
  </div>
  ${tabBar('monitor')}
  <div id="m-live" role="tabpanel" aria-labelledby="vt-monitor-live" ${M.tab === 'live' ? '' : 'hidden'}></div>
  <div id="m-api" role="tabpanel" aria-labelledby="vt-monitor-api" ${M.tab === 'api' ? '' : 'hidden'}></div>
  <div id="m-benchtab" role="tabpanel" aria-labelledby="vt-monitor-bench" ${M.tab === 'bench' ? '' : 'hidden'}></div>
  <div id="m-logs" role="tabpanel" aria-labelledby="vt-monitor-logs" ${M.tab === 'logs' ? '' : 'hidden'}></div>`;
  ensureModels(); ensureBench();
  buildLive();
  if (M.tab === 'api') buildApi();
  if (M.tab === 'bench') buildBenchTab();
  if (M.tab === 'logs') { buildLogs(); loadHist(); }
  syncMonitor();
}

export function update(what) {
  if (document.hidden) return;
  if (['sample', 'mstate'].includes(what) && M.tab === 'live') paint();
  else if (what === 'mrequest') {
    if (M.tab === 'live') paint();
    else if (M.tab === 'logs') { clearTimeout(M.timer); M.timer = later(() => loadHist(true), 800); }
  } else if (what === 'refresh' && M.tab === 'live') paint();
  else if (what === 'instance' && M.tab === 'live') paint();
  else if (what === 'instance' && M.tab === 'bench') { paintBenchRun(); paintBenchList(); }
  else if (['refresh', 'remote', 'instance', 'gateway'].includes(what) && M.tab === 'api') buildApi();
  else if (what === 'gateway' && M.tab === 'logs') buildLogs();
  else if (what === 'bench') {
    // A running benchmark's tick moves only the visible tab's bar (issue #70). The compact overview copy and
    // the benchmark tab copy have different id prefixes because both panels exist in the monitor's DOM.
    const id = M.tab === 'bench' ? 'mon-bench-full' : 'mon-bench';
    if ((M.tab === 'live' || M.tab === 'bench') && document.getElementById(`${id}-bar`) && patchBench(document, id)) { /* patched in place */ }
    else if (M.tab === 'live') paint();
    else if (M.tab === 'bench') paintBenchRun();
    if (M.tab === 'bench') paintBenchList();
  } else if (what === 'hub') {
    if (M.tab === 'live') paint();
    else if (M.tab === 'bench') { paintBenchRun(); paintBenchList(); }
  } else if (what === 'log' && M.tab === 'logs') appendLogLine();
  else if (what === 'log-history' && M.tab === 'logs') buildLogs();
}

/* ---------- API ---------- */
function buildApi() {
  const root = $('#m-api');
  if (!root) return;
  const g = S.gateway, r = S.remote;
  const port = S.settings?.gateway_port || r?.port || 17870;
  // A listening gateway's own address, never one built from a settings port: while the API is closed that port can
  // belong to another program, and the card must not offer or copy that program's address as Plinth's.
  const base = gatewayBase(g);
  // The admin page is reachable on the loopback address while remote access is off (or not actually live); only a
  // gateway open to the network has a LAN admin address worth copying.
  const adminUrl = g?.listening
    ? (r?.live_remote ? (r?.admin_url || r?.admin_urls?.[0] || `http://127.0.0.1:${port}/admin`) : `http://127.0.0.1:${port}/admin`)
    : '';
  const keyOn = !!(r?.lan ? r.lan.require_key : r?.require_key);
  root.innerHTML = `<div class="grid g-7-5">
    <section class="card" aria-labelledby="h-api-gw">
      <header><h2 class="t-card" id="h-api-gw">${t('logs.unified_api')}</h2><span class="badge ${g?.listening ? 'sage' : 'mist'}">${g?.listening ? t('logs.on') : t('logs.off')}</span></header>
      <dl class="kv"><dt>${t('logs.address')}</dt><dd class="mono">${esc(base || t('app.service_not_connected'))}</dd><dt>${t('common.requests_handled')}</dt><dd>${g?.requests ?? 0}</dd><dt>${t('logs.current_model')}</dt><dd>${esc(g?.active_model || t('common.none'))}</dd></dl>
      ${g?.error ? `<div class="notice">${ico('warning')}<span>${gatewayErrorHtml(g.error)}</span></div>` : ''}
      ${base ? `<div class="chips pin-end"><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(base)}">${ico('copy', true)}<span>${t('common.copy_address')}</span></button></div>` : ''}
    </section>
    <section class="card" aria-labelledby="h-api-use">
      <header><h2 class="t-card" id="h-api-use">${t('monitor.client_access')}</h2><span class="badge mist">/v1</span></header>
      <p class="t-meta">${t('monitor.api_intro')}</p>
      <ul class="items">
        <li>${ico('api', true)}<span class="grow"><span class="t-item">${t('logs.address')}</span><span class="t-meta mono">${esc(base || t('app.service_not_connected'))}</span></span>${base ? `<button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(base)}">${ico('copy', true)}<span>${t('common.copy')}</span></button>` : ''}</li>
        <li>${ico('key', true)}<span class="grow"><span class="t-item">${t('monitor.keys_and_lan')}</span><span class="t-meta">${keyOn ? t('monitor.key_required_note') : t('monitor.key_settings_note')}</span></span><button class="btn btn-outline sm" data-action="goto" data-to="settings">${t('common.settings')}</button></li>
      </ul>
    </section>
    <section class="card span-all" aria-labelledby="h-api-admin">
      <header><h2 class="t-card" id="h-api-admin">${t('settings.admin_page')}</h2><span class="badge ${r?.enabled ? 'sage' : 'mist'}">${r?.enabled ? t('logs.on') : t('logs.off')}</span></header>
      <p class="t-meta">${t('monitor.web_admin_note')}</p>
      ${adminUrl ? `<div class="hl-row"><code class="mono grow">${esc(adminUrl)}</code><button class="btn btn-pebble sm" data-action="copy" data-copy="${esc(adminUrl)}">${ico('copy', true)}<span>${t('common.copy')}</span></button><button class="btn btn-ghost sm" data-action="goto" data-to="settings">${t('monitor.manage_remote_access')}</button></div>` : `<p class="t-meta">${t('app.service_not_connected')}</p>`}
    </section>
  </div>`;
  applyVars(root);
}

/* ---------- benchmark tab ---------- */
function buildBenchTab() {
  const root = $('#m-benchtab');
  if (!root) return;
  root.innerHTML = `<div class="grid g-7-5">
    <section class="card" aria-labelledby="h-benchrun"><header><h2 class="t-card" id="h-benchrun">${t('common.benchmark')}</h2><span class="badge mist" id="m-bench-model">${esc(S.instance.name || '')}</span></header><div id="m-bench-run">${benchPanel('mon-bench-full')}</div><p class="t-meta pin-end">${t('monitor.benchmark_note')}</p></section>
    <section class="card" aria-labelledby="h-benchwhy"><header><h2 class="t-card" id="h-benchwhy">${t('monitor.what_benchmark_measures')}</h2></header><p class="t-meta">${t('monitor.benchmark_explainer')}</p><div class="chips pin-end"><button class="btn btn-ghost sm" data-action="goto" data-to="monitor/live">${t('nav.overview')}</button></div></section>
  </div>
  <div id="m-bench-list"></div>`;
  applyVars(root);
  paintBenchRun();
  paintBenchList();
}

function paintBenchRun() {
  const box = document.getElementById('m-bench-run');
  if (!box || M.tab !== 'bench') return;
  const model = document.getElementById('m-bench-model');
  if (model && model.textContent !== (S.instance.name || '')) model.textContent = S.instance.name || '';
  const html = benchPanel('mon-bench-full');
  if (box.dataset.k !== html) { box.dataset.k = html; box.innerHTML = html; applyVars(box); }
}

/* ---------- request history + activity log ---------- */
function buildLogs() {
  const root = $('#m-logs');
  if (!root) return;
  root.innerHTML = `<div id="m-hist"></div><div class="monitor-logs">${logsPanelHtml()}</div>`;
  buildHist();
  scrollLogBox();
}

/* ---------- live ---------- */
const CARDS = [
  ['vram', 'gpu', lz('monitor.vram_used'), 'vramuse'],
  ['ram', 'ram', lz('common.memory'), 'ram'],
  ['util', 'gauge', lz('monitor.gpu_utilization'), null],
  ['temp', 'thermo', lz('monitor.gpu_temperature'), null],
  ['power', 'bolt', lz('monitor.gpu_power'), null],
];

function buildLive() {
  lastModelState = null; // the cards are new markup: their badge must be drawn again
  const spark = (k, icon, title, term) => `<section class="card mon-card" aria-labelledby="mh-${k}">
    <header><h2 class="t-card" id="mh-${k}">${title}</h2><span class="chip">${ico(icon, true)}<span id="mc-${k}-chip"></span></span></header>
    <p class="t-num mon-num tabular" id="mv-${k}">—</p>
    <p class="t-meta" id="mn-${k}"></p>
    ${k === 'vram' ? '<div id="m-other-gpus" class="t-meta"></div>' : ''}
    <div class="pin-end">${sparkHtml(t('monitor.last_15_minutes', { title })).replace('class="spark"', `class="spark" id="sp-${k}"`)}
    <div class="xl"><span>${t('monitor.15_min_ago')}</span><span>${t('monitor.now')}</span></div></div>
    ${term ? `<p class="t-meta mon-slot">${hint(term)}</p>` : '<p class="t-meta mon-slot" aria-hidden="true"></p>'}
  </section>`;
  $('#m-live').innerHTML = `
  <div id="m-empty"></div>
  <div class="mon-top" id="m-top">
    <div class="performance-strip">
      ${[['dc','monitor.generation','decode'], ['tt','monitor.time_to_first_token','ttft']].map(([id, key, term]) => `<section class="card">
        <h2 class="t-item">${t(key)} ${hint(term, '?')}${id === 'dc' ? '<span id="ms-live"></span>' : ''}</h2>
        <strong class="t-num tabular" id="ms-${id}">—</strong><p class="t-meta" id="ms-${id}-a"></p><div id="trend-${id}"></div>
      </section>`).join('')}
      <section class="card"><h2 class="t-item" id="mh-ctx">${t('monitor.context_used')} ${hint('ctxuse', '?')}</h2>
        <strong class="t-num tabular" id="mx-v">—</strong><p class="t-meta" id="mx-n"></p><div class="bar" id="mx-fill" aria-hidden="true" hidden><i></i></div>
      </section>
    </div>
    <div class="monitor-main">
    <section class="card" aria-labelledby="mh-speed">
      <header><h2 class="t-card" id="mh-speed">${t('monitor.speed')}</h2><span class="chip">${ico('gauge', true)}tok/s</span></header>
      <p class="t-meta" id="ms-cap"></p><div id="ms-chart"></div><p class="t-meta mon-slot" id="ms-note"></p>
      <p class="t-meta">${t('monitor.prefill')} ${hint('prefill', '?')} <b id="ms-pf">—</b> <span id="ms-pf-a"></span></p>
      <div id="m-bench" class="mon-bench"></div>
    </section>
    <section class="card" aria-labelledby="mh-state">
      <header><h2 class="t-card" id="mh-state">${t('common.models')}</h2><span id="m-pill"></span></header>
      <p class="t-item" id="m-name">—</p>
      <p class="t-meta" id="m-sub"></p>
      <div class="chips" id="m-tags"></div>
      <div class="bar indet" id="m-load" hidden role="progressbar" aria-label="${ta('common.load_progress')}"><i></i></div>
      <p class="t-meta" id="m-load-text" hidden></p>
      <p class="t-meta" id="m-err" hidden></p>
      <dl class="mon-speed tabular pin-end">
        <div><dt class="t-meta">${t('common.engine')}</dt><dd><b id="mm-eng">—</b><span class="t-meta" id="mm-build"></span></dd></div>
        <div><dt class="t-meta">${t('common.run_options')}</dt><dd><b id="mm-preset">—</b></dd></div>
        <div><dt class="t-meta">${t('monitor.loaded_at')}</dt><dd><b id="mm-since">—</b><span class="t-meta" id="mm-ago"></span></dd></div>
        <div><dt class="t-meta">${t('common.requests_handled')}</dt><dd><b id="mm-req">—</b><span class="t-meta" id="mm-port"></span></dd></div>
      </dl>
    </section>
    </div>
    <section class="card mini-chart" id="mx-history" hidden><h2 class="t-item">${t('monitor.context_per_request')}</h2><p class="t-meta" id="mx-cap"></p><div id="mx-chart"></div></section>
  </div>
  <div class="grid g-3" id="m-cards">${CARDS.map((c) => spark(...c)).join('')}
    <section class="card mon-card" aria-labelledby="mh-eng">
      <header><h2 class="t-card" id="mh-eng">${t('monitor.engine_process')}</h2><span class="chip">${ico('cpu', true)}<span id="me-chip">llama.cpp</span></span></header>
      <p class="t-num mon-num tabular" id="me-v">—</p>
      <p class="t-meta" id="me-n"></p>
      <p class="t-meta" id="me-self"></p>
      <p class="t-meta pin-end" id="me-upd"></p>
    </section>
  </div>`;
  paint();
}

function paint() {
  const root = $('#m-live');
  if (!root || M.tab !== 'live') return;
  const { sample: s, model: m, series, recent, available } = S.mon;
  const empty = $('#m-empty');
  if (available === false) {
    $('#m-top').hidden = true; $('#m-cards').hidden = true;
    empty.innerHTML = `<section class="card"><div class="empty"><p class="t-item">${t('monitor.nothing_recorded_yet')}</p><p class="t-meta">${t('monitor.plinth_starts_recording_vram_memory')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="prepare">${ico('prepare', true)}${t('common.go_to_prepare')}</button><button class="btn btn-ghost sm" data-action="goto" data-to="workspace">${ico('studio', true)}${t('monitor.back_to_studio')}</button></div></div></section>`;
    return;
  }
  empty.innerHTML = '';
  $('#m-top').hidden = false; $('#m-cards').hidden = false;
  const g = s?.gpus?.[0];
  setHtml('m-chips', `${g ? `<span class="chip">${ico('gpu', true)}${esc(g.name.replace('NVIDIA GeForce ', ''))}</span><span class="chip line">${th('monitor.data_from', { source: g.source })}</span>` : `<span class="chip line">${t('monitor.no_gpu_data')}</span>`}${S.mon.status ? `<span class="chip line">${th('monitor.once_every_s', { interval_ms: raw((S.mon.status.interval_ms / 1000).toFixed(0)) })}</span>` : ''}`);

  // model
  const st = m?.state || 'idle';
  if (st !== lastModelState) { setHtml('m-pill', statePill(st)); swapIn($('#m-pill')?.firstElementChild); lastModelState = st; }
  set('m-name', m?.alias || '');
  $('#m-top .mon-speed').hidden = st === 'idle';
  const eng = { llama_cpp: 'llama.cpp', ninfer: 'NInfer', strata: 'Strata', polystrata: 'PolyStrata', basalt: t('common.basalt_engine'), kvmem: 'KVMem' }[m?.engine] || '';
  const sub = st === 'idle' ? t('monitor.start_a_model_and_its')
    : st === 'loading' ? t('monitor.is_loading_the_model_onto', { eng, state_since_ms: since(m.state_since_ms) })
    : st === 'error' ? t('monitor.the_model_isnt_running')
    : `${st === 'generating' ? `${m.requests_in_flight || 1} ${t('monitor.requests_in_progress')}` : t('monitor.idle_waiting_for_requests')} ${t('monitor.in_this_state_for', { state_since_ms: since(m.state_since_ms) })}`;
  set('m-sub', sub);
  // what is running: engine and its build, run options, since when, how many requests
  const inst = S.instance, up = st !== 'idle' && st !== 'error';
  const build = S.engines?.find((e) => e.id === m?.engine)?.build || '';
  const saved = S.settings?.presets?.[inst?.repo]?.[inst?.file];
  const t0 = inst?.started_ms || (up ? m.state_since_ms : 0);
  set('mm-eng', up && eng ? eng : '—');
  set('mm-build', up ? build.replace(/^llama\.cpp\s*/, '') : '');
  set('mm-preset', up ? (saved ? t('monitor.changed_by_you') : t('common.recommended')) : '—');
  set('mm-since', up && t0 ? clock(t0) : '—');
  set('mm-ago', up && t0 ? t('monitor.ago', { t0: since(t0) }) : '');
  set('mm-req', up ? fmtNum(m.requests_total || 0) : '—');
  set('mm-port', up && inst?.port ? t('monitor.port', { port: inst.port }) : '');
  const load = $('#m-load'), loadTxt = $('#m-load-text');
  load.hidden = st !== 'loading'; loadTxt.hidden = st !== 'loading';
  if (st === 'loading') {
    const li = loadInfo(m);
    load.classList.toggle('indet', li.pct == null);
    if (li.pct == null) load.removeAttribute('aria-valuenow'); else load.setAttribute('aria-valuenow', String(Math.round(li.pct * 100)));
    setVar(load, '--p', li.pct ?? 0.4);
    set('m-load-text', li.estimate ? t('monitor.this_is_estimated_from_earlier', { text: li.text }) : li.text);
  }
  // how it was loaded and what it can do
  const tags = [];
  if (up && inst?.origin === 'auto') tags.push(autoBadge());
  if (up) { const vr = rowOf(inst?.library_id || idOf(inst?.repo, inst?.file)); if (vr?.vision) tags.push(visionBadge(vr)); }
  setHtml('m-tags', tags.join(''));
  $('#m-tags').hidden = !tags.length;
  setHtml('m-bench', benchPanel('mon-bench', true)); applyVars($('#m-bench'));
  const err = $('#m-err'); err.hidden = st !== 'error' || !m.error; if (!err.hidden) set('m-err', m.error);

  // speed
  const cur = m?.engine_speed || m?.last_speed || {}, avg = m?.avg_speed || {};
  const live = isLiveTps(m), dcNow = liveTps(m);
  const lastR = [...recent].reverse().find((r) => r.ttft_ms != null);
  set('ms-pf', cur.prefill_tps != null ? `${fmtTps(cur.prefill_tps)} tok/s` : '—');
  set('ms-pf-a', avg.prefill_tps != null ? t('monitor.average', { prefill_tps: fmtTps(avg.prefill_tps) }) : '');
  setNum('ms-dc', dcNow != null ? `${fmtTps(dcNow)} tok/s` : '—');
  set('ms-live', live ? t('monitor.live') : '');
  set('ms-dc-a', live ? t('common.generating') : avg.decode_tps != null ? t('monitor.average_2', { decode_tps: fmtTps(avg.decode_tps) }) : '');
  set('ms-tt', lastR ? fmtMs(lastR.ttft_ms) : '—');
  const ttAvg = mean(recent.map((r) => r.ttft_ms));
  set('ms-tt-a', ttAvg != null ? t('monitor.average_3', { ttAvg: fmtMs(ttAvg) }) : '');
  set('ms-note', live ? t('monitor.for_an_answer_being_generated') : cur.decode_tps == null && !lastR ? '' : th('monitor.current_is_the_speed_the', { engine_speed: raw(m?.engine_speed ? t('monitor.reported_by_the_engine') : t('monitor.from_the_latest_answer')) }));

  // context
  const fillBar = $('#mx-fill');
  fillBar.hidden = m?.ctx_used == null || !m.ctx_max;
  if (!fillBar.hidden) {
    const p = Math.min(1, m.ctx_used / m.ctx_max);
    setVar(fillBar, '--p', p);
    set('mx-v', `${fmtNum(m.ctx_used)} / ${fmtNum(m.ctx_max)}`);
    set('mx-n', `${th('monitor.used', { p: raw((p * 100).toFixed(p < 0.1 ? 1 : 0)) })} ${m.ctx_source === 'slots' ? t('monitor.from_the_engines_current_chat') : t('monitor.from_the_latest_request')}`);
  } else {
    set('mx-v', '—');
    set('mx-n', st === 'idle' ? '' : st === 'loading' ? t('monitor.shown_once_the_model_is') : t('monitor.the_engine_hasnt_reported_yet'));
  }

  // Request charts use recorded counts only.
  const nth = (i, n) => (i === n - 1 ? t('common.latest') : th('monitor.ago_2', { i: raw(n - 1 - i) }));
  const noReq = `<p class="t-item">${t('monitor.no_requests_recorded_yet')}</p><p class="t-meta">${t('monitor.ask_it_something_and_the')}</p>`;
  const withSpeed = recent.filter((r) => r.decode_tps != null);
  setHtml('ms-cap', withSpeed.length ? t('monitor.generation_speed_of_the_last', { withSpeed: withSpeed.length }) : '');
  setChart('ms-chart', withSpeed.length
    ? lineHtml(withSpeed.map((r, i) => ({ v: r.decode_tps, label: nth(i, withSpeed.length), tip: `${r.decode_tps.toFixed(1)} tok/s` })), { label: t('monitor.generation_speed_of_the_last_2', { withSpeed: withSpeed.length }), xLabels: [th('monitor.ago_3', { withSpeed: raw(withSpeed.length - 1) }), t('common.latest')] })
    : recent.length ? t('monitor.speed_unavailable') : noReq);
  const used = recent.filter(r => Number.isFinite(r.prompt_tokens) && Number.isFinite(r.completion_tokens));
  $('#mx-history').hidden = !used.length;
  setHtml('mx-cap', used.length ? t('monitor.context_used_by_the_last', { used: used.length }) : '');
  setChart('mx-chart', used.length
    ? lineHtml(used.map((r, i) => { const n = (r.prompt_tokens || 0) + (r.completion_tokens || 0); return { label: nth(i, used.length), v: n, tip: t('monitor.tokens_input_output', { n: fmtNum(n), prompt_tokens: fmtNum(r.prompt_tokens || 0), completion_tokens: fmtNum(r.completion_tokens || 0) }) }; }), { label: t('monitor.context_used_by_the_last_2', { used: used.length }), xLabels: [th('monitor.ago_4', { used: raw(used.length - 1) }), t('common.latest')] })
    : '');

  // Request samples are evenly spaced by turn. Hardware observations use the sampling clock.
  for (const [key, values, label] of [
    ['dc', recent.map(r => r.decode_tps), t('monitor.generation')],
    ['tt', recent.map(r => r.ttft_ms), t('monitor.time_to_first_token')],
  ]) {
    const host = $('#trend-' + key);
    const populated = values.filter(Number.isFinite).length > 1;
    if (!populated) { host.replaceChildren(); continue; }
    if (!host.firstElementChild) host.innerHTML = sparkHtml(label);
    sparkUpdate(host.firstElementChild, values.map((_, n) => n + 1), values, { windowMs: values.length - 1 });
  }

  // resources
  const ts = series.ts;
  const vt = g?.vram_total_mib ?? null;
  const fill = (k, val, note, chip, vs, opt) => {
    setNum(`mv-${k}`, val); set(`mn-${k}`, note); set(`mc-${k}-chip`, chip);
    const sp = document.getElementById(`sp-${k}`);
    if (sp) sparkUpdate(sp, ts, vs, opt);
  };
  fill('vram', g?.vram_used_mib != null ? `${gib(g.vram_used_mib)} GB` : t('monitor.not_available'), vt && g.vram_used_mib != null ? t('monitor.gb_total_gb_free', { vt: gib(vt), vram_used_mib: gib(vt - g.vram_used_mib) }) : '', s?.gpus?.length > 1 ? `GPU ${g.index ?? 0}` : vt ? `${gib(vt)} GB` : 'GPU', series.vram, { min: 0, max: vt || null });
  // The sampled series belongs to the first GPU. Additional devices have snapshots only.
  setHtml('m-other-gpus', (s?.gpus || []).slice(1).map((gpu, i) => {
    const used = gpu.vram_used_mib == null ? t('monitor.not_available') : `${gib(gpu.vram_used_mib)} GB`;
    const total = gpu.vram_total_mib ? ` / ${gib(gpu.vram_total_mib)} GB` : '';
    return `<p>GPU ${esc(gpu.index ?? i + 1)} · ${esc(gpu.name)} · ${used}${total}</p>`;
  }).join(''));
  const rt = s?.ram ? s.ram.total_bytes / 1048576 : null;
  fill('ram', s?.ram ? `${gib(s.ram.used_bytes / 1048576)} GB` : t('monitor.not_available'), rt ? t('monitor.gb_total_gb_free_2', { rt: gib(rt), used_bytes: gib(rt - s.ram.used_bytes / 1048576) }) : '', rt ? `${gib(rt)} GB` : 'RAM', series.ram, { min: 0, max: rt || null });
  fill('util', g?.gpu_util_percent != null ? `${Math.round(g.gpu_util_percent)}%` : t('monitor.not_available'), g?.mem_util_percent != null ? t('monitor.vram_bandwidth', { mem_util_percent: Math.round(g.mem_util_percent) }) : '', '0–100%', series.util, { min: 0, max: 100 });
  fill('temp', g?.temperature_c != null ? `${Math.round(g.temperature_c)} °C` : t('monitor.not_available'), '', '°C', series.temp, { min: 20, max: 100 });
  fill('power', g?.power_w != null ? `${Math.round(g.power_w)} W` : t('monitor.not_available'), '', 'W', series.power, { min: 0 });
  const ep = s?.engine_process, me = s?.plinth_process;
  set('me-chip', eng || t('common.engine'));
  setNum('me-v', ep ? `${gib(ep.rss_bytes / 1048576)} GB` : '—');
  set('me-n', ep ? `${t('monitor.memory_used_by_the_engine', { cpu_percent: ep.cpu_percent.toFixed(1) })}${ep.process_count > 1 ? t('monitor.other', { process_count: ep.process_count }) : ''}` : t('monitor.no_engine_is_running'));
  set('me-self', me ? th('monitor.plinth_itself_mb_cpu', { rss_bytes: raw((me.rss_bytes / 1048576).toFixed(0)), cpu_percent: raw(me.cpu_percent.toFixed(1)) }) : '');
  set('me-upd', s ? t('monitor.last_updated', { ts_ms: clock(s.ts_ms) }) : '');
}

/* ---------- history ---------- */
const RANGES = [['1h', lz('monitor.1_hour')], ['24h', lz('monitor.24_hours')], ['7d', lz('monitor.7_days')], ['30d', lz('monitor.30_days')]];
const BUCKET_NAME = { minute: lz('monitor.per_minute'), hour: lz('monitor.per_hour'), day: lz('monitor.per_day') };

async function loadHist(silent = false) {
  if (!silent) { M.loading = true; buildHist(); }
  try { M.hist = await api.metricsHistory(M.range, M.model); M.error = null; } catch (e) { M.error = e.message; }
  // A model that has no requests in this range is not in the list any more: show all models instead of an empty page.
  if (!M.error && M.model && M.hist?.models && !M.hist.models.includes(M.model)) {
    M.model = '';
    try { M.hist = await api.metricsHistory(M.range, ''); } catch (e) { M.error = e.message; }
  }
  M.loading = false;
  if (M.tab === 'logs') buildHist();
}

const bucketLabel = (ts, b) => { const d = new Date(ts), p = (n) => String(n).padStart(2, '0'); return b === 'minute' ? `${p(d.getHours())}:${p(d.getMinutes())}` : b === 'hour' ? `${d.getMonth() + 1}/${d.getDate()} ${p(d.getHours())}:00` : `${d.getMonth() + 1}/${d.getDate()}`; };
const stat = (label, v, sub = '') => `<div class="stat"><span class="t-meta">${label}</span><b class="tabular">${v}</b>${sub ? `<span class="t-meta">${sub}</span>` : ''}</div>`;

const STATUS_WORDS = { 400: lz('monitor.bad_request'), 401: lz('monitor.wrong_key'), 403: lz('monitor.rejected'), 404: lz('monitor.no_such_endpoint'), 413: lz('monitor.too_large'), 429: lz('monitor.too_many_requests'), 499: lz('monitor.client_disconnected'), 500: lz('monitor.engine_error'), 501: lz('monitor.not_supported'), 502: lz('monitor.engine_didnt_respond'), 503: lz('monitor.no_model_is_running') };
const statusPill = (r) => {
  if (r.result === 'cancelled' || (r.client_aborted && r.result !== 'error')) return `<span class="badge sand plain" title="${ta('monitor.the_client_disconnected_before_the')}">${t('monitor.cancelled_client_disconnected')}</span>`;
  if (r.result === 'error' || r.status >= 400) return `<span class="badge rose plain"${r.error ? ` title="${esc(r.error)}"` : ''}>${r.status ? `${r.status} ` : ''}${STATUS_WORDS[r.status] || t('common.error')}</span>`;
  return pill('sage', t('monitor.ok', { status: r.status }));
};

const ok = (r) => Math.max(0, r.requests - (r.errors || 0) - (r.cancelled || 0));
function histCharts(h) {
  const b = h.bucket, rows = h.series;
  const xl = rows.length ? [bucketLabel(rows[0].ts_ms, b), bucketLabel(rows[Math.floor(rows.length / 2)].ts_ms, b), bucketLabel(rows[rows.length - 1].ts_ms, b)] : [];
  const reqs = barsHtml(rows.map((r) => ({ label: bucketLabel(r.ts_ms, b), parts: [['ok', ok(r), ok(r) ? t('monitor.succeeded', { r: ok(r) }) : ''], ['cancel', r.cancelled || 0, r.cancelled ? t('monitor.cancelled', { cancelled: r.cancelled }) : ''], ['err', r.errors, r.errors ? t('monitor.other_2', { errors: r.errors }) : '']] })), { label: t('monitor.requests', { b: BUCKET_NAME[b] }), xLabels: xl });
  const toks = barsHtml(rows.map((r) => ({ label: bucketLabel(r.ts_ms, b), parts: [['in', r.prompt_tokens, r.prompt_tokens ? t('monitor.input', { prompt_tokens: fmtNum(r.prompt_tokens) }) : ''], ['out', r.completion_tokens, r.completion_tokens ? t('monitor.output', { completion_tokens: fmtNum(r.completion_tokens) }) : '']] })), { label: t('monitor.tokens', { b: BUCKET_NAME[b] }), xLabels: xl });
  const spd = lineHtml(rows.map((r) => ({ v: r.avg_decode_tps, label: bucketLabel(r.ts_ms, b), tip: r.avg_decode_tps != null ? `${r.avg_decode_tps.toFixed(1)} tok/s` : '' })), { label: t('monitor.average_generation_speed', { b: BUCKET_NAME[b] }), xLabels: xl });
  return `<div class="grid g-3">
    <section class="card" aria-labelledby="hc-1"><header><h2 class="t-card" id="hc-1">${t('monitor.requests_2')}</h2><span class="chip line">${BUCKET_NAME[b]}</span></header>${reqs}<ul class="legend pin-end"><li><i class="ok"></i>${t('monitor.succeeded_2')}</li><li><i class="cancel"></i>${t('monitor.cancelled_2')}</li><li><i class="err"></i>${t('common.error')}</li></ul></section>
    <section class="card" aria-labelledby="hc-2"><header><h2 class="t-card" id="hc-2">${t('monitor.tokens_2')}</h2><span class="chip line">${BUCKET_NAME[b]}</span></header>${toks}<ul class="legend pin-end"><li><i class="in"></i>${t('monitor.input_2')}</li><li><i class="out"></i>${t('monitor.output_2')}</li></ul></section>
    <section class="card" aria-labelledby="hc-3"><header><h2 class="t-card" id="hc-3">${t('monitor.average_generation_speed_2')}</h2><span class="chip line">${BUCKET_NAME[b]}</span></header>${spd}<p class="t-meta pin-end">tok/s ${hint('decode', t('common.what_is_this'))}</p></section>
  </div>`;
}

function histTable(h) {
  const rows = h.requests;
  return `<section class="card" aria-labelledby="h-reqs">
    <header><h2 class="t-card" id="h-reqs">${t('monitor.request_log')}</h2><span class="badge mist plain">${t('monitor.other_3', { requests: h.summary.requests })}</span></header>
    <div class="tbl-wrap" tabindex="0" role="region" aria-label="${ta('monitor.request_log_table_scrolls_sideways')}"><table class="t tbl">
      <thead><tr><th>${t('monitor.time')}</th><th>${t('common.source')}</th><th>${t('common.models')}</th><th>${t('common.engine')}</th><th class="n">${t('monitor.input_2')}</th><th class="n">${t('monitor.output_2')}</th><th class="n">${t('monitor.time_to_first_token')}</th><th class="n">${t('monitor.prefill')}</th><th class="n">${t('monitor.generation')}</th><th class="n">${t('monitor.duration')}</th><th>${t('monitor.result')}</th></tr></thead>
      <tbody>${rows.map((r) => `<tr>
        <td class="nw tabular">${stamp(r.ts_ms)}</td>
        <td class="nw"><span class="mono">${esc(r.client)}</span> ${r.remote ? pill('sand', t('monitor.other_devices')) : pill('mist', t('common.this_pc'))}</td>
        <td>${esc(r.model || '—')}</td><td class="nw">${esc(r.engine || '—')}</td>
        <td class="n tabular">${r.prompt_tokens != null ? `${r.tokens_estimated ? '≈' : ''}${fmtNum(r.prompt_tokens)}` : '—'}</td>
        <td class="n tabular">${r.completion_tokens != null ? `${r.tokens_estimated ? '≈' : ''}${fmtNum(r.completion_tokens)}` : '—'}</td>
        <td class="n tabular">${r.ttft_ms != null ? fmtMs(r.ttft_ms) : '—'}</td>
        <td class="n tabular">${r.prefill_tps != null ? fmtTps(r.prefill_tps) : '—'}</td>
        <td class="n tabular">${r.decode_tps != null ? fmtTps(r.decode_tps) : '—'}</td>
        <td class="n tabular">${fmtMs(r.total_ms)}</td>
        <td class="nw">${statusPill(r)}</td></tr>`).join('')}</tbody></table></div>
    <p class="t-meta">${t('monitor.speed_is_in_tok_s')}${h.truncated ? t('monitor.only_the_latest_500_are') : ''}</p>
  </section>`;
}

/* ---------- speed tests (benchmark records) ---------- */
const sameName = (r, name) => !name || r.model === name || r.alias === name;
const configKey = (r) => JSON.stringify([r.engine, r.build, r.options, r.preset]);

/** Two or more different engines or builds or options tested on the same model, side by side: the newest finished test of each. */
function benchCompare(list) {
  const byModel = new Map();
  for (const r of list) {
    if (r.status !== 'completed') continue;
    const m = byModel.get(r.model) || new Map();
    if (!m.has(configKey(r))) m.set(configKey(r), r); // list is newest first
    byModel.set(r.model, m);
  }
  const blocks = [...byModel.entries()].filter(([, m]) => m.size > 1).slice(0, 3).map(([model, m]) => {
    const rs = [...m.values()].slice(0, 4);
    const best = (k) => Math.max(...rs.map((r) => r.summary?.[k] ?? 0));
    const bestT = Math.min(...rs.map((r) => r.summary?.ttft_ms ?? Infinity));
    const cell = (r, k, unit) => { const v = r.summary?.[k]; return `<td class="n tabular${v != null && v === best(k) ? ' best' : ''}">${v != null ? `${fmtTps(v)} ${unit}` : '—'}</td>`; };
    return `<div class="cmp" data-model="${esc(model)}"><p class="t-item">${esc(model)}</p>
      <div class="tbl-wrap" tabindex="0" role="region" aria-label="${ta('monitor.benchmark_comparison_of_one_model')}"><table class="t tbl cmp-tbl"><thead><tr><th>${t('monitor.item')}</th>${rs.map((r) => `<th class="n">${esc(engineName(r.engine))}<br><span class="t-meta">${esc(buildText(r.build))}</span></th>`).join('')}</tr></thead><tbody>
        <tr><th scope="row">${t('common.start_options')}</th>${rs.map((r) => `<td class="n">${esc(optionsText(r.options, r.preset))}</td>`).join('')}</tr>
        <tr><th scope="row">${t('common.reading_the_prompt_prefill')}</th>${rs.map((r) => cell(r, 'prefill_tps', 'tok/s')).join('')}</tr>
        <tr><th scope="row">${t('common.generating_decode')}</th>${rs.map((r) => cell(r, 'decode_tps', 'tok/s')).join('')}</tr>
        <tr><th scope="row">${t('common.first_token')}</th>${rs.map((r) => `<td class="n tabular${r.summary?.ttft_ms === bestT ? ' best' : ''}">${r.summary?.ttft_ms != null ? fmtMs(r.summary.ttft_ms) : '—'}</td>`).join('')}</tr>
      </tbody></table></div></div>`;
  });
  return blocks.length ? `<div class="cmp-list" id="bench-compare"><p class="t-meta">${t('monitor.runs_of_the_same_model')}</p>${blocks.join('')}</div>` : '';
}

function benchListHtml() {
  const all = H.results, list = (all || []).filter((r) => sameName(r, M.model));
  const head = `<header><h2 class="t-card" id="h-bench">${t('monitor.benchmark_records')}</h2><span class="badge mist plain">${t('monitor.other_4', { list: list.length })}</span></header>`;
  if (all == null) return `<section class="card" id="bench-card" aria-labelledby="h-bench">${head}<div class="loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('common.reading')}</span></div></section>`;
  if (!list.length) return `<section class="card" id="bench-card" aria-labelledby="h-bench">${head}<p class="t-meta">${M.model ? t('monitor.this_model_hasnt_been_benchmarked') : t('monitor.nothing_has_been_benchmarked_yet')}${t('monitor.while_a_model_is_running')}</p></section>`;
  return `<section class="card" id="bench-card" aria-labelledby="h-bench">${head}
    ${benchCompare(list)}
    <div class="tbl-wrap" tabindex="0" role="region" aria-label="${ta('monitor.benchmark_table_scrolls_sideways')}"><table class="t tbl" id="bench-table">
      <thead><tr><th>${t('monitor.time')}</th><th>${t('common.models')}</th><th>${t('common.engine')}</th><th>${t('common.build')}</th><th>${t('common.start_options')}</th><th>${t('common.source')}</th><th class="n">${t('monitor.prefill')}</th><th class="n">${t('monitor.generation')}</th><th class="n">${t('monitor.time_to_first_token')}</th><th>${t('monitor.result')}</th></tr></thead>
      <tbody>${list.slice(0, 50).map((r) => `<tr data-bench="${r.id}">
        <td class="nw tabular">${stamp(r.finished_ms || r.started_ms)}</td>
        <td>${esc(r.model || '—')}</td><td class="nw">${esc(engineName(r.engine))}</td><td class="nw">${esc(buildText(r.build))}</td>
        <td>${esc(optionsText(r.options, r.preset))}</td>
        <td class="nw">${r.origin === 'auto' ? pill('mist', t('common.auto_load')) : pill('mist', t('monitor.started_manually'))}</td>
        <td class="n tabular">${r.summary?.prefill_tps != null ? fmtTps(r.summary.prefill_tps) : '—'}</td>
        <td class="n tabular">${r.summary?.decode_tps != null ? fmtTps(r.summary.decode_tps) : '—'}</td>
        <td class="n tabular">${r.summary?.ttft_ms != null ? fmtMs(r.summary.ttft_ms) : '—'}</td>
        <td class="nw">${r.status === 'completed' ? pill('sage', t('common.done')) : r.status === 'cancelled' ? pill('sand', t('monitor.cancelled_2')) : `<span class="badge rose plain"${r.error ? ` title="${esc(r.error)}"` : ''}>${t('common.failed')}</span>`}</td></tr>`).join('')}</tbody></table></div>
    <p class="t-meta">${t('monitor.speed_is_in_tok_s_2')}</p>
  </section>`;
}
function paintBenchList() {
  const e = document.getElementById('m-bench-list');
  if (!e || M.tab !== 'bench') return;
  const html = benchListHtml();
  if (e.dataset.k !== html) { e.dataset.k = html; e.innerHTML = html; }
}

function buildHist() {
  const h = M.hist, root = $('#m-hist');
  if (!root) return;
  const ctl = `<div class="mon-ctl">
    <div class="seg" role="radiogroup" aria-label="${ta('monitor.time_range')}">${RANGES.map(([k, l]) => `<label><input type="radio" name="mon_range" value="${k}" ${M.range === k ? 'checked' : ''}><span>${l}</span></label>`).join('')}</div>
    <div class="field mon-model"><label class="sr" for="m-model">${t('monitor.filter_by_model')}</label><select class="input" id="m-model" ${h?.models?.length ? '' : 'disabled'}><option value="">${t('monitor.all_models')}</option>${(h?.models || []).map((x) => `<option value="${esc(x)}" ${M.model === x ? 'selected' : ''}>${esc(x)}</option>`).join('')}</select></div>
    <button class="btn btn-outline sm" data-action="mon-refresh" ${M.loading ? 'aria-disabled="true"' : ''}>${ico('refresh', true).replace('class="icon', M.loading ? 'class="icon spin' : 'class="icon')}${t('common.refresh')}</button>
    <button class="btn btn-primary sm" data-action="mon-export" ${M.exporting || !h?.summary?.requests ? 'aria-disabled="true"' : ''}>${ico(M.exporting ? 'loader' : 'save', true).replace('class="icon', M.exporting ? 'class="icon spin' : 'class="icon')}<span>${t('monitor.export_csv')}</span></button>
  </div>`;
  let body = '';
  if (M.error) body = `<section class="card"><div class="err-block" role="alert">${ico('error')}<div class="grow"><p class="t-item">${t('monitor.couldnt_read_the_history')}</p><p class="t-meta">${esc(M.error)}</p></div></div></section>`;
  else if (!h && M.loading) body = `<section class="card"><div class="loading-row">${ico('loader').replace('class="icon', 'class="icon spin')}<span class="t-item">${t('common.reading')}</span></div></section>`;
  else if (!h?.available) body = `<section class="card"><div class="empty"><p class="t-item">${t('monitor.no_requests_recorded_yet')}</p><p class="t-meta">${t('monitor.start_a_model_and_chat')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="workspace">${ico('studio', true)}${t('monitor.go_to_studio')}</button></div></div></section>`;
  else if (!h.requests.length) body = `<section class="card"><div class="empty"><p class="t-item">${t('monitor.no_requests_in_this_time')}${M.model ? th('monitor.model', { model: M.model }) : ''}</p><p class="t-meta">${M.range === '30d' && !M.model ? t('monitor.no_requests_yet_ask_something') : t('monitor.try_a_longer_time_range')}</p><div class="chips"><button class="btn btn-primary sm" data-action="goto" data-to="chat">${ico('chat', true)}${t('common.go_to_chat')}</button>${M.model ? `<button class="btn btn-ghost sm" data-action="mon-allmodels">${t('monitor.show_all_models')}</button>` : ''}</div></div></section>`;
  else {
    const s = h.summary;
    body = `<section class="card" aria-label="${ta('monitor.total_for_this_period')}"><div class="stat-grid mon-sum">
      ${stat(t('monitor.requests_3'), fmtNum(s.requests), [s.errors ? t('monitor.other_2', { errors: s.errors }) : '', s.cancelled ? t('monitor.cancelled', { cancelled: s.cancelled }) : ''].filter(Boolean).join(t('common.text')) || t('monitor.no_errors_no_cancellations'))}
      ${stat(t('monitor.from_other_devices'), fmtNum(s.remote))}
      ${stat(t('monitor.input_tokens'), fmtNum(s.prompt_tokens))}
      ${stat(t('monitor.output_tokens'), fmtNum(s.completion_tokens))}
      ${stat(t('monitor.average_generation_speed_2'), s.avg_decode_tps != null ? `${fmtTps(s.avg_decode_tps)} tok/s` : '—')}
      ${stat(t('monitor.average_time_to_first_token'), s.avg_ttft_ms != null ? fmtMs(s.avg_ttft_ms) : '—')}
    </div></section>${histCharts(h)}${histTable(h)}`;
  }
  const done = M.exported ? `<div class="notice ok-note" id="m-exported">${ico('success')}<div class="grow"><p class="t-item">${t('monitor.exported_other', { rows: M.exported.rows })}</p><p class="t-meta mono">${esc(M.exported.path)}</p></div><button class="btn btn-ghost sm" data-action="mon-reveal">${ico('folder', true)}${t('common.show_in_folder')}</button></div>` : '';
  root.innerHTML = `${ctl}${done}${body}`;
  applyVars(root);
}

export const actions = {
  'mon-refresh'() { loadHist(); },
  'mon-allmodels'() { M.model = ''; loadHist(); },
  'log-level'(b) { setLogLevel(b.dataset.level); if (M.tab === 'logs') buildLogs(); },
  'log-copy'(b) { copyLogLines(b); },
  async 'log-refresh'() { await refreshLogLines(); if (M.tab === 'logs') buildLogs(); toast(t('logs.log_refreshed'), 'refresh'); },
  async 'mon-export'(b) {
    if (M.exporting) return;
    M.exporting = true; buildHist();
    try {
      const r = await api.metricsExport(M.range, M.model);
      if (r.cancelled) toast(t('monitor.nothing_exported'), 'info'); else { M.exported = r; toast(t('monitor.exported_other', { rows: r.rows }), 'save'); }
    } catch (e) { M.exporting = false; buildHist(); return bad($('[data-action=mon-export]'), e.message); }
    M.exporting = false; buildHist();
  },
  async 'mon-reveal'() { try { await api.reveal(M.exported.path); } catch (e) { toast(e.message, 'error'); } },
};

export async function onChange(e) {
  const box = e.target;
  if (!el().contains(box)) return;
  if (box.name === 'mon_range') { M.range = box.value; M.exported = null; loadHist(); }
  else if (box.id === 'm-model') { M.model = box.value; M.exported = null; loadHist(); }
  else if (box.name === 'mockfail') { S.settings = await api.setSettings({ mock_fail: box.value }); toast(box.value ? t('logs.a_simulated_failure_will_appear') : t('logs.simulated_failures_turned_off'), 'info'); }
}
