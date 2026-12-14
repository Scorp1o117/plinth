// The `/admin` page's words, its state mapping and its settings form logic, without the DOM.
//
// `app.js` imports this module in the browser; `crates/plinth-engines/tests/admin_state.mjs` imports it in Node, so the
// mapping from the gateway's JSON to what the page shows, the settings patch it builds and the checks it runs before a
// save are all tested without a browser. Keep it free of `document`.
//
// Nothing here holds a key: the login form's value goes straight to `POST /plinth/v1/admin/login` and is not kept; what
// the page remembers is the CSRF token the login answer carried.

export const LANGS = ['zh-CN', 'en'];

const ZH = {
  skip: '跳到内容',
  title: '网关管理',
  subtitle: '同一个 Plinth 网关：模型、设置和访问记录，都能从这里管理',
  connecting: '连接中…',
  online: '已连接',
  offline: '连不上网关',
  lang_label: '切换语言 / Switch language',
  none: '无',
  copy: '复制',
  copied: '已复制',
  refresh: '刷新',
  footer: 'Plinth 网关 · 仅限自己的电脑或局域网 · 页面不保存任何密钥',

  login_title: '用管理密钥登录',
  login_body: '密钥只发送一次，换成浏览器里的会话；这个页面不会把它存起来。',
  login_key: '管理密钥',
  login_submit: '登录',
  login_wrong: '密钥不对。',
  login_locked: '错误次数太多，等一会儿再试。',
  login_unavailable: '这个网关还没有管理密钥，暂时没有可以登录的密钥。请在 Plinth 应用的设置里生成。',
  login_open: '这个网关现在不需要登录（局域网无密钥模式）。登录后改设置会用会话保护这个标签页。',
  login_hint_local: '在这台电脑上，Plinth 应用和命令行不需要这里的登录。',
  login_hint_exempt: '已开启本机豁免。本机程序可能无需密钥、也无需本页登录，就能切换或停止正在运行的模型；这不是改模型文件。其他设备仍需密钥。本页管理操作需登录。仅在信任本机用户和程序时启用。',
  session_pill: '已登录',
  session_left: '{n} 后需要重新登录',
  logout: '退出登录',
  session_expired: '会话已过期，请重新登录。',

  status: '状态',
  f_state: '服务',
  f_model: '运行中的模型',
  f_engine: '引擎',
  f_port: '端口',
  f_uptime: '运行时间',
  f_version: '版本',
  f_clients: '连接的设备',
  f_bind: '监听地址',
  f_ctx: '上下文',
  f_tput: '速度',
  gpu: '显卡',
  gpu_none: '没有读到显卡。',
  gpu_vram: '显存 {used} / {total}',
  gpu_util: '占用 {n}%',
  ctx_line: '{used} / {max} 词元',
  tput_line: 'prefill {prefill} · decode {decode} 词元/秒',
  recent: '最近的请求',
  recent_empty: '还没有请求。',

  models: '模型',
  refresh_models: '刷新模型',
  models_note: '加载或切换会把当前模型换掉，正在生成的内容会被停止。',
  models_empty: '这个模型库里还没有模型。',
  load: '加载',
  switch: '切换',
  stop: '停止模型',
  running: '运行中',
  ready: '就绪',
  idle: '空闲',
  loading: '加载中',
  loading_pct: '加载中 {pct}%',
  failed: '失败',
  shards: '{n} 个分片',
  load_engine: '用哪个引擎加载',
  engine_auto: '按模型自动选择',
  engine_note: '引擎不同，速度和显存占用都不同；不确定就留“自动”。',
  requests: '{n} 次请求',
  just_now: '刚刚',
  seconds_ago: '{n} 秒前',
  minutes_ago: '{n} 分钟前',
  hours_ago: '{n} 小时前',
  days_ago: '{n} 天前',

  lan: '局域网访问',
  lan_warn_title: '局域网里的任何人都能控制模型和设置',
  lan_warn_body: '当前是“无需密钥”模式：同一局域网内的设备只要能打开这个地址，就能加载、切换、停止模型和修改设置。只在可信的局域网里使用；需要限制时打开“要求密钥”。',
  lan_on: '允许局域网里的设备使用',
  lan_key: '要求密钥（访问密钥 / 管理密钥）',
  lan_mgmt: '允许其他设备管理（加载、切换、停止）',
  lan_pill_no_key: '无密钥',
  lan_pill_key: '需要密钥',
  lan_pill_off: '仅本机',
  lan_note_no_key: '无需密钥（便捷模式）。只接受私有局域网地址，公网来源会被拒绝。',
  lan_note_key: '要求密钥：聊天接口用访问密钥，管理页面和管理接口用管理密钥。',
  lan_note_off: '只允许这台电脑访问（127.0.0.1）。',
  lan_unavailable: '这个网关不提供切换，请在 Plinth 桌面应用的设置里修改。',
  urls: '地址',
  admin_url: '管理页面',
  api_url: '接口地址',
  clients: '连接的设备',
  clients_empty: '还没有其他设备连接过。',

  settings: '设置',
  settings_note: '这些设置写回 Plinth 自己的 settings.json；密钥只写不读，页面上永远不显示已有的密钥。',
  settings_readonly: '这个程序没有接上可写的设置（命令行模式），这里只读显示。',
  settings_locked: '这些设置要登录后才能修改。在这台电脑上，也可以直接用 Plinth 桌面应用的设置页。',
  library: '模型库位置',
  library_known: '已知的模型库',
  library_hint: '填一个已存在的文件夹（不会移动或删除任何文件）。',
  engine_section: '引擎',
  engine_installed: '已安装',
  engine_latest: '最新',
  engine_update: '更新',
  engine_rollback: '回滚',
  engine_check: '检查更新',
  engine_none: '没有已安装的版本',
  engine_loading: '正在检查…',
  engine_load_default: '新加载默认用哪个引擎',
  engine_why: '不能更新：{why}',
  proxy: '网络代理',
  proxy_hint: '例如 http://127.0.0.1:7890，留空表示用系统代理。',
  sources: '下载来源',
  order: '模型来源顺序',
  order_hf: '先 Hugging Face',
  order_ms_first: '先 ModelScope',
  order_ms_only: '只用 ModelScope',
  hf_endpoints: 'Hugging Face 地址（每行一个）',
  ms_endpoints: 'ModelScope 地址（每行一个）',
  gh_mirrors: 'GitHub 镜像（每行一个）',
  lan_port: '端口',
  updates: '更新',
  update_mode: '更新方式',
  update_auto: '自动下载，下次启动安装',
  update_remind: '只提醒',
  update_endpoint: '更新地址（留空用内置的）',
  secrets: '密钥（只写）',
  hf_token: 'Hugging Face 令牌',
  ms_token: 'ModelScope 令牌',
  mgmt_key: '管理密钥',
  access_key: '访问密钥',
  access_key_hint: '留空不改。16 到 128 个可打印字符，不能有空格；保存后旧密钥立刻失效，正在使用的设备要重新输入。',
  secret_set: '已设置；留空不改',
  secret_unset: '未设置',
  write_only: '这些值只会写进设置，页面不会读回来。',
  access_key_changed: '访问密钥已替换，请用新密钥重新登录。',
  save: '保存设置',
  saving: '正在保存…',
  saved: '已保存。',
  port_note: '改端口会立刻重新监听，页面会短暂断开后自动重连。',
  invalid_port: '端口必须是 1024 到 65535 之间的数字。',
  invalid_proxy: '代理必须是 http:// 或 https:// 地址，或留空。',
  invalid_url: '地址必须以 http:// 或 https:// 开头。',
  invalid_endpoint: '更新地址必须留空或是 https:// 地址。',
  invalid_path: '模型库必须是一个已存在的文件夹的完整路径。',
  invalid_key: '管理密钥需要 20 到 128 个可打印的 ASCII 字符，不能有空格。',
  separate_management: '请将局域网设置和管理密钥分开保存。',
  confirm_management: '替换管理密钥？旧密钥将立即失效，所有管理会话都会结束。',
  management_changed: '管理密钥已替换，请用新密钥重新登录。',
  invalid_access_key: '访问密钥需要 16 到 128 个可打印字符，不能有空格。',
  invalid_order: '来源顺序不对。',
  error_generic: '保存没有成功：{message}',

  audit: '操作记录',
  audit_note: '这里只记录通过网关做的动作，不含提示词和回答，也不含任何密钥。',
  audit_empty: '还没有动作。',
  audit_time: '时间',
  audit_action: '动作',
  audit_model: '模型',
  audit_remote: '来源',
  audit_actor: '身份',
  audit_result: '结果',
  audit_ok: '成功',
  audit_failed: '失败',
  audit_local: '这台电脑',
  a_login: '登录',
  a_logout: '退出',
  a_model_load: '加载模型',
  a_model_stop: '停止模型',
  a_lan: '局域网开关',
  a_settings: '修改设置',
  a_engine: '引擎',
};

