// 运行管理 (Instances, 0.1.9): the instance definitions the desktop host keeps under `<library>/instances`, one row
// each — alias, the engine build it runs, its model, its state and the port it serves — with start, stop, restart and
// the run folder's own log. The list is read when the page opens and again after every operation: the answer is the
// state after the operation, never a promise. Creating and removing definitions is the next slice (the CLI writes them
// today, `plinth instance create`), so this page never fakes a form for it.
import { $, esc, ico, toast, bad, applyVars, hint, gatewayBase, ENGINE_NAME, ENGINE_BADGE, ENGINE_ICON } from '../util.js';
import { S, loadInstances, loadInstanceLogs, instancesScopeToken } from '../store.js';
import { api } from '../api.js';
import { t, raw, th, msgText } from '../i18n.js';
import { gatewayErrorHtml } from './logs.js';

const el = () => $('[data-view=instances]');

/** One colour, one glyph and one word per runner state (`RunnerState` in plinth-engines). `unknown` is a `<alias>.json`
 *  that cannot be used: the store lists it in place instead of hiding it (§1.5). */
const STATE = {
  running: ['sage', 'start', 'instances.state_running'],
  starting: ['sand', 'clock', 'instances.state_starting'],
  stopping: ['sand', 'clock', 'instances.state_stopping'],
  failed: ['rose', 'warning', 'instances.state_failed'],
  stopped: ['mist', 'stop', 'instances.state_stopped'],
  unknown: ['rose', 'error', 'instances.state_unknown'],
};
const stateOf = (row) => (STATE[row.state] ? row.state : 'unknown');
/** A record that published its port: the only state in which the alias is reachable over `/v1`. */
const serving = (row) => row.state === 'running' && !!row.published;
const changing = (row) => row.state === 'starting' || row.state === 'stopping';
/** A valid definition with no engine build selected yet (§1.2: `version`/`backend`/`build_dir` are null together). */
const noBuild = (row) => !!row.definition && !row.definition.engine?.build_dir;

/** What an operation may be run on. `aria-disabled` keeps the button focusable, so pressing it says why (main.js). */
const canStart = (row) => !!row.definition && !noBuild(row) && ['stopped', 'failed'].includes(stateOf(row));
const canStop = (row) => !!row.definition && ['running', 'starting'].includes(stateOf(row));
const canRestart = (row) => !!row.definition && !noBuild(row) && !changing(row);

/**
 * What each refusal says, and what the person can do about it (docs/instances-v1.md §4.6). The command answers with the
 * same coded error the `/plinth/v1/instances` route does, so the sentence is `msg.<code>` — the row here only adds the
 * next step and its button. A code the list does not name still reads (`REFUSAL.generic`), and a failure with no code at
 * all (a build without the commands, a host that was never built) reads as `instances.unavailable`.
 */
