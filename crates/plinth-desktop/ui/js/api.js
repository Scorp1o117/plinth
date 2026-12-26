// The only bridge to Rust. Command and event names follow docs/adr/0002-release-architecture.md.
// Every command takes one `req` object (or nothing), so wrappers pass { req }.
import { parseCoded, t } from './i18n.js';
import { errParts } from './util.js';
const T = window.__TAURI__;
export const inTauri = !!T?.core;

/**
 * A failed command. The backend sends a JSON string { code, params, cause? } (or, for an error the UI shows as a block,
 * { code, params, next:[{key, action}] }); `message` is worded in the current language each time it is read.
 */
export class ApiError extends Error {
  constructor(raw) {
    super();
    this.raw = raw;
    const c = parseCoded(raw);
    if (c) { this.code = c.code; this.params = c.params || {}; this.cause = c.cause || null; this.next = c.next || []; }
  }
  get message() {
    if (!this.code) return String(this.raw);
    const p = errParts(this);
    return p.why ? p.what.replace(/[。.]$/, '') + t('sep.sentence') + p.why : p.what;
  }
  /** The { code, params, cause, next } of the failure, for errorBlock and the issue prefill. */
  get coded() { return this.code ? { code: this.code, params: this.params, cause: this.cause, next: this.next } : null; }
}

async function call(cmd, req) {
  try {
    return await T.core.invoke(cmd, req === undefined ? {} : { req });
  } catch (e) {
    throw new ApiError(typeof e === 'string' ? e : e?.message || String(e));
  }
}

export const listen = (event, fn) => T.event.listen(event, (e) => fn(e.payload));

// Even a failed readback can follow a successful mutation. Invalidate previews
// before the operation and invalidate any selection started while it was pending.
export const byokChanges = new EventTarget();
/** Select exactly one review command from an explicit capability input.
 * Formal host capability discovery is still pending; absent/false keeps the legacy path. */
export function reviewCommandFor(capability) {
  return capability && capability.reviewTurnMeta === true
    ? 'byok_review_turn_meta'
    : 'byok_review_turn';
}
// One startup probe; before it resolves, or on old hosts/errors, stay on legacy path.
let reviewCapability = { reviewTurnMeta: false };
let reviewCapabilityProbe = null;
export function probeReviewCapabilities() {
  if (!reviewCapabilityProbe) {
    reviewCapabilityProbe = (async () => {
      try {
        const value = await call('byok_review_capabilities');
        reviewCapability = { reviewTurnMeta: value?.reviewTurnMeta === true };
      } catch {
        reviewCapability = { reviewTurnMeta: false };
      }
    })();
  }
  return reviewCapabilityProbe;
}
async function mutateByok(cmd, req) {
  byokChanges.dispatchEvent(new Event('change'));
  try { return await call(cmd, req); }
  finally { byokChanges.dispatchEvent(new Event('change')); }
}