const EN = {
  skip: 'Skip to content',
  title: 'Gateway admin',
  subtitle: 'The same Plinth gateway: models, settings and the record of what happened, from one page',
  connecting: 'Connecting…',
  online: 'Connected',
  offline: 'Cannot reach the gateway',
  lang_label: '切换语言 / Switch language',
  none: 'none',
  copy: 'Copy',
  copied: 'Copied',
  refresh: 'Refresh',
  footer: 'Plinth gateway · your own PC or local network · this page keeps no keys',

  login_title: 'Sign in with the management key',
  login_body: 'The key is sent once and becomes a session in this browser; this page never stores it.',
  login_key: 'Management key',
  login_submit: 'Sign in',
  login_wrong: 'That is not the management key.',
  login_locked: 'Too many attempts. Try again in a few minutes.',
  login_unavailable: 'This gateway has no management key yet, so there is nothing to sign in with. Generate one in the Plinth app settings.',
  login_open: 'This gateway needs no sign-in right now (no-key LAN mode). Signing in makes changes from this tab use a protected session.',
  login_hint_local: 'On this PC the Plinth app and the command line do not need this sign-in.',
  login_hint_exempt: 'The loopback exemption is on. A local program may switch or stop the running model without a key or a sign-in here; it does not change model files. Other devices still need the key. Management actions on this page require a sign-in. Enable it only when you trust local users and programs on this PC.',
  session_pill: 'Signed in',
  session_left: 'sign-in ends in {n}',
  logout: 'Sign out',
  session_expired: 'The session ended. Sign in again.',

  status: 'Status',
  f_state: 'Service',
  f_model: 'Running model',
  f_engine: 'Engine',
  f_port: 'Port',
  f_uptime: 'Uptime',
  f_version: 'Version',
  f_clients: 'Connected devices',
  f_bind: 'Listening on',
  f_ctx: 'Context',
  f_tput: 'Speed',
  gpu: 'Graphics cards',
  gpu_none: 'No graphics card was read.',
  gpu_vram: 'VRAM {used} / {total}',
  gpu_util: '{n}% busy',
  ctx_line: '{used} / {max} tokens',
  tput_line: 'prefill {prefill} · decode {decode} tok/s',
  recent: 'Recent requests',
  recent_empty: 'No request yet.',

  models: 'Models',
  refresh_models: 'Refresh models',
  models_note: 'Loading or switching replaces the running model; anything being generated stops.',
  models_empty: 'This library has no models yet.',
  load: 'Load',
  switch: 'Switch',
  stop: 'Stop model',
  running: 'Running',
  ready: 'Ready',
  idle: 'Idle',
  loading: 'Loading',
  loading_pct: 'Loading {pct}%',
  failed: 'Failed',
  shards: '{n} shards',
  load_engine: 'Engine to load with',
  engine_auto: 'Choose for the model',
  engine_note: 'Engines differ in speed and memory use; leave it on “choose for the model” unless you know.',
  requests: '{n} requests',
  just_now: 'just now',
  seconds_ago: '{n} s ago',
  minutes_ago: '{n} min ago',
  hours_ago: '{n} h ago',
  days_ago: '{n} d ago',

  lan: 'LAN access',
  lan_warn_title: 'Anyone on the LAN can control models and settings',
  lan_warn_body: 'No-key mode is on: a device on the same local network that can open this address can load, switch and stop models and change the settings. Use it only on a trusted network; turn on “require a key” to restrict it.',
  lan_on: 'Let devices on the local network use it',
  lan_key: 'Require a key (access key / management key)',
  lan_mgmt: 'Let other devices manage (load, switch, stop)',
  lan_pill_no_key: 'No key',
  lan_pill_key: 'Key required',
  lan_pill_off: 'This PC only',
  lan_note_no_key: 'No key (the convenience mode). Only private LAN addresses are accepted; public sources are refused.',
  lan_note_key: 'Keys required: the access key for chat clients, the management key for this page and the management API.',
  lan_note_off: 'This PC only (127.0.0.1).',
  lan_unavailable: 'This gateway cannot switch it; change it in the Plinth desktop app settings.',
  urls: 'Addresses',
  admin_url: 'Admin page',
  api_url: 'API',
  clients: 'Connected devices',
  clients_empty: 'No other device has connected yet.',

  settings: 'Settings',
  settings_note: 'These are written back to Plinth’s own settings.json. Secrets are write-only: an existing one is never shown.',
  settings_readonly: 'This program has no writable settings attached (command-line mode); they are shown read-only.',
  settings_locked: 'Sign in to change these. On this PC the Plinth desktop app’s settings screen works too.',
  library: 'Model library',
  library_known: 'Known libraries',
  library_hint: 'An existing folder. Nothing is moved or deleted.',
  engine_section: 'Engines',
  engine_installed: 'Installed',
  engine_latest: 'Latest',
  engine_update: 'Update',
  engine_rollback: 'Roll back',
  engine_check: 'Check for updates',
  engine_none: 'No installed build',
  engine_loading: 'Checking…',
  engine_load_default: 'Engine for new loads',
  engine_why: 'Cannot update: {why}',
  proxy: 'Network proxy',
  proxy_hint: 'For example http://127.0.0.1:7890; empty uses the system proxy.',
  sources: 'Download sources',
  order: 'Model source order',
  order_hf: 'Hugging Face first',
  order_ms_first: 'ModelScope first',
  order_ms_only: 'ModelScope only',
  hf_endpoints: 'Hugging Face addresses (one per line)',
  ms_endpoints: 'ModelScope addresses (one per line)',
  gh_mirrors: 'GitHub mirrors (one per line)',
  lan_port: 'Port',
  updates: 'Updates',
  update_mode: 'Update mode',
  update_auto: 'Download automatically, install at next start',
  update_remind: 'Remind only',
  update_endpoint: 'Update address (empty uses the built-in one)',
  secrets: 'Secrets (write-only)',
  hf_token: 'Hugging Face token',
  ms_token: 'ModelScope token',
  mgmt_key: 'Management key',
  access_key: 'Access key',
  access_key_hint: 'Leave empty to keep it. 16 to 128 printable characters, no spaces. After saving, the old key stops working at once and devices have to enter the new one.',
  secret_set: 'Set; leave empty to keep it',
  secret_unset: 'Not set',
  write_only: 'These values are only written; the page never reads them back.',
  access_key_changed: 'The access key was replaced. Sign in again with the new key.',
  save: 'Save settings',
  saving: 'Saving…',
  saved: 'Saved.',
  port_note: 'A new port takes effect at once: the page briefly disconnects and reconnects.',
  invalid_port: 'The port must be a number from 1024 to 65535.',
  invalid_proxy: 'The proxy must be an http:// or https:// address, or empty.',
  invalid_url: 'An address must start with http:// or https://.',
  invalid_endpoint: 'The update address must be empty or an https:// address.',
  invalid_path: 'The library must be the full path of an existing folder.',
  invalid_key: 'Use 20 to 128 printable ASCII characters without spaces for the management key.',
  separate_management: 'Save LAN changes separately from the management key.',
  confirm_management: 'Replace the management key? The old key will stop working immediately and all admin sessions will end.',
  management_changed: 'Management key replaced. Sign in again with the new key.',
  invalid_access_key: 'An access key needs 16 to 128 printable characters, without spaces.',
  invalid_order: 'That source order is not one of the three.',
  error_generic: 'The save did not work: {message}',

  audit: 'Action log',
  audit_note: 'Only actions taken through the gateway are here: no prompt, no answer, no key.',
  audit_empty: 'No action yet.',
  audit_time: 'Time',
  audit_action: 'Action',
  audit_model: 'Model',
  audit_remote: 'From',
  audit_actor: 'Identity',
  audit_result: 'Result',
  audit_ok: 'ok',
  audit_failed: 'failed',
  audit_local: 'this PC',
  a_login: 'sign-in',
  a_logout: 'sign-out',
  a_model_load: 'load model',
  a_model_stop: 'stop model',
  a_lan: 'LAN switch',
  a_settings: 'settings change',
  a_engine: 'engine',
};