const REFUSAL = {
  instance_alias_conflict: { next: 'instances.next_alias_conflict', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_running: { next: 'instances.next_running', action: 'ins-stop', label: 'common.stop', icon: 'stop' },
  instance_unknown: { next: 'instances.next_unknown', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_unreadable: { next: 'instances.next_unreadable', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_model_mismatch: { next: 'instances.next_model_mismatch', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  instance_invalid: { next: 'instances.next_invalid', action: 'choose-engine', label: 'instances.go_engines', icon: 'cpu' },
  instance_engine_unavailable: { next: 'instances.next_engine_unavailable', action: 'open-workspace', label: 'act.go_workspace', icon: 'start' },
  instance_failed: { next: 'instances.next_failed', action: 'ins-logs', label: 'common.logs', icon: 'logs' },
  instance_port_unowned: { next: 'instances.next_port_unowned', action: 'ins-start', label: 'common.start', icon: 'start' },
  generic: { next: 'instances.next_generic', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
  unavailable: { next: 'instances.next_unavailable', action: 'ins-reload', label: 'instances.reload', icon: 'refresh' },
};

/**
 * One refusal, worded: what happened (`msg.<code>` in the current language) and the next step with its button. A coded
 * error is never printed as an object, and the `{alias}` of the record it names rides on the button that acts on it.
 */
function refusalBlock(e) {
  const code = e?.code || '';
  const r = REFUSAL[code] || (code ? REFUSAL.generic : REFUSAL.unavailable);
  // `msgText` answers with the code itself when no catalog words it: a code nobody translated reads as the page's own
  // "cannot be read here" sentence rather than as an identifier the person cannot act on.
  const said = code ? msgText(e) : '';
  const what = said && said !== code ? said : t('instances.unavailable');
  const params = e?.params || {};
  const alias = params.alias || '';
  const button = r.action
    ? `<button class="btn btn-outline sm" data-action="${r.action}"${alias ? ` data-alias="${esc(alias)}"` : ''} data-scope="${instancesScopeToken()}">${ico(r.icon, true)}${esc(t(r.label))}</button>`
    : '';
  return `<div class="err-block ins-err" role="alert" data-code="${esc(code)}">${ico('error')}<div class="grow">
    <p class="t-item">${esc(what)}</p>
    <p class="t-meta">${esc(t(r.next, params))}</p>
    ${button ? `<div class="chips">${button}</div>` : ''}
  </div></div>`;
}

/** The "no build selected" record: a valid definition that has nothing to start yet, and the way to fix it. */
const noBuildBlock = () => `<div class="notice caution ins-nobuild" role="status">${ico('warning')}<div class="grow">
  <p class="t-item">${esc(t('instances.err_no_build'))}</p>
  <p class="t-meta">${esc(t('instances.next_no_build'))}</p>
  <div class="chips"><button class="btn btn-outline sm" data-action="choose-engine">${ico('cpu', true)}${esc(t('instances.go_engines'))}</button></div>
</div></div>`;

/** The address one instance serves on: the gateway's own loopback port, per alias. */
const urlOf = (row) => (row.port ? `http://127.0.0.1:${row.port}/v1` : '');

/** The engine and its version, as `engine.json` names the build the record selected. */
function engineLine(row) {
  const e = row.definition?.engine;
  const id = row.engine || e?.id || '';
  if (!id) return '';
  return `${ENGINE_NAME[id] || id}${e?.version ? ` ${e.version}` : ''}${e?.backend ? ` · ${e.backend}` : ''}`;
}

// The stored selection belongs to the definition. It is not a measurement of the live runner.
function savedDevice(value) {
  if (typeof value !== 'string') return '';
  const choice = value.trim().toLowerCase();
  if (['', 'auto', 'all'].includes(choice)) return t('instances.saved_device_auto');
  if (['cpu', 'none'].includes(choice)) return 'CPU';
  const cards = choice.split(',').map((part) => part.trim());
  return cards.every((part) => /^\+?\d+$/.test(part)) ? `GPU ${cards.join(', ')}` : '';
}

function rowHtml(row) {
  const st = stateOf(row), [colour, icon, key] = STATE[st];
  const d = row.definition;
  const busy = !!S.instances.busy;
  const off = (ok) => (ok && !busy ? '' : ' aria-disabled="true"');
  const badge = (c, i, text) => `<span class="badge ${c} plain">${ico(i, true)}${esc(text)}</span>`;
  const engine = engineLine(row);
  const device = savedDevice(d?.launch?.devices);
  const model = d?.model?.name || row.model_alias || d?.model?.library_id || '';
  const modelAlias = row.model_alias && d?.model?.name ? `<span class="t-meta ins-model-alias">${esc(t('instances.model_alias', { model_alias: row.model_alias }))}</span>` : '';
  // Only a real stopped definition that can be started gets this hint; failed rows keep their own
  // failure line and a record without a selected build keeps its no-build guidance.
  const stoppedHint = st === 'stopped' && canStart(row) ? `<span class="t-meta ins-stopped-hint">${esc(t('instances.stopped_hint'))}</span>` : '';
  const url = serving(row) ? urlOf(row) : '';
  // A stopped instance shows the last line its engine said on the way out; a running one shows what it serves.
  const exit = row.last_exit?.line ? `<span class="t-meta ins-exit">${esc(t('instances.last_exit', { line: row.last_exit.line }))}</span>` : '';
  const launchPid = st === 'running' && Number.isSafeInteger(row.pid) && row.pid > 0 ? row.pid : null;
  const processId = launchPid === null ? '' : `<span class="t-meta ins-pid">${esc(t('instances.process_id', { pid: launchPid }))}</span>`;
  return `<div class="row ins-row" data-alias="${esc(row.alias)}" data-state="${st}">
    <span class="thumb th-${ENGINE_BADGE[d?.engine?.id] || 'mist'}">${ico(ENGINE_ICON[d?.engine?.id] || 'terminal')}</span>
    <span class="grow">
      <span class="t-item ins-title"><span class="ins-alias">${esc(row.alias)}</span>${badge(colour, icon, t(key))}${row.port && serving(row) ? badge('mist', 'api', t('instances.port', { port: row.port })) : ''}</span>
      ${engine || model ? `<span class="t-meta ins-what">${esc([engine, model].filter(Boolean).join(' · '))}</span>` : ''}
      ${modelAlias}
      ${device ? `<span class="t-meta ins-what">${esc(t('instances.saved_device', { device }))}</span>` : ''}
      ${stoppedHint}
      ${url ? `<span class="t-meta mono ins-serves">${esc(t('instances.serves', { url }))}</span>` : exit}
      ${noBuild(row) ? noBuildBlock() : ''}
      ${row.error ? refusalBlock({ code: 'instance_unreadable', params: { detail: row.error } }) : ''}
      ${processId}
    </span>
    <span class="ins-act"><span class="chips">
      <button class="btn btn-outline sm" type="button" data-action="ins-start" data-alias="${esc(row.alias)}" data-scope="${instancesScopeToken()}"${off(canStart(row))}>${ico('start', true)}${esc(t('common.start'))}</button>
      <button class="btn btn-outline sm" type="button" data-action="ins-stop" data-alias="${esc(row.alias)}" data-scope="${instancesScopeToken()}"${off(canStop(row))}>${ico('stop', true)}${esc(t('common.stop'))}</button>
      <button class="btn btn-outline sm" type="button" data-action="ins-restart" data-alias="${esc(row.alias)}" data-scope="${instancesScopeToken()}"${off(canRestart(row))}>${ico('restart', true)}${esc(t('instances.restart'))}</button>
      <button class="btn btn-ghost sm" type="button" data-action="ins-logs" data-alias="${esc(row.alias)}" data-scope="${instancesScopeToken()}"${off(!!d)}>${ico('logs', true)}${esc(t('common.logs'))}</button>
    </span></span>
  </div>`;
}

function listHtml() {
  const i = S.instances;
  if (!i.loaded) return `<p class="t-meta">${t('common.reading')}</p>`;
  // A failed read must not show earlier rows/actions as if they were still the current library's answer: the refusal
  // above is the whole answer (an empty library is not shown beside it either).
  if (i.error) return '';
  if (!i.rows.length) return `<div class="empty" id="ins-empty"><p class="t-item">${t('instances.empty_title')}</p><p class="t-meta">${t('instances.empty_note')}</p>
    <div class="chips"><button class="btn btn-ghost sm" type="button" data-action="copy" data-copy="plinth instance list" data-done="${esc(t('common.copied'))}">${ico('copy', true)}${esc(t('instances.copy_cli'))}</button></div></div>`;
  const migrated = i.migration?.created
    ? `<p class="t-meta ins-migrated">${esc(th('instances.migrated', { alias: raw(esc(i.migration.alias || 'default')), backup: raw(esc(i.migration.backup_dir || t('common.none'))) }))}</p>`
    : '';
  return `<div class="ins-list">${i.rows.map(rowHtml).join('')}</div>${migrated}`;
}

/** The gateway's per-instance path as the hint spells it: the shape (`/i/<alias>/v1`), not one alias — the i18n
 *  catalogs carry `{alias}` for it because plain text there may not hold a tag-like `<alias>`. */
const ALIAS_PATH = '<alias>';

/** The header card: the address the gateway serves. With the host's routing on, every alias that answers on it; with it
 *  off (this release's default), what that one address actually serves and where the instances are reached instead —
 *  the line is never drawn as a route to these aliases. */
function apiCard() {
  const i = S.instances;
  const g = S.gateway;
  // Only a listening gateway has an address. `address` alone is not enough: while a start failed, the port belongs to
  // whatever program holds it, and neither the page nor a copy button may hand that address out as Plinth's API.
  const base = gatewayBase(g);
  const failure = g?.error
    ? `<div class="notice">${ico('warning')}<span>${gatewayErrorHtml(g.error)}</span></div>`
    : '';
  const address = base
    ? `<span class="keybox mono">${esc(base)}</span><button class="btn btn-ghost sm" type="button" data-action="copy" data-copy="${esc(base)}" data-done="${esc(t('common.copied'))}">${ico('copy', true)}${esc(t('common.copy_address'))}</button>`
    : `<span class="keybox mono" data-none="true">${esc(t('instances.api_no_gateway'))}</span>`;
  // `/v1` answers for the instances only while the host handed its registry to the gateway (the host's switch, off in
  // this release). The page says which of the two it is instead of implying the aliases are already reachable: with the
  // switch off, the alias names, the aliases' chips and the "one gateway answers for every instance" sentence are not
  // drawn beside the unified address (they would read as routing to these aliases), and the way to reach an instance
  // now — its own port — is said in one plain sentence with a hint, and no button.
  const route = i.routing
    ? `<div class="ins-kv"><p class="t-meta">${t('instances.api_aliases')}</p>${aliasList(i.rows)}</div>
    <p class="t-meta ins-routing" data-routing="on" data-routing-source="${esc(i.routingSource || 'desktop')}">${esc(t('instances.routing_on'))}</p>
    <p class="t-meta">${t('instances.api_note')}</p>`
    : `<div class="ins-routing" data-routing="off" data-routing-source="${esc(i.routingSource || 'desktop')}">
      ${base ? `<p class="t-meta ins-api-note">${esc(t('instances.api_note_off'))}</p>` : ''}
      <p class="t-item">${esc(t('instances.routing_off'))}</p>
      <p class="t-meta">${esc(t('instances.routing_off_hint', { alias: ALIAS_PATH }))}</p>
    </div>`;
  return `<section class="card ins-api" aria-labelledby="h-insapi">
    <header><h2 class="t-card" id="h-insapi">${t('instances.api_title')}</h2>${hint('api')}</header>
    ${i.refused ? refusalBlock(i.refused) : ''}
    <div class="key-row">${address}</div>
    ${failure}
    ${route}
  </section>`;
}

/** Every alias that answers on the unified address, as identifiers (an alias keeps the case it was written with). */
function aliasList(rows) {
  return rows.length
    ? `<span class="chips ins-aliases">${rows.map((r) => `<span class="ins-alias-chip mono" data-alias="${esc(r.alias)}">${esc(r.alias)}</span>`).join('')}</span>`
    : `<span class="t-meta">${t('instances.api_no_aliases')}</span>`;
}

/** The log panel of one alias: the tail of its run folder's own log, and where that folder is. */
function logsCard() {
  const l = S.instances.logs;
  if (!l) return '';
  const body = l.error
    ? refusalBlock(l.error)
    : l.loading
      ? `<p class="t-meta">${t('common.reading')}</p>`
      : `<div class="ins-run"><p class="t-meta">${t('instances.run_dir')}</p>${l.run_dir ? `<div class="key-row"><span class="keybox mono">${esc(l.run_dir)}</span><button class="btn btn-ghost sm" type="button" data-action="ins-reveal" data-path="${esc(l.run_dir)}" data-scope="${instancesScopeToken()}">${ico('folder', true)}${esc(t('common.show_in_folder'))}</button></div>` : `<p class="t-meta">${t('instances.no_run_dir')}</p>`}</div>
        ${l.tail ? `<pre class="code ins-log" tabindex="0">${esc(l.tail)}</pre>` : `<p class="t-meta">${t('instances.logs_empty')}</p>`}`;
  return `<section class="card span-all ins-logs" id="ins-logs" aria-labelledby="h-inslogs">
    <header><h2 class="t-card" id="h-inslogs" tabindex="-1">${esc(t('instances.logs_title', { alias: l.alias }))}</h2>
      <button class="btn btn-ghost sm" type="button" data-action="ins-logs-close" data-scope="${instancesScopeToken()}">${ico('close', true)}${esc(t('common.close'))}</button></header>
    <p class="t-meta">${esc(t('instances.logs_note'))}</p>
    ${body}
  </section>`;
}

export function render() {
  el().innerHTML = `
    <div class="page-head">
      <div><p class="t-eyebrow">${t('instances.eyebrow')}</p><h1 class="t-display" id="h-instances" tabindex="-1">${t('common.instances')}</h1></div>
      <p class="t-meta">${t('instances.intro')}</p>
    </div>
    <div class="stack instances-page">
      ${apiCard()}
      <section class="card" aria-labelledby="h-inslist">
        <header><h2 class="t-card" id="h-inslist">${t('instances.list_title')}</h2><span class="t-meta">${t('instances.list_note')}</span></header>
        ${S.instances.opError ? refusalBlock(S.instances.opError) : ''}
        ${S.instances.error ? refusalBlock(S.instances.error) : ''}
        ${S.instances.busy ? `<p class="t-meta ins-busy" role="status">${esc(t('instances.busy', { alias: S.instances.busy.alias }))}</p>` : ''}
        ${listHtml()}
      </section>
      ${logsCard()}
    </div>`;
  applyVars(el());
  // The list is read when the page opens, not on boot: a build whose host is not up yet still shows its shell.
  if (!S.instances.loaded && !S.instances.reading) load();
}

function load() {
  // loadInstances owns the loading flag so a superseded read cannot clear a newer one.
  loadInstances()
    .catch(() => { /* loadInstances keeps the failure in S.instances.error; the page words it */ });
}

/** Anything else that changed: the definitions, their logs, or the gateway address the header shows. */
export function update(what) {
  if (what === 'instances' || what === 'refresh' || what === 'instlogs' || what === 'gateway') render();
}

/** What the toast says when an operation settled, and the glyph it carries. */
const DONE = { start: 'instances.started', stop: 'instances.stopped', restart: 'instances.restarted' };
const CALLS = { start: (a) => api.instancesStart(a), stop: (a) => api.instancesStop(a), restart: (a) => api.instancesRestart(a) };

/** One lifecycle operation, then the list read again: the row shows the state the backend reports, not the request. */
async function operate(btn, kind) {
  if (S.instances.busy || !CALLS[kind]) return;
  const alias = btn?.dataset.alias;
  if (!alias) return;
  const renderedScope = btn?.dataset?.scope;
  const scope = instancesScopeToken();
  const sameScope = () => scope === instancesScopeToken() && renderedScope === String(scope);
  const rowCurrent = () => S.instances.loaded && !S.instances.error && S.instances.rows.some((r) => r.alias === alias);
  if (!sameScope() || !rowCurrent()) return;
  S.instances.busy = { alias, op: kind };
  S.instances.opError = null;
  render();
  try {
    // Re-check immediately before the actual dispatch: an action held across an async confirmation or a library switch
    // must not reach a new library's same-alias instance.
    if (!sameScope() || !rowCurrent()) return;
    await CALLS[kind](alias);
    if (scope !== instancesScopeToken()) return;
    toast(t(DONE[kind], { alias }), kind === 'stop' ? 'stop' : 'start');
    await loadInstances();
  } catch (e) {
    if (scope !== instancesScopeToken()) return;
    // The refusal stays on the page (with its next step) until the person acts again; the list is re-read anyway, so
    // the row shows the state the operation left behind.
    S.instances.opError = e.coded || { code: null };
    bad(null, e.coded ? e.message : t('instances.unavailable'));
    await loadInstances();
  } finally {
    if (scope === instancesScopeToken()) {
      S.instances.busy = null;
      render();
    }
  }
}

export const actions = {
  // The page is its own reader: nothing else refreshes the definitions, so every operation ends by reading them again.
  async 'ins-reload'() { S.instances.opError = null; await loadInstances(); render(); },
  'ins-start'(b) { return operate(b, 'start'); },
  'ins-stop'(b) { return operate(b, 'stop'); },
  'ins-restart'(b) { return operate(b, 'restart'); },
  async 'ins-logs'(b) {
    const alias = b?.dataset.alias;
    if (!alias) return;
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    S.instances.logs = { alias, loading: true, tail: '', run_dir: null, error: null };
    render();
    await loadInstanceLogs(alias);
    if (scope !== instancesScopeToken()) return;
    render();
    document.getElementById('h-inslogs')?.focus({ preventScroll: true });
  },
  'ins-logs-close'(b) {
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    S.instances.logs = null;
    render();
  },
  async 'ins-reveal'(b) {
    const scope = instancesScopeToken();
    const renderedScope = b?.dataset?.scope;
    if (renderedScope !== String(scope)) return;
    try { await api.reveal(b.dataset.path); } catch (e) { bad(b, e.coded ? e.message : t('instances.unavailable')); }
  },
};
