// The `/admin` page's words and its state mapping, without the DOM.
//
// `app.js` imports this module in the browser; `crates/plinth-engines/tests/admin_state.mjs` imports it in Node, so the
// mapping from the gateway's JSON to what the page shows is tested without a browser. Keep it free of `document`.

export const LANGS = ['zh-CN', 'en'];

const ZH = {
  skip: '跳到内容',
  title: '局域网管理',
  subtitle: '同一个 Plinth 网关，为局域网里的设备管理模型和设置',
  connecting: '连接中…',
  online: '已连接',
  offline: '连不上网关',
  key_title: '这个网关要求访问密钥',
  key_body: '管理员打开了“要求密钥”。密钥只保存在这个浏览器标签页里，关闭后就忘掉。',
  key_placeholder: '访问密钥',
  key_save: '使用密钥',
  key_needed: '需要密钥才能读取状态。',
  status: '状态',
  f_model: '运行中的模型',
  f_port: '端口',
  f_uptime: '运行时间',
  f_clients: '连接的设备',
  f_bind: '监听地址',
  f_version: '版本',
  recent: '最近的请求',
  models: '模型',
  refresh: '刷新',
  models_note: '加载或切换会把当前模型换掉，正在生成的内容会被停止。',
  models_empty: '这个模型库里还没有模型。',
  load: '加载',
  switch: '切换',
  stop: '停止模型',
  running: '运行中',
  ready: '就绪',
  idle: '空闲',
  loading: '加载中',
  failed: '失败',
  shards: '{n} 个分片',
  lan: '局域网访问',
  lan_warn_title: '局域网里的任何人都能控制模型和设置',
  lan_warn_body: '当前是“无需密钥”模式：同一局域网内的设备只要能打开这个地址，就能加载、切换、停止模型和修改这里显示的设置。只在可信的局域网里使用；需要限制时打开“要求密钥”。',
  lan_on: '允许局域网里的设备使用',
  lan_key: '要求密钥（访问密钥 / 管理密钥）',
  lan_note_no_key: '无需密钥（0.1.7 的便利模式）。只接受私有局域网地址，公网来源会被拒绝。',
  lan_note_key: '要求密钥：聊天接口用访问密钥，管理接口用管理密钥。',
  lan_note_off: '只允许这台电脑访问（127.0.0.1）。',
  lan_unavailable: '这个网关不提供切换，请在 Plinth 桌面应用的设置里修改。',
  lan_saved: '已保存并切换。',
  urls: '地址',
  admin_url: '管理页面',
  api_url: '接口地址',
  copy: '复制',
  copied: '已复制',
  clients: '连接的设备',
  clients_empty: '还没有其他设备连接过。',
  requests: '{n} 次请求',
  just_now: '刚刚',
  seconds_ago: '{n} 秒前',
  minutes_ago: '{n} 分钟前',
  hours_ago: '{n} 小时前',
  days_ago: '{n} 天前',
  program: '程序设置',
  f_library: '模型库',
  f_engines: '引擎',
  f_proxy: '代理',
  program_note: '模型库位置、代理和更新检查在 Plinth 桌面应用的设置里修改；这个页面只读显示。这里改动的局域网开关会写回同一份设置。',
  none: '无',
  footer: 'Plinth 网关 · 仅限自己的局域网 · 页面不包含任何密钥',
};

const EN = {
  skip: 'Skip to content',
  title: 'LAN admin',
  subtitle: 'The same Plinth gateway, for managing models and settings from devices on your network',
  connecting: 'Connecting…',
  online: 'Connected',
  offline: 'Cannot reach the gateway',
  key_title: 'This gateway asks for an access key',
  key_body: 'The key is kept in this browser tab only and forgotten when you close it.',
  key_placeholder: 'Access key',
  key_save: 'Use key',
  key_needed: 'A key is needed to read the status.',
  status: 'Status',
  f_model: 'Running model',
  f_port: 'Port',
  f_uptime: 'Uptime',
  f_clients: 'Connected devices',
  f_bind: 'Listening on',
  f_version: 'Version',
  recent: 'Recent requests',
  models: 'Models',
  refresh: 'Refresh',
  models_note: 'Loading or switching replaces the running model; anything being generated stops.',
  models_empty: 'This library has no models yet.',
  load: 'Load',
  switch: 'Switch',
  stop: 'Stop model',
  running: 'Running',
  ready: 'Ready',
  idle: 'Idle',
  loading: 'Loading',
  failed: 'Failed',
  shards: '{n} shards',
  lan: 'LAN access',
  lan_warn_title: 'Anyone on the LAN can control models and settings',
  lan_warn_body: 'No-key mode is on: a device on the same local network that can open this address can load, switch and stop models and change the settings on this page. Use it only on a trusted network; turn on “require a key” to restrict it.',
  lan_on: 'Let devices on the local network use it',
  lan_key: 'Require a key (access key / management key)',
  lan_note_no_key: 'No key (the convenience mode of 0.1.7). Only private LAN addresses are accepted; public sources are refused.',
  lan_note_key: 'Keys required: the access key for chat clients, the management key for the management API.',
  lan_note_off: 'This PC only (127.0.0.1).',
  lan_unavailable: 'This gateway cannot switch it; change it in the Plinth desktop app settings.',
  lan_saved: 'Saved and switched.',
  urls: 'Addresses',
  admin_url: 'Admin page',
  api_url: 'API',
  copy: 'Copy',
  copied: 'Copied',
  clients: 'Connected devices',
  clients_empty: 'No other device has connected yet.',
  requests: '{n} requests',
  just_now: 'just now',
  seconds_ago: '{n} s ago',
  minutes_ago: '{n} min ago',
  hours_ago: '{n} h ago',
  days_ago: '{n} d ago',
  program: 'Program settings',
  f_library: 'Model library',
  f_engines: 'Engines',
  f_proxy: 'Proxy',
  program_note: 'The library path, proxy and update check are changed in the Plinth desktop app; this page shows them read-only. The LAN switch here is written back to the same settings.',
  none: 'none',
  footer: 'Plinth gateway · your own LAN only · this page holds no keys',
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
  const state = String(load?.state || (loaded ? 'ready' : 'idle'));
  const model = loaded?.alias || load?.model || null;
  const clients = Array.isArray(raw?.clients) ? raw.clients : [];
  return {
    connected: ok,
    model,
    state,
    stateLabel: t(lang, state === 'ready' && loaded ? 'running' : state),
    port,
    listen,
    uptime: Number(raw?.uptime_secs) || 0,
    uptimeLabel: ok ? fmtUptime(raw?.uptime_secs, lang) : '—',
    clients,
    clientCount: clients.length,
    lan: { enabled: !!raw?.lan?.enabled, require_key: !!raw?.lan?.require_key },
    keyRequired: !!(raw?.lan?.enabled && raw?.lan?.require_key),
    recent: Array.isArray(raw?.recent_log) ? raw.recent_log.slice(-50) : [],
    version: raw?.program?.version || null,
  };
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
    }));
  rows.sort((a, b) => Number(b.loaded) - Number(a.loaded) || a.name.localeCompare(b.name));
  return rows;
}

/** Whether the page should ask for a key: the gateway said so, or an answer was 401. */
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