const STRINGS = { 'zh-CN': ZH, en: EN };

/** The page language for a browser language tag (`zh-CN`, `zh-Hans`, `en-US`). */
export function detectLang(tag) {
  const t = String(tag || '').toLowerCase();
  return t.startsWith('zh') ? 'zh-CN' : 'en';
}

export function otherLang(lang) {
  return lang === 'zh-CN' ? 'en' : 'zh-CN';
}

/** One word in the chosen language; unknown keys fall back to the key itself, and `{name}` is filled from `vars`. */
export function t(lang, key, vars) {
  const table = STRINGS[lang] || ZH;
  let s = table[key] ?? ZH[key] ?? key;
  for (const [k, v] of Object.entries(vars || {})) {
    s = s.split(`{${k}}`).join(String(v));
  }
  return s;
}

/** `"12 秒"` / `"3 min"` — coarse, enough for a status line. */
export function fmtUptime(secs, lang) {
  const s = Math.max(0, Math.floor(Number(secs) || 0));
  const zh = lang === 'zh-CN';
  if (s < 60) return zh ? `${s} 秒` : `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return zh ? `${m} 分钟` : `${m} min`;
  const h = Math.floor(m / 60);
  if (h < 48) return zh ? `${h} 小时 ${m % 60} 分` : `${h} h ${m % 60} min`;
  const d = Math.floor(h / 24);
  return zh ? `${d} 天 ${h % 24} 小时` : `${d} d ${h % 24} h`;
}

export function fmtBytes(n) {
  const b = Number(n) || 0;
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = b;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 10 ? 0 : 1).replace(/\.0$/, '')} ${units[i]}`;
}