export const api = {
  hardware: () => call('hardware_profile'),
  search: (query, sort = 'trending') => call('hub_search', { query, sort }),
  // One search page: { cards, next, has_more }. `cursor` is the opaque `next` of the page before.
  searchPage: (query, sort = 'trending', cursor = null) => call('hub_search_page', { query, sort, ...(cursor ? { cursor } : {}) }),
  probe: (repo, revision, source = null, file = null, library_id = null) => call('hub_probe', { repo, revision, source, file, ...(library_id ? { library_id } : {}) }),
  compat: (repo, file) => call('hub_compat', { repo, file }),
  starters: (vram_gb) => call('catalog_starters', { vram_gb: vram_gb ?? null }),
  library: () => call('library_list'),
  lastGood: (req) => call('last_good_config', req),
  importFolder: (path, confirm = false, only = [], replace = false, shared_bindings = []) => call('library_import_folder', { path, confirm, only, replace, ...(shared_bindings && shared_bindings.length ? { shared_bindings } : {}) }),
  pickFolder: () => call('pick_folder'),
  pickPleFile: () => call('pick_ple_file'),
  setModelSettings: (model, settings) => call('model_settings_set', { model, ...settings }),
  removePlan: (id, delete_source = false) => call('library_remove_plan', { id, delete_source }),
  removeModel: (id, delete_source = false, sources = []) => call('library_remove', { id, delete_source, sources }),
  downloadStart: (repo, file, engine, library_root, confirm = false, source = null, revision = null, smart_source_commit, download_projector = false, library_id = null, build = null) => call('download_start', { ...(smart_source_commit ? { smart_source_commit } : {}), ...(download_projector ? { download_projector: true } : {}), ...(library_id ? { library_id } : {}), ...(build ? { build } : {}), repo, file, engine, library_root, confirm, ...(revision ? { revision } : {}), ...(source ? { source } : {}) }),
  downloadPause: (task_id, paused) => call('download_pause', { task_id, paused }),
  downloadCancel: (task_id) => call('download_cancel', { task_id }),
  // The prepare / download runs still going (issue #130): a reloaded page binds to one again instead of losing it.
  taskActive: () => call('task_active'),
  retryPlan: (task_id) => call('download_retry_plan', { task_id }),
  clearDownloadHistory: () => call('download_history_clear'),
  engines: () => call('engine_list'),
  engineScanList: () => call('engine_scan_list'),
  engineScanAdd: (path) => call('engine_scan_add', { path }),
  engineScanRemove: (path) => call('engine_scan_remove', { path }),
  enginePreviewDescription: (description, format) => call('engine_preview_description', { description, format }),
  engineUseFound: (engine, root, pick_sample = false, health_only = false, exe = null) => call('engine_use_found', { engine, root, pick_sample, health_only, exe }),
  engineInstall: (engine, confirm = false) => call('engine_install', { engine, confirm }),
  engineInstallPlan: (engine) => call('engine_install_plan', { engine }),
  // The explicit official-folder check of a Basalt release folder (issue #281 follow-up 2). `engineOfficialOffer` fetches
  // nothing; `engineOfficialVerify` runs only with the confirmation block the offer answered, and the run reports on
  // `official://state`.
  engineOfficialOffer: (engine, root, release = '', pkg = '') => call('engine_official_offer', { engine, root, release: release || null, package: pkg || null }),
  engineOfficialVerify: (engine, root, release, pkg, confirmed) => call('engine_official_verify', { engine, root, release: release || null, package: pkg || null, confirmed }),
  engineOfficialCancel: (task_id) => call('engine_official_cancel', { task_id }),
  pickOfficialPackage: () => call('pick_official_package'),
  engineUpdatesCheck: (refresh = false) => call('engine_updates_check', { refresh }),
  engineUpdateStatus: () => call('engine_update_status'),
  engineUpdatePrepare: (engine) => call('engine_update_prepare', { engine }),
  engineUpdateRun: (engine, confirmed_generation = null, pick_sample = false) => call('engine_update_run', { engine, confirmed_generation, pick_sample }),
  engineUpdateCancel: () => call('engine_update_cancel'),
  engineRollback: (engine, confirmed_generation = null) => call('engine_rollback', { engine, confirmed_generation }),
  plan: (repo, file, engine, library_root, revision, source = null, smart_source_commit, library_id = null, build = null) => call('prepare_plan', { ...(smart_source_commit ? { smart_source_commit } : {}), ...(build ? { build } : {}), repo, file, engine, library_root, revision, ...(source ? { source } : {}), ...(library_id ? { library_id } : {}) }),
  run: (plan_id, mode = 'prepare_and_start', confirm = false) => call('prepare_run', { plan_id, mode, confirm }),
  basaltPack: (plan_id, confirm = false) => call('basalt_pack_run', { plan_id, confirm }),
  // MTP updates of a GGUF shard (item 112): cheap status, the one-time hash job, the plan, the upgrade and "Not now"
  mtpStatus: (paths) => call('mtp_status', { paths }),
  mtpCheck: (path) => call('mtp_check', { path }),
  mtpPlan: (path, in_place = false) => call('mtp_plan', { path, in_place }),
  mtpUpgrade: (path, mode, confirmed) => call('mtp_upgrade', { path, mode, confirmed }),
  mtpCancel: (task_id) => call('mtp_cancel', { task_id }),
  mtpNotNow: (digest, hide = true) => call('mtp_not_now', { digest, hide }),
  start: (repo, file, engine, preset, profile, revision, library_id = null, build = null) => call('instance_start', { repo, file, engine, preset: preset ?? null, profile: profile ?? null, revision, ...(library_id ? { library_id } : {}), ...(build ? { build } : {}) }),
  // Switch while a model runs (issue #163): the backend stops the engine, loads the chosen file and answers with the
  // start's own coded error; progress arrives as instance://state events.
  switchTo: (repo, file, engine, preset, profile, revision, library_id = null, build = null) => call('instance_switch', { repo, file, engine, preset: preset ?? null, profile: profile ?? null, revision, ...(library_id ? { library_id } : {}), ...(build ? { build } : {}) }),
  stop: () => call('instance_stop'),
  retryStop: (retry) => call('instance_retry_stop', retry),
  status: () => call('instance_status'),
  gateway: () => call('gateway_status'),
  audioHosts: () => call('audio_hosts_status'),
  audioHostStart: (req) => call('audio_host_start', req),
  audioHostStop: (req) => call('audio_host_stop', req),
  catalogRefresh: () => call('catalog_refresh'),
  byok: () => call('byok_get'),
  // NEEDS_BACKEND_ALIGNMENT (evidence candidate only): byok_get_turn_version
  // returns the instance-bound slot version directly as an opaque non-empty
  // string. No request fields are sent; the UI never parses/displays the value.
  byokTurnVersion: () => call('byok_get_turn_version'),
  prepareTurn: (keyRef, text) => call('byok_prepare_turn', { keyRef, text }),
  // Conditional explicit-Review prepare: expectedVersion is the opaque string
  // read above and is checked inside the host turn-state lock before ticket/HTTPS.
  // It stays out of the provider HTTPS request envelope and never falls back to
  // the legacy unguarded prepareTurn.
  prepareTurnConditional: (keyRef, text, expectedVersion) =>
    call('byok_prepare_turn', { keyRef, text, expectedVersion }),
  reviewTurn: (id, capability) => call(reviewCommandFor(capability === undefined ? reviewCapability : capability), { id }),
  cancelTurn: (id) => call('byok_cancel_turn', { id }),
  checkByokTarget: (keyRef) => call('byok_check_target', { keyRef }),
  saveByok: (req) => mutateByok('byok_save', req),
  deleteByok: (keyRef) => mutateByok('byok_delete', { keyRef }),
  settings: () => call('settings_get'),
  setSettings: (patch) => call('settings_set', { patch }),
  // The network check (0.1.8): probes every model/engine/update source and answers the rows and a suggested order.
  // `{ timeout_ms, groups }`: the first-run check asks for a short timeout, Settings for a longer one.
  networkDiagnose: (req = {}) => call('network_diagnose', req),
  // Settings → Storage (issue #125): the known library roots, what a move would take, and the move itself
  libraryRootAdd: (path) => call('library_root_add', { path }),
  libraryRootForget: (path) => call('library_root_forget', { path }),
  libraryRootKeep: () => call('library_root_keep'),
  libraryRootAutomatic: () => call('library_root_automatic'),
  libraryRootPlan: (path) => call('library_root_plan', { path }),
  libraryRootActivate: (path, mode) => call('library_root_activate', { path, mode }),
  libraryMoveCancel: () => call('library_move_cancel'),
  libraryMoveStatus: () => call('library_move_status'),
  logs: (n = 200) => call('logs_tail', { n }),
  // The 0.1.9 instance definitions (docs/instances-v1.md §4.6): the ones under `<library>/instances`, their live state,
  // the run folder's log, and one alias' lifecycle. The plural prefix belongs to the definitions — `start`/`stop` above
  // are still the 0.1.7 workspace's single instance, whose command names this release must not move.
  instancesList: () => call('instances_list'),
  instanceLogs: (alias, lines = 0) => call('instance_logs', { alias, lines }),
  instancesStart: (alias) => call('instances_start', { alias }),
  instancesStop: (alias) => call('instances_stop', { alias }),
  instancesRestart: (alias) => call('instances_restart', { alias }),
  // What the composer may attach (issue #239): whether the running model can see, from the same facts the library card shows.
  chatCapabilities: () => call('chat_capabilities'),
  chat: (messages, summary_tokens) => call('chat_send', { messages, summary_tokens }),
  chatCancel: (id) => call('chat_cancel', { id }),
  // updates, housekeeping, feedback
  updateStatus: () => call('update_status'),
  updateCheck: (manual = true) => call('update_check', { manual }),
  updateDownload: (install) => call('update_download', { install }),
  // Linux packages (0.1.7): an AppImage replaces itself, a .deb is only downloaded. Absent in the demo backend.
  linuxUpdateStatus: () => call('linux_update_status'),
  linuxUpdateCheck: () => call('linux_update_check'),
  linuxUpdateDownload: () => call('linux_update_download'),
  linuxUpdateRelaunch: () => call('linux_update_relaunch'),
  linuxUpdateOpenFolder: () => call('linux_update_open_folder'),
  diagnostics: (engineLog = false) => call('diagnostics_export', { engine_log: !!engineLog }),
  reveal: (path) => call('reveal_path', { path }),
  cacheScan: () => call('cache_scan'),
  cacheClean: (confirm) => call('cache_clean', { confirm }),
  hfCheck: () => call('hf_updates_check'),
  hfDismiss: (repo) => call('hf_updates_dismiss', { repo }),
  feedbackInfo: () => call('feedback_info'),
  aboutInfo: () => call('about_info'),
  cliInfo: () => call('cli_info'),
  cliSetPath: (on) => call('cli_set_path', { on }),
  openUrl: (url) => call('open_url', { url }),
  issuePrefill: (what, why, step, coded, opts = {}) => call('issue_prefill', { what, why, step, ...opts, ...(coded?.code ? { code: coded.code, params: coded.params || {} } : {}) }),
  /** `opts.preview_id` names the preview the user saw; without it nothing opens. `opts.include_logs` false leaves the log lines out. */
  issueOpen: (what, why, step, coded, opts = {}) => call('issue_open', { what, why, step, ...opts, ...(coded?.code ? { code: coded.code, params: coded.params || {} } : {}) }),
  star: (mode = 'auto') => call('github_star', { mode }),
  signinStart: (star = false) => call('github_signin_start', { star }),
  signinCancel: () => call('github_signin_cancel'),
  signout: () => call('github_signout'),
  legacyNotice: () => call('legacy_notice'),
  legacyImport: (paths) => call('legacy_import', { paths }),
  legacyDismiss: () => call('legacy_dismiss'),
  // performance monitor and remote access
  metricsSnapshot: () => call('metrics_snapshot'),
  metricsHistory: (range, model) => call('metrics_history', { range, model: model || null }),
  metricsExport: (range, model) => call('metrics_export_csv', { range, model: model || null }),
  remoteStatus: () => call('remote_status'),
  remoteKeys: () => call('remote_keys'),
  remoteEnable: (confirm) => call('remote_enable', { confirm }),
  remoteDisable: () => call('remote_disable'),
  remoteManagement: (enabled, confirm) => call('remote_management', { enabled, confirm }),
  /** The "require a key" switch of the LAN mode; turning it off needs confirm (whoever can reach it then needs no key). */
  remoteLanKey: (enabled, confirm) => call('remote_lan_key', { enabled, confirm }),
  /** A LAN access key of the person's own (0.1.9); `confirm` is required, the old key stops working at once. */
  remoteSetAccessKey: (key, confirm) => call('remote_set_access_key', { key, confirm }),
  remoteSetManagementKey: (key, confirm) => call('remote_set_management_key', { key, confirm }),
  remoteRegenerate: (which, confirm) => call('remote_regenerate', { which, confirm }),
  firewallCheck: () => call('firewall_check'),
  firewallOpen: (confirm) => call('firewall_open', { confirm }),
  // llama.cpp hub features (saved profiles, auto-load, speed test, vision, resource check): the gateway's management API,
  // through an allow-list in Rust. Answers { status, body }; hub.js turns a refusal into an Error with a plain sentence.
  hub: (method, path, body, query) => call('hub_call', { method, path, query: query || '', body: body ?? null }),
};