/** MiB (the unit NVML reports) as a short size. */
export function fmtMib(n) {
  return fmtBytes((Number(n) || 0) * 1024 * 1024);
}

/** `"just now"` / `"4 min ago"` from `last_seen_secs`. */
export function fmtAgo(secs, lang) {
  const s = Math.max(0, Math.floor(Number(secs) || 0));
  if (s < 5) return t(lang, 'just_now');
  if (s < 60) return t(lang, 'seconds_ago', { n: s });
  if (s < 3600) return t(lang, 'minutes_ago', { n: Math.floor(s / 60) });
  if (s < 86400) return t(lang, 'hours_ago', { n: Math.floor(s / 3600) });
  return t(lang, 'days_ago', { n: Math.floor(s / 86400) });
}

/**
 * `GET /plinth/v1/status` → the page's own view. Tolerates a missing body (the gateway is old, or the answer was an
 * error) by returning the disconnected shape rather than throwing, so the page keeps polling.
 */
export function mapStatus(raw, lang) {
  const ok = !!(raw && raw.gateway === 'ok');
  const listen = typeof raw?.listen === 'string' ? raw.listen : '';
  const port = Number(raw?.port) || Number(listen.split(':').pop()) || null;
  const loaded = raw?.backend && typeof raw.backend === 'object' ? raw.backend : null;
  const load = raw?.load && typeof raw.load === 'object' ? raw.load : null;
  const model = raw?.model && typeof raw.model === 'object' ? raw.model : null;
  const state = String(load?.state || model?.state || (loaded ? 'ready' : 'idle'));
  const engine = String(model?.engine || loaded?.engine || '');
  const alias = loaded?.alias || load?.model || model?.alias || null;
  const clients = Array.isArray(raw?.clients) ? raw.clients : [];
  return {
    connected: ok,
    model: alias,
    alias,
    // The library id the load state names (`a/b.gguf`), which is what a model row compares against.
    loadModel: load?.model || null,
    engine: engine || null,
    state,
    stateLabel: t(lang, state === 'ready' && loaded ? 'running' : state),
    port,
    listen,
    uptime: Number(raw?.uptime_secs) || 0,
    uptimeLabel: ok ? fmtUptime(raw?.uptime_secs, lang) : '—',
    version: raw?.version || raw?.program?.version || null,
    pid: Number(raw?.pid) || null,
    clients,
    clientCount: clients.length,
    lan: { enabled: !!raw?.lan?.enabled, require_key: !!raw?.lan?.require_key },
    keyRequired: !!(raw?.lan?.enabled && raw?.lan?.require_key),
    recent: Array.isArray(raw?.recent_log) ? raw.recent_log.slice(-50) : [],
    sessions: Number(raw?.sessions) || 0,
    auditEntries: Number(raw?.audit_entries) || 0,
    // The loading progress (a percentage when the engine prints one, or Plinth's estimate; `null` when it knows neither).
    progress: model?.loading_progress == null ? null : Number(model.loading_progress),
    progressSource: model?.loading_progress_source || null,
    loadingElapsed: model?.loading_elapsed_ms == null ? null : Number(model.loading_elapsed_ms),
    error: load?.error || model?.error || null,
    context: {
      used: model?.ctx_used == null ? null : Number(model.ctx_used),
      max: model?.ctx_max == null ? null : Number(model.ctx_max),
    },
    speed: {
      prefill: model?.last_speed?.prefill_tps ?? model?.engine_speed?.prefill_tps ?? null,
      decode: model?.live_decode_tps ?? model?.last_speed?.decode_tps ?? model?.engine_speed?.decode_tps ?? null,
    },
    gpu: mapGpu(raw?.gpu),
    requestsInFlight: Number(model?.requests_in_flight) || 0,
    requestsTotal: Number(model?.requests_total) || 0,
    program: raw?.program && typeof raw.program === 'object' ? raw.program : null,
  };
}

/** The cards and their memory, from the status answer. A card without numbers is still listed by name. */
export function mapGpu(raw) {
  if (!raw || typeof raw !== 'object') return { source: 'none', cards: [], ram: null };
  const cards = (Array.isArray(raw.gpus) ? raw.gpus : []).map((g, i) => ({
    index: Number(g?.index ?? i),
    name: String(g?.name || `GPU ${i}`),
    usedMib: g?.vram_used_mib == null ? null : Number(g.vram_used_mib),
    totalMib: g?.vram_total_mib == null ? null : Number(g.vram_total_mib),
    util: g?.util_percent == null ? null : Number(g.util_percent),
    temperature: g?.temperature_c == null ? null : Number(g.temperature_c),
  }));
  return {
    source: String(raw.source || 'unknown'),
    cards,
    ram: raw.ram && typeof raw.ram === 'object' ? { used: Number(raw.ram.used_bytes) || 0, total: Number(raw.ram.total_bytes) || 0 } : null,
  };
}

/** One card as a line: `"NVIDIA GeForce RTX 4090 · 显存 8.2 GB / 24 GB · 占用 41%"`. */
export function gpuLine(card, lang) {
  const parts = [card.name];
  if (card.totalMib != null) parts.push(t(lang, 'gpu_vram', { used: card.usedMib == null ? '—' : fmtMib(card.usedMib), total: fmtMib(card.totalMib) }));
  if (card.util != null) parts.push(t(lang, 'gpu_util', { n: Math.round(card.util) }));
  return parts.join(' · ');
}

/** Context and speed lines for the dashboard, or `null` when the engine has not reported them. */
export function ctxLine(status, lang) {
  const c = status?.context;
  if (!c || c.max == null) return null;
  return t(lang, 'ctx_line', { used: c.used == null ? '—' : c.used, max: c.max });
}

export function tputLine(status, lang) {
  const s = status?.speed;
  if (!s || (s.prefill == null && s.decode == null)) return null;
  const fmt = (v) => (v == null ? '—' : Number(v).toFixed(1));
  return t(lang, 'tput_line', { prefill: fmt(s.prefill), decode: fmt(s.decode) });
}

/**
 * `GET /plinth/v1/net` → addresses and the LAN switches. `null` means the gateway did not answer that route (an older
 * build): the page then derives what it can from the status and leaves the switches disabled.
 */
export function mapNet(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const port = Number(raw.port) || null;
  const urls = (Array.isArray(raw.urls) ? raw.urls : [])
    .map((u) => (typeof u === 'string' ? u : u?.url))
    .filter((u) => typeof u === 'string' && u.length > 0);
  const adminUrls = (Array.isArray(raw.admin_urls) ? raw.admin_urls : []).filter((u) => typeof u === 'string');
  return {
    port,
    lan: { enabled: !!raw.lan?.enabled, require_key: !!raw.lan?.require_key },
    canSwitch: !!raw.can_switch,
    urls,
    adminUrls,
    clients: Array.isArray(raw.clients) ? raw.clients : [],
    program: raw.program && typeof raw.program === 'object' ? raw.program : null,
  };
}

/** `GET /plinth/v1/models` → rows in a stable order: the running one first, then by name. */
export function mapModels(raw) {
  const data = Array.isArray(raw) ? raw : Array.isArray(raw?.data) ? raw.data : [];
  const rows = data
    .filter((m) => m && typeof m.id === 'string')
    .map((m) => ({
      id: m.id,
      name: String(m.name || m.id.split('/').pop() || m.id),
      size: fmtBytes(m.size_bytes),
      shards: Number(m.shards) || 1,
      loaded: !!m.loaded,
      engine: m.engine || null,
      apiName: m.api_name || null,
    }));
  rows.sort((a, b) => Number(b.loaded) - Number(a.loaded) || a.name.localeCompare(b.name));
  return rows;
}

/** `GET /plinth/v1/admin/session` → what the login form and the header show. */
export function mapSession(raw, lang) {
  const r = raw && typeof raw === 'object' ? raw : {};
  const authenticated = !!r.authenticated;
  const expires = Number(r.expires_in) || 0;
  return {
    authenticated,
    csrf: typeof r.csrf_token === 'string' ? r.csrf_token : '',
    method: String(r.method || 'none'),
    expiresIn: expires,
    // `"1 h 59 min"`: when this browser has to sign in again
    expiresLabel: expires > 0 ? fmtUptime(expires, lang) : '',
    idleTimeout: Number(r.idle_timeout_secs) || 0,
    loginAvailable: !!r.login_available,
    keyRequired: !!r.key_required,
    // Whether this very request may read the management routes (status, net, ...) with no key and no session. A gateway
    // that does not say (an older build) leaves it null, and the page falls back to the mode words below.
    readWithoutSession: typeof r.read_without_session === 'boolean' ? r.read_without_session : null,
    noKeyLan: !!r.no_key_lan,
    managementKeySet: !!r.management_key_set,
    managementFromHere: !!r.management_from_here,
    managementRemote: !!r.management_remote,
    sessions: Number(r.sessions) || 0,
  };
}

/** Whether the page shows the login form at all. */
export function needsLogin(session) {
  if (!session) return false;
  return !session.authenticated && session.loginAvailable;
}

/** Whether the page may offer a form that changes something. */
export function canChange(session) {
  if (!session) return false;
  return session.authenticated || session.noKeyLan;
}

/**
 * Whether the page may read the gateway's status, models and network view. `key_required` is the gateway's LAN key
 * mode (`remote && lan_require_key`), not "this one request needs a key": from this PC too, a management read is
 * refused (and counted as a wrong key) until the page has a session, while a local-only gateway and the no-key LAN
 * mode leave those reads open. So a page that is not signed in on a key gateway must send nothing there; the session
 * answer is the only thing it may ask for (that route is how the browser signs in, and it is never counted).
 *
 * `read_without_session` is the gateway's own answer to that same question for this very request; it also covers the
 * loopback exemption, which the mode words cannot tell apart from the key mode. It is trusted when present. When an
 * older gateway does not send it, the mode words are the cautious fallback: a key gateway reads nothing before a
 * sign-in, as before. A page whose session answer has not arrived (or failed) is `null` and reads nothing either.
 */
export function canRead(session) {
  if (!session) return false;
  if (session.authenticated) return true;
  if (session.readWithoutSession === true) return true;
  if (session.readWithoutSession === false) return false;
  return session.noKeyLan || !session.keyRequired;
}

/**
 * Which note the sign-in form carries. The loopback exemption is the one unsigned local key-mode page whose reads are
 * open: `read_without_session` is true while `key_required` and `management_from_here` are true and the no-key LAN mode
 * is off. The note names what that switch lets local programs do without ever turning this read-only panel into a write
 * page; the mode words alone cannot tell the exemption apart from the key mode.
 */
export function loginNoteKey(session) {
  if (!session || session.authenticated) return null;
  if (session.noKeyLan) return 'login_open';
  if (session.readWithoutSession === true && session.keyRequired && session.managementFromHere) return 'login_hint_exempt';
  return session.managementFromHere ? 'login_hint_local' : null;
}

/**
 * `GET /plinth/v1/admin/settings` → the form's own state. Every value is a string as the form holds it, so a save can
 * compare it with what was loaded and send only what changed.
 */
export function mapSettings(raw) {
  const r = raw && typeof raw === 'object' ? raw : {};
  const p = r.program && typeof r.program === 'object' ? r.program : {};
  const lan = r.lan && typeof r.lan === 'object' ? r.lan : {};
  const lib = p.library && typeof p.library === 'object' ? p.library : {};
  const sources = p.sources && typeof p.sources === 'object' ? p.sources : {};
  const updates = p.updates && typeof p.updates === 'object' ? p.updates : {};
  const secrets = p.secrets && typeof p.secrets === 'object' ? p.secrets : {};
  const known = (Array.isArray(lib.known) ? lib.known : []).filter((x) => typeof x === 'string');
  const engines = (Array.isArray(p.engines) ? p.engines : []).map((e) => ({
    id: String(e?.id || ''),
    label: String(e?.label || e?.id || ''),
    installed: !!e?.installed,
    builds: (Array.isArray(e?.builds) ? e.builds : []).map((b) => ({
      version: String(b?.version || b?.build || ''),
      current: !!b?.current,
      dir: typeof b?.dir === 'string' ? b.dir : '',
    })),
    latest: typeof e?.latest === 'string' ? e.latest : '',
    updateAvailable: !!e?.update_available,
    canUpdate: e?.can_update !== false,
    why: typeof e?.why === 'string' ? e.why : '',
  }));
  const lines = (a) => (Array.isArray(a) ? a.filter((x) => typeof x === 'string') : []).join('\n');
  return {
    editable: !!r.editable,
    version: typeof p.version === 'string' ? p.version : typeof r.gateway?.version === 'string' ? r.gateway.version : null,
    gatewayVersion: typeof r.gateway?.version === 'string' ? r.gateway.version : null,
    library: {
      active: typeof lib.active === 'string' ? lib.active : '',
      known,
    },
    engines,
    loadDefault: typeof p.load_default === 'string' ? p.load_default : '',
    proxy: typeof p.proxy === 'string' ? p.proxy : '',
    sources: {
      order: normalizeOrder(sources.order),
      hfEndpoints: lines(sources.hf_endpoints),
      modelscopeEndpoints: lines(sources.modelscope_endpoints),
      githubMirrors: lines(sources.github_mirrors),
    },
    lan: {
      enabled: !!lan.enabled,
      requireKey: !!lan.require_key,
      managementRemote: !!lan.management_remote,
      port: String(lan.port ?? ''),
      fromGateway: true,
    },
    updates: {
      mode: updates.mode === 'remind' ? 'remind' : 'auto',
      endpoint: typeof updates.endpoint === 'string' ? updates.endpoint : '',
    },
    secrets: {
      hfTokenSet: secretsSet(secrets.hf_token),
      modelscopeTokenSet: secretsSet(secrets.modelscope_token),
      managementKeySet: secretsSet(secrets.management_key),
      accessKeySet: secretsSet(secrets.access_key),
    },
    language: p.language === 'en' ? 'en' : 'zh-CN',
    addresses: r.addresses && typeof r.addresses === 'object' ? r.addresses : { lan: [], admin_urls: [] },
  };
}

function secretsSet(v) {
  if (!v || typeof v !== 'object') return false;
  return !!v.set;
}

function normalizeOrder(o) {
  const s = String(o || '');
  if (s === 'modelscope_first' || s === 'modelscope_only') return s;
  return 'hf_first';
}

/** The order values the gateway accepts. */
export const ORDERS = ['hf_first', 'modelscope_first', 'modelscope_only'];

/** The engines the settings page may name (the gateway's own list). */
export const ENGINE_IDS = ['llama_cpp', 'strata', 'polystrata', 'basalt'];

function linesToArray(s) {
  const out = String(s || '')
    .split(/[\n,]/)
    .map((x) => x.trim().replace(/\/+$/, ''))
    .filter((x) => x.length > 0);
  return [...new Set(out)];
}

const isHttp = (s) => /^https?:\/\/[^\s/]+/i.test(s);

/**
 * The patch to send for a form state: only the fields that differ from what was loaded, plus any secret that was typed.
 * Never a secret that is already there (the page cannot read it, so it cannot send it back).
 */
export function buildPatch(form, original) {
  const patch = {};
  if (!form || !original) return patch;
  if (form.library !== original.library.active) patch.library = { active: String(form.library || '').trim() };
  if (form.loadDefault && form.loadDefault !== original.loadDefault) patch.engines = { load_default: form.loadDefault };
  if (form.proxy !== original.proxy) patch.network = { proxy: String(form.proxy || '').trim() };
  const sources = {};
  if (form.order !== original.sources.order) sources.order = form.order;
  if (form.hfEndpoints !== original.sources.hfEndpoints) sources.hf_endpoints = linesToArray(form.hfEndpoints);
  if (form.msEndpoints !== original.sources.modelscopeEndpoints) sources.modelscope_endpoints = linesToArray(form.msEndpoints);
  if (form.ghMirrors !== original.sources.githubMirrors) sources.github_mirrors = linesToArray(form.ghMirrors);
  if (Object.keys(sources).length) patch.sources = sources;
  const lan = {};
  if (form.lanOn !== original.lan.enabled) lan.enabled = form.lanOn;
  if (form.lanKey !== original.lan.requireKey) lan.require_key = form.lanKey;
  if (form.lanMgmt !== original.lan.managementRemote) lan.management_remote = form.lanMgmt;
  if (String(form.port).trim() !== String(original.lan.port)) lan.port = Number(String(form.port).trim());
  if (Object.keys(lan).length) patch.lan = lan;
  const updates = {};
  if (form.updateMode !== original.updates.mode) updates.mode = form.updateMode;
  if (form.updateEndpoint !== original.updates.endpoint) updates.endpoint = String(form.updateEndpoint || '').trim();
  if (Object.keys(updates).length) patch.updates = updates;
  const secrets = {};
  if (String(form.hfToken || '').length) secrets.hf_token = String(form.hfToken);
  if (String(form.modelscopeToken || '').length) secrets.modelscope_token = String(form.modelscopeToken);
  if (String(form.managementKey || '').length) secrets.management_key = String(form.managementKey);
  if (String(form.accessKey || '').length) secrets.access_key = String(form.accessKey);
  if (form.clearHfToken) secrets.hf_token = '';
  if (form.clearModelscopeToken) secrets.modelscope_token = '';
  if (Object.keys(secrets).length) patch.secrets = secrets;
  return patch;
}

/** Path check the gateway makes too: absolute, no `..`, not empty. The existence check is the server's. */
export function looksLikeFolderPath(s) {
  const v = String(s || '').trim();
  if (!v || v.length > 1024) return false;
  if (/[\u0000-\u001f]/.test(v)) return false;
  if (v.split(/[\\/]/).some((p) => p === '..')) return false;
  return /^[a-zA-Z]:[\\/]/.test(v) || v.startsWith('\\\\') || v.startsWith('/');
}

/**
 * The checks the page makes before it sends a patch (the gateway repeats them, with the folder existence check it alone
 * can make). Returns `{field: word}` for the first problem of each field, empty when the form is fine.
 */
export function validateSettings(form) {
  const errors = {};
  const port = String(form?.port ?? '').trim();
  if (!/^\d+$/.test(port) || Number(port) < 1024 || Number(port) > 65535) errors.port = 'invalid_port';
  const proxy = String(form?.proxy || '').trim();
  if (proxy && !isHttp(proxy)) errors.proxy = 'invalid_proxy';
  for (const [field, value] of [
    ['hfEndpoints', form?.hfEndpoints],
    ['msEndpoints', form?.msEndpoints],
    ['ghMirrors', form?.ghMirrors],
  ]) {
    const bad = linesToArray(value).find((u) => !isHttp(u));
    if (bad) errors[field] = 'invalid_url';
  }
  if (!ORDERS.includes(form?.order)) errors.order = 'invalid_order';
  const endpoint = String(form?.updateEndpoint || '').trim();
  if (endpoint && !/^https:\/\/[^\s/]+/i.test(endpoint)) errors.endpoint = 'invalid_endpoint';
  if (form?.library !== undefined && !looksLikeFolderPath(form.library)) errors.library = 'invalid_path';
  const mk = String(form?.managementKey || '');
  if (mk && !/^[\x21-\x7e]{20,128}$/u.test(mk.trim())) errors.managementKey = 'invalid_key';
  const ak = String(form?.accessKey || '').trim();
  if (ak && (ak.length < 16 || ak.length > 128 || !/^[\x21-\x7e]+$/.test(ak))) errors.accessKey = 'invalid_access_key';
  return errors;
}

/** `GET /plinth/v1/admin/audit` → the rows, newest first. */
export function mapAudit(raw) {
  const list = Array.isArray(raw) ? raw : Array.isArray(raw?.entries) ? raw.entries : [];
  return list
    .filter((e) => e && typeof e === 'object')
    .map((e) => ({
      id: Number(e.id) || 0,
      ts: typeof e.ts === 'string' ? e.ts : '',
      action: String(e.action || ''),
      model: typeof e.model === 'string' ? e.model : '',
      remote: typeof e.remote === 'string' ? e.remote : '',
      actor: String(e.actor || ''),
      ok: e.ok !== false,
      detail: typeof e.detail === 'string' ? e.detail : '',
    }));
}

/** One audit row's words: the action's own name and the time of day. */
export function auditLine(entry, lang) {
  const known = ['login', 'logout', 'model_load', 'model_stop', 'lan', 'settings', 'engine'];
  const action = known.includes(entry.action) ? t(lang, `a_${entry.action}`) : entry.action;
  const time = /T(\d{2}:\d{2}:\d{2})/.exec(entry.ts)?.[1] || entry.ts;
  return {
    action,
    model: entry.model || '—',
    remote: entry.remote || t(lang, 'audit_local'),
    actor: entry.actor || '—',
    result: t(lang, entry.ok ? 'audit_ok' : 'audit_failed'),
    time,
  };
}

/** Whether the page should ask for a key: an answer was 401 and the gateway says a login exists. */
export function needsKey(status, httpStatus) {
  return httpStatus === 401 || !!(status && status.keyRequired);
}

/** `"192.168.1.5 · 4 requests"` and when, for one client row. */
export function clientLine(c, lang) {
  return {
    ip: String(c?.ip || '?'),
    detail: t(lang, 'requests', { n: Number(c?.requests) || 0 }),
    ago: fmtAgo(c?.last_seen_secs, lang),
    path: typeof c?.last_path === 'string' ? c.last_path : '',
  };
}

/** `"192.168.1.5 · 4 requests"` for the compact status line. */
export function clientSummary(clients, lang) {
  if (!Array.isArray(clients) || clients.length === 0) return t(lang, 'none');
  return clients.map((c) => `${c.ip} (${t(lang, 'requests', { n: Number(c.requests) || 0 })})`).join(', ');
}

/** A LAN warning is shown only when devices may use the gateway with no key. */
export function showLanWarning(lan) {
  return !!(lan && lan.enabled && !lan.require_key);
}

/** The models row's state word and progress, for the pill on the row. */
export function modelState(status, model) {
  if (!status || !model) return { state: 'idle', label: null, pct: null };
  if (model.loaded) return { state: 'running', label: 'running', pct: null };
  // The gateway names a loading or failed model by its library id; a row knows its id, its name and its API alias.
  const named = [status.loadModel, status.model, status.alias].filter((x) => typeof x === 'string' && x.length > 0);
  const mine = [model.id, model.apiName, model.name].filter((x) => typeof x === 'string' && x.length > 0);
  // `a/b.gguf` names the same model as the row's id `a/b.gguf`, its name `b` or its alias.
  const stem = (x) => x.split('/').pop().replace(/\.(gguf|basalt)$/i, '').toLowerCase();
  const same = named.some((n) => mine.some((m) => n === m || n.toLowerCase().endsWith(`/${m.toLowerCase()}`) || stem(n) === m.toLowerCase()));
  if (same && status.state !== 'ready') return { state: status.state, label: status.state, pct: status.progress };
  return { state: 'idle', label: null, pct: null };
}
