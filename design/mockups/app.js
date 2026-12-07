/* Plinth desktop mockup. Static, offline, simulated state. No network, no engines. */
'use strict';
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const ico = (n, sm) => `<svg class="icon${sm ? ' sm' : ''}" aria-hidden="true" focusable="false"><use href="#i-${n}"/></svg>`;
const q = new URLSearchParams(location.search);
const STILL = q.has('still');
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

/* ---------- data ---------- */
const ENGINES = [
  { id: 'strata-native', icon: 'engine-strata', name: 'Strata · 原生 pack', sub: 'q4-lite · 16 GB 档', tag: 'READY', badge: 'sage', port: 18082, exe: 'D:\\Plinth\\components\\strata\\strata.exe', fam: 'strata' },
  { id: 'strata-gguf', icon: 'engine-strata', name: 'Strata · GGUF 派生 pack', sub: 'trunk40.gguf + 派生 pack', tag: 'STALE', badge: 'sage', port: 18082, exe: 'D:\\Plinth\\components\\strata\\strata.exe', fam: 'strata' },
  { id: 'polystrata', icon: 'engine-polystrata', name: 'PolyStrata · 双分片直读', sub: '需要 ≥ 20 GB 显存', tag: 'BETA', badge: 'lavender', port: 18083, exe: 'D:\\Plinth\\components\\polystrata\\polystrata.exe', fam: 'poly' },
  { id: 'basalt', icon: 'engine-basalt', name: 'Basalt 引擎 · 实验', sub: '.basalt 转换包 · v0.6.2', tag: 'EXPERIMENTAL', badge: 'mist', port: 18084, exe: 'D:\\Plinth\\components\\basalt\\v0.6.2\\basalt.exe', fam: 'basalt' },
  { id: 'llama', icon: 'engine-llama', name: 'llama.cpp · GGUF', sub: '直接读 GGUF · 无派生缓存', tag: 'STABLE', badge: 'sand', port: 18081, exe: 'D:\\Plinth\\components\\llama.cpp\\llama-server.exe', fam: 'llama' },
];
const E = (id) => ENGINES.find((e) => e.id === id);

const S = {
  sel: 'strata-native',
  run: { state: 'running', engine: 'strata-native', pid: 18432, since: '16:02' },
  cache: { 'strata-native': 'fresh', 'strata-gguf': 'stale', polystrata: 'fresh', basalt: 'fresh', llama: 'fresh' },
  rebuild: 0,
  conv: { state: 'running', pct: 38, done: 13.05, total: 34.35 },
  dl: { state: 'running', mb: 641.0, total: 902.8, speed: 3.1, mirror: 'hf-mirror.com' },
  jobs: { failed: true, cancelled: false, done: true },
  theme: 'system',
  install: { stage: -1, failed: false, busy: false },
  pv: {},
  adv: [{ k: 'rope-scaling', v: 'yarn' }, { k: 'rope-scale', v: '4' }, { k: 'spec-min-p', v: '0.5' }, { k: 'env:STRATA_IQ_MT_MIN', v: '1' }],
  saved: null,
  dirty: false,
};

const PARAMS = {
  strata: [
    { k: 'gpu', label: 'GPU 设备', flag: '--gpu', kind: 'enum', opts: [['auto', '自动'], ['0', '0 · RTX 5070 Ti']], def: 'auto', rec: '0', desc: '选择承载权重的显卡', ev: '依据：本机只有一张显卡，固定 0 避免枚举抖动' },
    { k: 'split', label: '层切分', flag: '--layer-split', kind: 'enum', opts: [['auto', '自动'], ['front24', '前 24 层上显卡'], ['even', '均分']], def: 'auto', rec: 'front24', desc: '决定多少层放进显存，其余走内存映射', ev: '依据：16 GB 显存，权重约 8.62 GB' },
    { k: 'reserve', label: '显存预留', unit: 'MiB', flag: '--vram-reserve-mib', kind: 'number', min: 0, max: 4096, def: 1024, rec: 1536, desc: '给驱动与桌面留出的余量', ev: '依据：桌面合成器常驻约 0.9 GB' },
    { k: 'kv', label: 'KV 缓存精度', flag: '--kv', kind: 'enum', opts: [['f16', 'f16'], ['int8', 'int8'], ['q4', 'q4 · 未验收', { unv: true }]], def: 'f16', rec: 'int8', desc: '精度越低越省显存', ev: '依据：int8 在 32768 上下文下误差在验收范围内' },
    { k: 'pleio', label: 'PLE 读取方式', flag: '--ple-io', kind: 'enum', opts: [['mmap', '内存映射'], ['ram', '载入内存'], ['direct', '直接读盘', { blocked: '被阻止：当前驱动未提供 DirectStorage' }]], def: 'mmap', rec: 'ram', desc: 'PLE 分片约 11.52 GB', ev: '依据：32 GB 内存足够常驻' },
    { k: 'spec', label: '推测解码草稿长度', unit: 'token', flag: '--spec', kind: 'number', min: 0, max: 8, def: 0, rec: 4, desc: '0 表示关闭', ev: '依据：短文本场景实测提速 1.4×' },
    { k: 'warm', label: '启动时预热', flag: '--warmup', kind: 'bool', def: false, rec: true, desc: '提前触发首次内核编译', ev: '依据：首个请求延迟更稳定' },
  ],
  poly: [
    { k: 'gpu', label: 'GPU 设备', flag: '--gpu', kind: 'enum', opts: [['auto', '自动'], ['0', '0 · RTX 5070 Ti']], def: 'auto', rec: '0', desc: '选择承载权重的显卡', ev: '依据：本机只有一张显卡' },
    { k: 'reserve', label: '显存预留', unit: 'MiB', flag: '--vram-reserve-mib', kind: 'number', min: 0, max: 4096, def: 1024, rec: 1536, desc: '给驱动与桌面留出的余量', ev: '依据：桌面合成器常驻约 0.9 GB' },
    { k: 'kv', label: 'KV 缓存精度', flag: '--kv', kind: 'enum', opts: [['f16', 'f16'], ['int8', 'int8']], def: 'f16', rec: 'int8', desc: '精度越低越省显存', ev: '依据：32768 上下文' },
    { k: 'tok', label: 'Tokenizer 缓存目录', flag: '--tok-cache', kind: 'path', def: 'D:\\Plinth\\cache\\tok', rec: 'D:\\Plinth\\cache\\tok', desc: '两个分片共用一份 tokenizer 缓存', ev: '依据：默认位置' },
  ],
  basalt: [
    { k: 'gpu', label: 'GPU 设备', flag: '--gpu', kind: 'enum', opts: [['auto', '自动'], ['0', '0 · RTX 5070 Ti']], def: 'auto', rec: '0', desc: '选择承载权重的显卡', ev: '依据：本机只有一张显卡' },
    { k: 'reserve', label: '显存预留', unit: 'MiB', flag: '--vram-reserve-mib', kind: 'number', min: 0, max: 4096, def: 1024, rec: 1536, desc: '给驱动与桌面留出的余量', ev: '依据：实验构建内核更占显存' },
    { k: 'kv', label: 'KV 缓存精度', flag: '--kv', kind: 'enum', opts: [['f16', 'f16'], ['int8', 'int8', { unv: true }]], def: 'f16', rec: 'f16', desc: '实验构建只验收了 f16', ev: '依据：int8 路径尚未验收' },
    { k: 'pack', label: '转换包目录', flag: '--pack', kind: 'path', def: 'D:\\Plinth\\cache\\basalt', rec: 'D:\\Plinth\\cache\\basalt', desc: '.basalt 转换包所在位置', ev: '依据：转换任务的输出目录' },
  ],
  llama: [
    { k: 'ngl', label: 'GPU 层数', flag: '--n-gpu-layers', kind: 'number', min: 0, max: 99, def: 0, rec: 99, desc: '全部放进显存时最快', ev: '依据：权重 8.62 GB 放得下' },
    { k: 'fa', label: 'Flash Attention', flag: '--flash-attn', kind: 'bool', def: false, rec: true, desc: '减少长上下文的显存与耗时', ev: '依据：sm_120 已验收' },
    { k: 'kv', label: 'KV 缓存精度', flag: '--cache-type-k', kind: 'enum', opts: [['f16', 'f16'], ['q8_0', 'q8_0']], def: 'f16', rec: 'q8_0', desc: '精度越低越省显存', ev: '依据：误差在验收范围内' },
    { k: 'thr', label: 'CPU 线程', unit: '个', flag: '--threads', kind: 'number', min: 1, max: 32, def: 8, rec: 12, desc: '只影响内存映射部分', ev: '依据：24 线程中取一半' },
  ],
};
const ADV_POOL = [
  ['rope-scaling', '--rope-scaling', 'RoPE 缩放方式，扩展上下文时使用', 'yarn'],
  ['rope-scale', '--rope-scale', 'RoPE 缩放倍数', '4'],
  ['spec-min-p', '--spec-min-p', '推测解码接受阈值', '0.5'],
  ['batch', '--batch-size', '预填充批大小', '512'],
  ['ubatch', '--ubatch-size', '物理批大小', '256'],
  ['mlock', '--mlock', '锁定内存，避免被换出', 'on'],
  ['numa', '--numa', 'NUMA 策略', 'off'],
  ['env:STRATA_IQ_MT_MIN', 'env STRATA_IQ_MT_MIN', '多线程反量化的最小块数（环境变量）', '1'],
];
const FILES = [
  { n: 'qwen4-35b-a3b-00001-of-00003.gguf', role: 'Shard 1', size: '8.34 GB', st: 'verified', sha: 'b7e4…09c8', note: '与缓存指纹不一致，需重建' },
  { n: 'qwen4-35b-a3b-00002-of-00003.gguf', role: 'Shard 2 · PLE', size: '11.52 GB', st: 'verified', sha: '9d21…c4f7', note: '复用 · 硬链接自 llama.cpp 资产库' },
  { n: 'qwen4-35b-a3b-00003-of-00003.gguf', role: 'Shard 3', size: '2.17 GB', st: 'verified', sha: '27aa…e013' },
  { n: 'tokenizer.model', role: '分词器', size: '4.2 MB', st: 'nohash', sha: '' },
  { n: 'chat_template.jinja', role: '对话模板', size: '2.0 KB', st: 'size', sha: '', note: '期望 3.3 KB，实际 2.0 KB' },
  { n: 'mmproj-BF16.gguf', role: 'Vision 投影 · 可选', size: '902.8 MB', st: 'missing', sha: '41ce…8b60' },
];
const ST = {
  verified: ['success', '已校验'], missing: ['clock', '缺失'], size: ['warning', '尺寸不符'], hash: ['error', '哈希不符'], nohash: ['info', '未公布哈希'],
};
const ROUTE_BUILDS = {
  strata: [['0.9.4', '0.9.4 · 推荐'], ['0.9.3', '0.9.3 · 较旧'], ['1.0.0-rc', '1.0.0-rc · 不可用', '需要 CUDA 13 运行时，当前驱动提供 12.8']],
  poly: [['0.4.1', '0.4.1 · 推荐']],
  basalt: [['0.6.2', '实验构建 v0.6.2 · 固定']],
  llama: [['b6421', 'b6421 · 推荐'], ['b6102', 'b6102 · 较旧']],
};

/* ---------- helpers ---------- */
const timers = new Set();
const later = (fn, ms) => { const t = setTimeout(() => { timers.delete(t); fn(); }, ms); timers.add(t); return t; };
function toast(msg, icon = 'success') {
  const el = document.createElement('div');
  el.className = 'toast';
  el.innerHTML = `<span class="draw">${ico(icon, true)}</span><span>${esc(msg)}</span>`;
  $('#toasts').append(el);
  later(() => { el.classList.add('out'); later(() => el.remove(), 220); }, 2600);
}
function bad(el, msg) {
  if (!el) return;
  el.classList.remove('shake'); void el.offsetWidth; el.classList.add('shake');
  el.addEventListener('animationend', () => el.classList.remove('shake'), { once: true });
  if (msg) toast(msg, 'error');
}
function flash(el) { if (!el) return; el.classList.remove('pulse'); void el.offsetWidth; el.classList.add('pulse'); }
const gb = (n) => n.toFixed(2);
const eng = () => E(S.sel);
const running = () => S.run.state === 'running' && S.run.engine;
const locked = () => S.run.state !== 'stopped' && S.run.engine === S.sel;

/* ---------- theme ---------- */
const THEMES = ['system', 'light', 'dark'];
const TH_ICON = { system: 'monitor', light: 'sun', dark: 'moon' };
const TH_NAME = { system: '跟随系统', light: '浅色', dark: '深色' };
function setTheme(t, silent) {
  S.theme = t;
  if (t === 'system') document.documentElement.removeAttribute('data-theme'); else document.documentElement.dataset.theme = t;
  const b = $('#btn-theme');
  b.innerHTML = ico(TH_ICON[t]);
  b.setAttribute('aria-label', `切换主题：当前${TH_NAME[t]}`);
  $$('input[name=theme]').forEach((r) => { r.checked = r.value === t; });
  if (!silent) toast(`外观：${TH_NAME[t]}`, TH_ICON[t]);
}

/* ---------- router ---------- */
const VIEWS = ['studio', 'prepare', 'tuning', 'assets', 'logs'];
function route(first) {
  const name = (location.hash.match(/^#\/(\w+)/) || [])[1];
  const v = VIEWS.includes(name) ? name : 'studio';
  $$('[data-view]').forEach((s) => { s.hidden = s.dataset.view !== v; });
  $$('[data-nav]').forEach((a) => { if (a.dataset.nav === v) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); });
  $('#main').scrollTop = 0;
  document.title = `${{ studio: '工作台', prepare: '准备', tuning: '参数', assets: '资产', logs: '日志' }[v]} · Plinth`;
  if (v === 'tuning') renderTuning();
  if (!first) $(`#h-${v}`).focus({ preventScroll: true });
}

/* ---------- studio ---------- */
function engState(id) {
  if (id === 'basalt' && S.conv.state === 'running') return ['busy', `转换中 ${Math.round(S.conv.pct)}%`];
  if (S.run.engine === id) return [S.run.state, { running: '运行中', starting: '启动中', stopping: '停止中', error: '出错' }[S.run.state]];
  if (S.cache[id] === 'stale') return ['stopped', '缓存过期'];
  return ['stopped', '已停止'];
}
// Badge colour follows the meaning of the tag: ready / stable = sage, stale = sand, beta / experimental = lavender, running = ink.
const TAG_COLOR = { READY: 'sage', STABLE: 'sage', STALE: 'sand', REBUILDING: 'ink', RUNNING: 'ink', BETA: 'lavender', EXPERIMENTAL: 'lavender' };
const tagClass = (id) => TAG_COLOR[tagOf(id)] || 'mist';
function tagOf(id) {
  if (S.cache[id] === 'stale') return 'STALE';
  if (S.cache[id] === 'rebuilding') return 'REBUILDING';
  if (S.run.engine === id && S.run.state === 'running') return 'RUNNING';
  return E(id).tag;
}
function renderEngines() {
  $('#engine-list').innerHTML = ENGINES.map((e) => {
    const [s, w] = engState(e.id);
    const th = { sage: 'th-sage', lavender: 'th-lavender', mist: 'th-mist', sand: 'th-sand' }[e.badge];
    return `<button class="row" role="radio" aria-checked="${e.id === S.sel}" data-action="select-engine" data-eng="${e.id}">
      <span class="thumb ${th}">${ico(e.icon)}</span>
      <span class="grow"><span class="t-item">${esc(e.name)}</span><span class="t-meta">${esc(e.sub)}</span></span>
      <span class="tail"><span class="badge ${tagClass(e.id)}">${tagOf(e.id)}</span><span class="state"><span class="dot" data-s="${s}"></span>${w}</span></span></button>`;
  }).join('');
}
function est() {
  const ctx = +($('#f-ctx')?.value || 32768);
  const v = pv();
  const kv = v.kv === 'int8' || v.kv === 'q8_0' ? 0.0431 : 0.0862;
  const reserve = (+v.reserve || 1024) / 1024;
  const w = 8.62, k = ctx / 1024 * kv;
  return { w, k, r: reserve, total: w + k + reserve };
}
function ring(id, segs, total, unit) {
  const r = 48; let start = 0;
  const used = segs.reduce((a, s) => a + s[1], 0);
  const circles = segs.map(([c, v]) => { const len = Math.max(0, v / total * 100); const el = `<circle class="${c}" cx="60" cy="60" r="${r}" pathLength="100" stroke-dasharray="${Math.max(0, len - 0.8).toFixed(2)} ${(100 - len + 0.8).toFixed(2)}" stroke-dashoffset="${(-start).toFixed(2)}"/>`; start += len; return el; }).join('');
  $(id).innerHTML = `<svg viewBox="0 0 120 120" aria-hidden="true"><circle class="r-bg" cx="60" cy="60" r="${r}" pathLength="100" stroke-dasharray="100 0"/>${circles}</svg>
    <div class="ring-c"><span class="t-num">${used.toFixed(1)}</span><span class="t-meta">/ ${total} ${unit}</span></div>`;
}
function legend(id, rows) { $(id).innerHTML = rows.map(([c, l, v]) => `<li><i class="${c}"></i>${l}<b>${v}</b></li>`).join(''); }
function renderMeters() {
  const e = est();
  const on = running();
  const live = on ? [['r1', e.w], ['r2', e.k], ['r3', 0.92]] : [['r1', 0], ['r2', 0], ['r3', 0.92]];
  const segs = on ? live : [['r3', 0.92]];
  ring('#ring-vram', segs, 16, 'GB');
  legend('#leg-vram', on ? [['c1', '权重', gb(e.w)], ['c2', 'KV 缓存', gb(e.k)], ['c3', '其他', '0.92']] : [['c1', '权重', '0.00'], ['c2', 'KV 缓存', '0.00'], ['c3', '其他', '0.92']]);
  const ram = on ? [['r1', 11.52], ['r2', 3.9], ['r3', 6.0]] : [['r3', 2.8]];
  ring('#ring-ram', ram, 32, 'GB');
  legend('#leg-ram', on ? [['c1', 'PLE 内存映射', '11.52'], ['c2', '引擎', '3.90'], ['c3', '转换 + 系统', '6.00']] : [['c1', 'PLE 内存映射', '0.00'], ['c2', '引擎', '0.00'], ['c3', '系统', '2.80']]);
}
function alerts() {
  const a = [];
  const e = eng();
  if (S.cache['strata-gguf'] === 'stale') a.push(['stale-cache', '缓存过期', '源权重已变更，缓存需重建。Strata · GGUF 派生 pack 在重建前无法启动', 'tuning', '去重建']);
  if (S.cache['strata-gguf'] === 'rebuilding') a.push(['cache', '重建中', `Strata · GGUF 派生缓存重建 ${Math.round(S.rebuild)}%`, 'tuning', '查看']);
  if (e.id === 'polystrata') a.push(['warning', '硬件不兼容', 'PolyStrata 需要至少 20 GB 显存，本机只有 16 GB。可以保存配置，但无法启动', 'tuning', '看参数']);
  if (running()) a.push(['info', '性能提示', 'PLE 分片走内存映射，冷启动首 token 约慢 2 秒。把“PLE 读取方式”改为载入内存可以消除', 'tuning', '去调整']);
  if (S.conv.state === 'running') a.push(['convert', '转换中', `Basalt 转换 ${S.conv.done.toFixed(2)} / ${S.conv.total} GiB，完成前不能启动 Basalt`, 'prepare', '查看任务']);
  if (!a.length) a.push(['success', '正常', '没有需要处理的事项', null]);
  $('#attn-count').textContent = a[0][1] === '正常' ? '0' : a.length;
  $('#alerts').innerHTML = a.map(([ic, lv, t, to, lb]) => `<div class="alert-row">${ico(ic)}<div class="grow"><span class="t-item">${lv}</span><span class="t-meta">${t}</span></div>${to ? `<button class="btn btn-ghost sm" data-action="goto" data-to="${to}">${lb}</button>` : ''}</div>`).join('');
}
const HEAD = {
  stopped: '引擎已停止，随时启动', starting: '正在启动，请稍候', running: '运行中，API 已就绪', stopping: '正在停止', error: '启动失败，请查看原因',
};
let lastSlab = '';
function renderSlab() {
  const e = eng();
  const sameRun = S.run.engine === S.sel;
  const state = sameRun ? S.run.state : 'stopped';
  const slab = $('#slab');
  if (slab.dataset.state !== state) { const em = slab.querySelector('.emblem'); em.classList.remove('bump'); void em.getBoundingClientRect(); em.classList.add('bump'); }
  slab.dataset.state = state;
  $('#slab-eyebrow').textContent = `${e.name.split(' ')[0].toUpperCase()} · ${state.toUpperCase()}`;
  let head = HEAD[state];
  if (state === 'stopped' && S.cache[S.sel] === 'stale') head = '缓存已过期，先重建再启动';
  if (state === 'stopped' && S.sel === 'basalt' && S.conv.state === 'running') head = '转换进行中，完成后可启动';
  if (state === 'stopped' && S.sel === 'polystrata') head = '本机显存不足，无法启动';
  const h2 = $('#slab-title');
  if (lastSlab !== head) { h2.textContent = head; h2.classList.remove('swap'); void h2.offsetWidth; h2.classList.add('swap'); lastSlab = head; }
  const m = [];
  m.push(`<span>${ico('gpu', true)}显存 <b>${state === 'running' ? gb(est().total - est().r + 0.92) : '—'}</b> / 16 GB</span>`);
  m.push(`<span>${ico('link', true)}端口 <b>${e.port}</b></span>`);
  m.push(`<span>${ico('terminal', true)}PID <b>${state === 'running' || state === 'stopping' ? S.run.pid : '—'}</b></span>`);
  $('#slab-meta').innerHTML = m.join('');
  const btn = $('#slab-main');
  const label = { stopped: '启动', starting: '启动中…', running: '停止实例', stopping: '停止中…', error: '重试启动' }[state];
  const icon = { stopped: 'start', starting: 'loader', running: 'stop', stopping: 'loader', error: 'restart' }[state];
  btn.innerHTML = `${ico(icon, true).replace('class="icon', (state === 'starting' || state === 'stopping') ? 'class="icon spin' : 'class="icon')}<span>${label}</span>`;
  const busy = state === 'starting' || state === 'stopping';
  const blocked = (S.sel === 'basalt' && S.conv.state === 'running') || S.sel === 'polystrata';
  btn.disabled = busy;
  btn.setAttribute('aria-disabled', busy || (state === 'stopped' && blocked) ? 'true' : 'false');
  btn.title = state === 'stopped' && blocked ? (S.sel === 'basalt' ? '转换完成前不能启动 Basalt' : '本机显存不足') : '';
  const proof = $('#slab-proof');
  proof.hidden = !(S.sel.startsWith('strata') || S.sel === 'polystrata' || S.sel === 'basalt');
  $('#slab-test').setAttribute('aria-disabled', state === 'running' ? 'false' : 'true');
  $('#model-run').textContent = running() ? `${E(S.run.engine).name} · 运行中 · PID ${S.run.pid}` : S.run.state === 'stopped' ? '无' : `${E(S.run.engine).name} · ${{ starting: '启动中', stopping: '停止中', error: '出错' }[S.run.state]}`;
}
function renderStatus() {
  const r = S.run;
  const dls = (S.dl.state === 'running' ? 1 : 0) + (S.conv.state === 'running' ? 1 : 0);
  const errs = (S.jobs.failed ? 1 : 0) + (r.state === 'error' ? 1 : 0);
  const run = r.engine && r.state !== 'stopped' ? `${E(r.engine).name} ${{ running: '运行中', starting: '启动中', stopping: '停止中', error: '出错' }[r.state]} · :${E(r.engine).port}` : '无运行实例';
  $('#status-text').textContent = `服务已连接 · ${run} · ${dls} 个任务${errs ? ` · ${errs} 个错误` : ''}`;
  $('#status-dot').dataset.s = r.state === 'stopped' ? 'ok' : r.state;
}
function renderAll() {
  renderEngines(); renderSlab(); renderMeters(); alerts(); renderStatus();
  if (!$('[data-view=tuning]').hidden) renderTuning();
  renderRunButtons();
}
function logLine(t) {
  const p = document.createElement('p'); p.className = 'new';
  const d = new Date(); const ts = [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join(':');
  p.textContent = `${ts}  ${t}`;
  const l = $('#runlog'); l.append(p); l.scrollTop = l.scrollHeight;
}

/* run state machine */
function startEngine(fromEl) {
  const e = eng();
  if (S.run.state === 'starting' || S.run.state === 'stopping') return;
  if (S.sel === 'polystrata') return bad(fromEl, 'PolyStrata 需要 20 GB 以上显存，本机无法启动');
  if (S.sel === 'basalt' && S.conv.state === 'running') return bad(fromEl, '转换完成前不能启动 Basalt 引擎');
  if (S.cache[S.sel] === 'stale') { goTuningStale(); return bad(fromEl, '缓存已过期，请先重建'); }
  if (S.cache[S.sel] === 'rebuilding') return bad(fromEl, '缓存正在重建，完成后再启动');
  if (est().total > 16) return bad(fromEl, `显存估算 ${gb(est().total)} GB 超出 16 GB，请降低上下文或预留`);
  const go = () => {
    S.run = { state: 'starting', engine: S.sel, pid: null, since: '' };
    renderAll(); logLine(`启动 ${e.name} · 端口 ${e.port}`);
    later(() => { S.run = { state: 'running', engine: S.sel, pid: 18000 + Math.floor(Math.random() * 900), since: '现在' }; renderAll(); logLine('就绪 · /v1/models 返回 200'); flash($('#status-pill')); toast(`${e.name} 已启动`); }, 1400);
  };
  if (S.run.engine && S.run.engine !== S.sel && S.run.state !== 'stopped') {
    toast('单实例驻留：先停止当前实例', 'info');
    S.run.state = 'stopping'; renderAll();
    later(() => { S.run = { state: 'stopped', engine: null, pid: null }; go(); }, 900);
  } else go();
}
function stopEngine() {
  if (!S.run.engine || S.run.state === 'stopping') return;
  const name = E(S.run.engine).name;
  S.run.state = 'stopping'; renderAll(); logLine(`停止 ${name}`);
  later(() => { S.run = { state: 'stopped', engine: null, pid: null }; renderAll(); toast(`${name} 已停止`, 'stop'); }, 1000);
}
function restartEngine() {
  if (!running()) return bad($('#btn-restart'), '没有运行中的实例可重启');
  const id = S.run.engine; S.sel = id; stopEngine(); later(() => startEngine(), 1200);
}
function toggleRun(el) { if (S.run.engine === S.sel && (S.run.state === 'running' || S.run.state === 'error')) { if (S.run.state === 'error') startEngine(el); else stopEngine(); } else startEngine(el); }

function testApi(el) {
  if (!running()) return bad(el, '没有运行中的实例，无法测试');
  const r = $('#test-result'); r.hidden = false;
  r.innerHTML = `<span class="hl-row">${ico('loader', true).replace('class="icon', 'class="icon spin')}发送中…</span>`;
  later(() => {
    r.innerHTML = `<span class="hl-row t-ink"><span class="draw">${ico('success', true)}</span><b>200 OK</b></span><span>回复：“你好，我是 Qwen4，本地运行。”</span><span>tokens 12 → 11 · 412 ms · ${E(S.run.engine).name}</span>`;
    const row = `<tr><td>${new Date().toTimeString().slice(0, 8)}</td><td>POST</td><td>/v1/chat/completions</td><td>200</td><td>412 ms</td></tr>`;
    $('#accesslog').insertAdjacentHTML('afterbegin', row); $('#accesslog').lastElementChild.remove();
    logLine('POST /v1/chat/completions 200 412ms');
  }, 900);
}

/* ---------- prepare ---------- */
const STAGES = ['检查', '下载 · 复用', '转换', '启动'];
function renderStages() {
  const st = S.install.stage, host = $('#stages'), prev = host.dataset.st === undefined ? null : host.dataset.st.split(',');
  const states = STAGES.map((_, i) => (i < st ? 'done' : i === st ? (S.install.failed ? 'fail' : 'on') : 'todo'));
  const words = { done: '已完成', on: '进行中', fail: '失败', todo: '未开始' };
  host.innerHTML = STAGES.map((s, i) => {
    const k = states[i], enter = prev && prev[i] !== k ? ' enter' : '';
    const mark = k === 'done' ? `<span class="draw">${ico('check', true)}</span>` : k === 'on' ? '<i class="beat"></i>' : k === 'fail' ? '!' : i + 1;
    return `<div class="stage ${k}${enter}" role="listitem"${k === 'on' || k === 'fail' ? ' aria-current="step"' : ''} aria-label="${s}，${words[k]}"><span class="n">${mark}</span><span>${s}</span></div>`;
  }).join('');
  host.dataset.st = states.join(',');
}
function routeFam() { const r = $('#route').value; return r.startsWith('strata') ? 'strata' : r === 'polystrata' ? 'poly' : r; }
function renderBuild() {
  const b = ROUTE_BUILDS[routeFam()];
  $('#build').innerHTML = b.map((x) => `<option value="${x[0]}" ${x[2] ? 'disabled' : ''}>${x[1]}</option>`).join('');
  const dis = b.find((x) => x[2]);
  $('#build-hint').textContent = dis ? `${dis[1].split(' ')[0]}：${dis[2]}` : '';
  $('#basalt-panel').hidden = $('#route').value !== 'basalt';
  renderPlan();
}
function renderPlan() {
  const rt = $('#route').value, acq = $$('input[name=acq]').find((x) => x.checked).value;
  const dl = acq === 'download' ? '22.03 GB' : '902.8 MB';
  const conv = rt === 'basalt' ? '34.35 GiB' : rt.startsWith('strata') ? '12.4 GB' : '—';
  $('#plan-build').textContent = `${E(rt).name} · 构建 ${$('#build').value}${rt === 'basalt' ? ' · 固定实验构建' : ' · 推荐'}`;
  $('#plan-badge').textContent = rt === 'basalt' ? '实验' : '推荐';
  $('#plan-badge').className = `badge ${rt === 'basalt' ? 'lavender' : 'sage'}`;
  $('#plan-metrics').innerHTML = [['预计下载', dl], ['转换缓存', conv], ['空间预算', rt === 'basalt' ? '≈ 36 GiB' : '≈ 14 GB'], ['目标盘可用', '612 GB（D:）']].map(([k, v]) => `<div class="stat"><span class="t-meta">${k}</span><b>${v}</b></div>`).join('');
  $('#plan-notice span').textContent = rt === 'basalt' ? '转换约 21 分钟，期间不能启动 Basalt；其他引擎可以照常使用' : '已有 SHA-256 一致的分片会直接复用，不再下载';
  const rows = [['qwen4-35b-a3b-00001-of-00003.gguf', 8.34, acq === 'download' ? 'dl' : 're'], ['qwen4-35b-a3b-00002-of-00003.gguf', 11.52, 're'], ['qwen4-35b-a3b-00003-of-00003.gguf', 2.17, acq === 'download' ? 'dl' : 're'], ['mmproj-BF16.gguf', 0.9, 'dl']];
  $('#plan-assets').innerHTML = rows.map(([n, g, k]) => `<li>${ico(k === 'dl' ? 'download' : 'link', true)}<span class="grow"><span class="t-item" style="font:var(--type-meta);color:var(--color-ink);font-weight:600">${n}</span><span class="sha">${k === 'dl' ? `https://hf-mirror.com/…/${n.slice(0, 14)}… · sha256 ${['b7e4…09c8', '9d21…c4f7', '27aa…e013', '41ce…8b60'][rows.findIndex((r) => r[0] === n)]}` : '已有 · SHA-256 一致'}</span></span><span class="chip">${k === 'dl' ? '下载' : '复用'} · ${g < 1 ? '902.8 MB' : g.toFixed(2) + ' GB'}</span></li>`).join('');
}
function detectBasalt(el) {
  const btn = $('#detect-btn'); const ul = $('#bdetect');
  btn.disabled = true; btn.innerHTML = `${ico('loader', true).replace('class="icon', 'class="icon spin')}检测中…`;
  $('#bstate').textContent = '正在检测实验构建…';
  later(() => {
    const items = [[1, 'basalt.exe 存在', 'v0.6.2'], [1, '构建指纹匹配', 'PR #1258 head 5772b8e8'], [1, 'CUDA 内核含 sm_120', ''], [0, 'basalt-convert.exe 缺失', '请把转换器放进同一目录，或重新选择构建目录']];
    ul.innerHTML = items.map(([ok, t, h]) => `<li>${ico(ok ? 'success' : 'error', true)}<span class="grow"><span class="t-ink">${t}</span>${h ? `<span class="t-meta">${h}</span>` : ''}</span></li>`).join('');
    $('#bstate').textContent = '3 项通过，1 项需要处理';
    btn.disabled = false; btn.innerHTML = `${ico('verify', true)}重新检测`;
    bad($('#basalt-panel'));
  }, 900);
}
function install(el) {
  if (S.install.busy) return;
  const rt = $('#route').value, src = $$('input[name=src]').find((x) => x.checked).value;
  const bt = $('#build'); if (bt.selectedOptions[0]?.disabled) return bad(bt, '所选构建不可用，请换一个');
  if (rt === 'basalt' && !$('#bdetect').children.length) { bad($('#basalt-panel'), '先检测 Basalt 实验构建'); return; }
  S.install = { stage: 0, failed: false, busy: true }; renderStages();
  const btn = $('#btn-install'); btn.disabled = true; btn.innerHTML = `${ico('loader', true).replace('class="icon', 'class="icon spin')}<span>准备中…</span>`;
  const msg = (t) => { $('#install-status').textContent = t; };
  msg('检查磁盘空间与已有资产…');
  const step = (n, t, ms) => later(() => { S.install.stage = n; renderStages(); msg(t); }, ms);
  step(1, src === 'official' ? '正在连接 huggingface.co…' : `正在复用已有分片，下载 mmproj（${src === 'mirror' ? 'hf-mirror.com' : '自动 · 国内镜像'}）…`, 900);
  if (src === 'official') {
    later(() => {
      S.install.failed = true; S.install.busy = false; renderStages(); msg('下载失败：huggingface.co 连接超时。已保留 312.4 MB 断点，可切换来源后继续');
      btn.disabled = false; btn.innerHTML = `${ico('resume', true)}<span>按当前来源继续</span>`; bad($('#install-status').parentElement); flash($('#install-status'));
      S.jobs.failed = true; renderJobs(); renderStatus(); toast('下载失败，可切换镜像后继续', 'error');
    }, 2300); return;
  }
  step(2, rt === 'basalt' ? '转换 .basalt 包（约 21 分钟，演示中已加速）…' : '校验并解包…', 1900);
  step(3, `登记配置并启动 ${E(rt).name}…`, 2900);
  later(() => {
    S.install = { stage: 4, failed: false, busy: false }; renderStages();
    msg('完成：配置已登记，可在“工作台”启动或测试');
    btn.disabled = false; btn.innerHTML = `${ico('success', true)}<span>已完成 · 再次安装并运行</span>`; btn.classList.add('done');
    toast('准备完成'); if ($('#runafter').checked) { S.sel = rt; renderAll(); later(() => startEngine(), 400); }
  }, 3800);
}

/* jobs */
function renderJobs() {
  const dl = S.dl, cv = S.conv;
  const pctD = dl.mb / dl.total;
  const cards = [];
  cards.push(`<article class="card job" data-job="dl"><header><h2 class="t-card">下载 mmproj</h2><span class="chip"><span class="dot" data-s="${dl.state === 'running' ? 'busy' : dl.state === 'done' ? 'ok' : 'stopped'}"></span>${{ running: '下载中', paused: '已暂停', done: '已完成' }[dl.state]}</span></header>
    <div class="steps">${['检查', '下载 · 复用', '校验 · 解包', '登记', '启动'].map((s, i) => `<span class="step ${i < 1 ? 'done' : i === 1 ? (dl.state === 'done' ? 'done' : 'on') : dl.state === 'done' && i < 3 ? 'done' : ''}">${s}</span>`).join('')}</div>
    <div class="bar ${dl.state === 'paused' ? 'paused' : ''}" style="--p:${pctD}" role="progressbar" aria-valuenow="${Math.round(pctD * 100)}" aria-valuemin="0" aria-valuemax="100" aria-label="下载进度"><i></i></div>
    <p class="t-meta tabular">${dl.mb.toFixed(1)} / ${dl.total} MB · ${dl.state === 'running' ? dl.speed.toFixed(1) + ' MB/s' : dl.state === 'paused' ? '已暂停，断点已保留' : '完成'} · ${dl.mirror} · 从 312.4 MB 处续传</p>
    <div class="chips">${dl.state === 'paused' ? `<button class="btn btn-primary sm" data-action="dl-toggle">${ico('resume', true)}继续</button>` : dl.state === 'running' ? `<button class="btn btn-pebble sm" data-action="dl-toggle">${ico('pause', true)}暂停</button>` : ''}
      ${dl.state !== 'done' ? `<button class="btn btn-outline sm" data-action="mirror">${ico('mirror-switch', true)}切换镜像</button><button class="btn btn-ghost sm" data-action="dl-cancel">取消（保留缓存与断点）</button>` : `<span class="chip ink">${ico('check', true)}已登记</span>`}</div></article>`);
  cards.push(`<article class="card job"><header><h2 class="t-card">Basalt 转换</h2><span class="badge ${cv.state === 'running' ? 'ink' : cv.state === 'cancelled' ? 'sand' : 'sage'}">${cv.state === 'running' ? 'RUNNING' : cv.state === 'cancelled' ? 'CANCELLED' : 'DONE'}</span></header>
    <div class="steps">${['预检', '校验源分片', '转换 · 复用', '校验产物', '登记', '启动'].map((s, i) => `<span class="step ${i < 2 ? 'done' : i === 2 ? (cv.state === 'done' ? 'done' : 'on') : cv.state === 'done' ? 'done' : ''}">${s}</span>`).join('')}</div>
    <div class="bar" style="--p:${cv.pct / 100}" role="progressbar" aria-valuenow="${Math.round(cv.pct)}" aria-valuemin="0" aria-valuemax="100" aria-label="转换进度"><i></i></div>
    <p class="t-meta tabular">${cv.done.toFixed(2)} / ${cv.total} GiB · ${Math.round(cv.pct)}% · ${cv.state === 'running' ? '约 21 分钟' : cv.state === 'cancelled' ? '已取消，缓存保留' : '完成'} · → D:\\Plinth\\cache\\basalt</p>
    <div class="chips">${cv.state === 'running' ? `<button class="btn btn-ghost sm" data-action="conv-cancel">取消（保留缓存与断点）</button>` : cv.state === 'cancelled' ? `<button class="btn btn-primary sm" data-action="conv-resume">${ico('resume', true)}继续转换</button>` : `<span class="chip ink">${ico('check', true)}已登记</span>`}</div></article>`);
  if (S.jobs.failed) cards.push(`<article class="card job" id="job-failed"><header><h2 class="t-card">下载 tokenizer</h2><span class="badge rose">FAILED</span></header>
    <div class="notice">${ico('error', true)}<span>连接被重置（hf-mirror.com）。已下载的 312.4 MB 已保留</span></div>
    <p class="t-meta">phase：下载 · 复用 · 文件 tokenizer.model · https://hf-mirror.com/…/tokenizer.model</p>
    <div class="chips"><button class="btn btn-primary sm" data-action="job-retry">${ico('resume', true)}按当前来源继续</button><button class="btn btn-outline sm" data-action="mirror-fail">${ico('mirror-switch', true)}换官方来源重试</button></div></article>`);
  if (S.jobs.done) cards.push(`<article class="card job"><header><h2 class="t-card">Strata q4-lite</h2><span class="chip ink">${ico('check', true)}已登记</span></header>
    <div class="steps">${['检查', '下载 · 复用', '校验 · 解包', '登记', '启动'].map((s) => `<span class="step done">${s}</span>`).join('')}</div>
    <p class="t-meta">已登记配置 · <a href="#/assets" class="t-ink" style="text-decoration:underline">http://127.0.0.1:18082/v1/models</a></p>
    <details><summary class="t-meta" style="cursor:pointer">事件（5）</summary><div class="log" style="margin-top:var(--space-8)"><p>16:01:12 检查完成</p><p>16:01:14 复用 Shard 2（节省 11.52 GB）</p><p>16:01:50 解包完成</p><p>16:01:51 登记配置</p><p>16:02:03 启动</p></div></details>
    <div class="chips"><button class="btn btn-pebble sm" data-action="job-test">${ico('send', true)}测试短文本 API</button><button class="btn btn-outline sm" data-action="job-stop">${ico('stop', true)}停止此实例</button><button class="btn btn-outline sm" data-action="job-start">${ico('start', true)}启动此实例</button></div></article>`);
  const old = $('#jobs'); const open = $$('details[open]', old).length;
  old.innerHTML = cards.join('');
  renderHist();
}
function renderHist() {
  $('#dl-hist').innerHTML = [
    ['dl-0412', S.dl.state === 'done' ? '已完成' : S.dl.state === 'paused' ? '已暂停' : '下载中', 'mmproj-BF16.gguf', `${S.dl.mb.toFixed(1)} / ${S.dl.total} MB`, '', S.dl.state !== 'done'],
    ['dl-0409', '失败', 'tokenizer.model', '312.4 MB', '连接被重置', false],
    ['dl-0407', '已完成', 'shard 3', '2.17 GB', '', false],
  ].map(([id, s, f, r, e, c]) => `<li><span class="grow"><span class="t-ink"><b>${id}</b> · ${s}</span><span class="t-meta">${f} · 已接收 ${r}${e ? ' · ' + e : ''}</span></span>${c ? `<button class="btn btn-outline sm" data-action="dl-cancel">取消下载</button>` : ''}</li>`).join('');
}
function tick() {
  if (STILL) return;
  let ch = false;
  if (S.dl.state === 'running') { S.dl.mb = Math.min(S.dl.total, S.dl.mb + S.dl.speed); ch = true; if (S.dl.mb >= S.dl.total) { S.dl.state = 'done'; toast('mmproj-BF16.gguf 下载完成并校验'); const f = FILES.find((x) => x.n.startsWith('mmproj')); f.st = 'verified'; renderFiles(); } }
  if (S.conv.state === 'running') { S.conv.pct = Math.min(100, S.conv.pct + 0.4); S.conv.done = S.conv.total * S.conv.pct / 100; ch = true; if (S.conv.pct >= 100) { S.conv.state = 'done'; toast('Basalt 转换完成'); renderAll(); } }
  if (S.cache['strata-gguf'] === 'rebuilding') { S.rebuild = Math.min(100, S.rebuild + 4); if (S.rebuild >= 100) { S.cache['strata-gguf'] = 'fresh'; renderAll(); toast('缓存重建完成'); } else renderRebuild(); }
  if (ch) { updateProgress(); }
}
function updateProgress() {
  const cards = $$('#jobs .job'); if (!cards.length) return;
  const set = (card, p, txt) => { if (!card) return; card.querySelector('.bar').style.setProperty('--p', p); card.querySelector('.bar').setAttribute('aria-valuenow', Math.round(p * 100)); if (txt) card.querySelector('p.t-meta').textContent = txt; };
  const d = S.dl, c = S.conv;
  set(cards[0], d.mb / d.total, `${d.mb.toFixed(1)} / ${d.total} MB · ${d.state === 'running' ? d.speed.toFixed(1) + ' MB/s' : '完成'} · ${d.mirror} · 从 312.4 MB 处续传`);
  set(cards[1], c.pct / 100, `${c.done.toFixed(2)} / ${c.total} GiB · ${Math.round(c.pct)}% · 约 21 分钟 · → D:\\Plinth\\cache\\basalt`);
  if (d.state === 'done') renderJobs();
  if (c.state === 'running') $$('#engine-list .state')[3] && (renderEngines());
  renderHist(); alerts();
}

/* ---------- tuning ---------- */
function pv() { return S.pv[S.sel] || (S.pv[S.sel] = Object.fromEntries(PARAMS[eng().fam].map((p) => [p.k, p.def]))); }
function renderTabs() {
  $('#engine-tabs').innerHTML = ENGINES.map((e) => `<button class="tab" role="tab" aria-selected="${e.id === S.sel}" data-action="tab" data-eng="${e.id}">${ico(e.icon, true)}${esc(e.name)}</button>`).join('');
}
function renderStale() {
  const el = $('#stale-panel'); const c = S.cache[S.sel]; const e = eng(); el.classList.toggle('alert', c === 'stale' && e.fam !== 'llama');
  if (e.fam === 'llama') { el.innerHTML = `<div class="hl-row">${ico('info')}<div><h2 class="t-card" id="h-stale">无派生缓存</h2><p class="t-meta">llama.cpp 直接读取 GGUF，不需要缓存，也不会过期</p></div></div>`; return; }
  if (c === 'stale') {
    el.innerHTML = `<div class="head-row"><div class="hl-row">${ico('stale-cache')}<h2 class="t-card" id="h-stale">源权重已变更，缓存需重建</h2></div><span class="badge sand">缓存过期</span></div>
      <p class="t-meta">缓存指纹 = hash(源文件 SHA-256, 引擎, 引擎版本, 准备参数)。Shard 1 的 SHA-256 变了：<code>3f9c…a1d2</code> → <code>b7e4…09c8</code></p>
      <p class="t-meta">受影响：<code>trunk40.gguf</code>、<code>packs/qwen4-35b-a3b-ud-q4_k_xl/</code>。预计重建 14 分钟；重建完成前${S.run.engine === S.sel ? '当前实例继续使用旧缓存，重启前必须重建' : '无法启动'}</p>
      <div class="chips"><button class="btn btn-primary sm" data-action="rebuild">${ico('restart', true)}重建缓存</button><button class="btn btn-ghost sm" data-action="goto" data-to="assets">查看文件校验</button></div>`;
  } else if (c === 'rebuilding') {
    el.innerHTML = `<div class="head-row"><div class="hl-row">${ico('cache')}<h2 class="t-card" id="h-stale">正在重建缓存</h2></div><span class="badge ink">REBUILDING</span></div>
      <div class="bar" style="--p:${S.rebuild / 100}" role="progressbar" aria-valuenow="${Math.round(S.rebuild)}" aria-valuemin="0" aria-valuemax="100" aria-label="重建进度" id="rb-bar"><i></i></div>
      <p class="t-meta tabular" id="rb-txt">${Math.round(S.rebuild)}% · 约 ${Math.max(1, Math.round(14 * (1 - S.rebuild / 100)))} 分钟 · 完成前无法启动（演示已加速）</p>
      <div class="chips"><button class="btn btn-ghost sm" data-action="rebuild-cancel">取消（保留已转换部分）</button></div>`;
  } else {
    el.innerHTML = `<div class="head-row"><div class="hl-row"><span class="draw">${ico('success')}</span><div><h2 class="t-card" id="h-stale">缓存与源权重一致</h2><p class="t-meta">指纹 hash(b7e4…09c8, ${e.fam}, 0.9.4, q4-lite) = 51ab…77e0</p></div></div><span class="badge sage">FRESH</span></div>`;
  }
}
function renderRebuild() { const b = $('#rb-bar'); if (!b) return renderStale(); b.style.setProperty('--p', S.rebuild / 100); b.setAttribute('aria-valuenow', Math.round(S.rebuild)); $('#rb-txt').textContent = `${Math.round(S.rebuild)}% · 约 ${Math.max(1, Math.round(14 * (1 - S.rebuild / 100)))} 分钟 · 完成前无法启动（演示已加速）`; alerts(); renderEngines(); }
function ctl(p, v) {
  const id = `p-${p.k}`;
  if (p.kind === 'enum') return `<select class="input" id="${id}" data-p="${p.k}" data-cfg>${p.opts.map((o) => `<option value="${o[0]}" ${o[2]?.blocked ? 'disabled' : ''} ${String(v) === o[0] ? 'selected' : ''}>${o[1]}${o[2]?.blocked ? '' : ''}</option>`).join('')}</select>`;
  if (p.kind === 'bool') return `<label class="switch"><input type="checkbox" id="${id}" data-p="${p.k}" data-cfg ${v ? 'checked' : ''}><span class="track"></span><span>${v ? '开' : '关'}</span></label>`;
  if (p.kind === 'path') return `<div class="input-row"><input class="input mono" id="${id}" data-p="${p.k}" data-cfg value="${esc(v)}"><button class="btn btn-outline sm" data-action="pick" data-pick="${id}" data-cfg aria-label="选择${p.label}">${ico('folder', true)}选择</button></div>`;
  return `<input class="input mono" type="number" id="${id}" data-p="${p.k}" data-cfg min="${p.min}" max="${p.max}" value="${v}">`;
}
function renderParams() {
  const list = PARAMS[eng().fam]; const v = pv();
  $('#params-common').innerHTML = list.map((p) => {
    const cur = v[p.k]; const differs = String(cur) !== String(p.rec);
    const blockedOpt = p.opts?.find((o) => o[2]?.blocked); const unv = p.opts?.find((o) => o[2]?.unv);
    return `<div class="param" data-k="${p.k}"><div class="lbl"><label for="p-${p.k}">${p.label}${p.unit ? `<span class="t-meta"> · ${p.unit}</span>` : ''}</label>${differs ? `<button class="rec" data-action="use-rec" data-k="${p.k}" data-cfg title="应用推荐值">${ico('check', true)}推荐 ${esc(String(p.kind === 'bool' ? (p.rec ? '开' : '关') : p.opts ? p.opts.find((o) => o[0] === String(p.rec))?.[1] ?? p.rec : p.rec))}</button>` : `<span class="chip">${ico('check', true)}已是推荐</span>`}</div>
      ${ctl(p, cur)}
      <p class="why"><code>${p.flag}</code> · 默认 ${p.kind === 'bool' ? (p.def ? '开' : '关') : p.opts ? p.opts.find((o) => o[0] === String(p.def))?.[1] : p.def} · ${p.desc}</p>
      <p class="why">${p.ev}${unv ? ` “${unv[1].split(' ')[0]}”未验收，不可选` : ''}${blockedOpt ? ` “${blockedOpt[1]}”${blockedOpt[2].blocked}` : ''}</p></div>`;
  }).join('');
  $$('#params-common select option').forEach((o) => { const p = list.find((x) => x.k === o.closest('select').dataset.p); const m = p.opts.find((x) => x[0] === o.value); if (m?.[2]?.unv) o.disabled = true; });
}
function renderAdv() {
  const q2 = ($('#adv-search').value || '').toLowerCase();
  const used = new Set(S.adv.map((a) => a.k));
  const opts = ADV_POOL.filter((a) => !used.has(a[0]) && (a[0] + a[1] + a[2]).toLowerCase().includes(q2));
  $('#adv-pick').innerHTML = opts.length ? opts.map((a) => `<option value="${a[0]}">${a[1]}</option>`).join('') : '<option value="">没有匹配的参数</option>';
  const cur = ADV_POOL.find((a) => a[0] === $('#adv-pick').value);
  $('#adv-desc').textContent = cur ? `${cur[1]}：${cur[2]}（默认 ${cur[3]}）` : '';
  $('#adv-list').innerHTML = S.adv.length ? S.adv.map((a, i) => { const m = ADV_POOL.find((x) => x[0] === a.k); return `<li><span class="grow"><code class="t-ink">${m[1]}</code><span class="t-meta">${m[2]}</span></span><input class="input mono" style="width:112px" value="${esc(a.v)}" data-adv="${i}" data-cfg aria-label="${m[1]} 的值"><button class="icon-btn" data-action="adv-del" data-i="${i}" data-cfg aria-label="移除 ${m[1]}">${ico('close', true)}</button></li>`; }).join('') : '<li class="t-meta">还没有添加高级参数</li>';
}
function argv() {
  const e = eng(), v = pv(); const L = [];
  const env = S.adv.filter((a) => a.k.startsWith('env:'));
  env.forEach((a) => L.push(`$env:${a.k.slice(4)} = "${a.v}"`));
  const args = [['--model', `"${$('#f-mdir').value}"`], ['--port', $('#f-port').value], ['--ctx', $('#f-ctx').value]];
  if (e.fam === 'llama') args.push(['--n-gpu-layers', $('#f-ngl').value]);
  PARAMS[e.fam].forEach((p) => { const val = v[p.k]; if (String(val) === String(p.def)) return; if (p.kind === 'bool') { if (val) args.push([p.flag]); } else args.push([p.flag, p.kind === 'path' ? `"${val}"` : val]); });
  S.adv.filter((a) => !a.k.startsWith('env:')).forEach((a) => { const m = ADV_POOL.find((x) => x[0] === a.k); args.push([m[1], a.v]); });
  const lines = [`& "${$('#f-exe').value}"`, ...args.map((a) => '  ' + a.join(' '))];
  const text = (L.length ? L.join('\n') + '\n' : '') + lines.join(' `\n');
  return { text, json: JSON.stringify({ exe: $('#f-exe').value, args: args.flat().map(String), env: Object.fromEntries(env.map((a) => [a.k.slice(4), a.v])) }, null, 1) };
}
function snapshot() { return JSON.stringify([S.sel, $$('[data-cfg]').filter((x) => x.matches('input,select,textarea') && !x.matches('#adv-search,#adv-pick')).map((x) => x.type === 'checkbox' ? x.checked : x.value), S.pv, S.adv]); }
function renderPreview() {
  const a = argv();
  $('#argv').innerHTML = esc(a.text).replace(/^(\$env:.*)$/gm, '<span class="c">$1</span>');
  $('#argv-json').textContent = a.json;
  const n = S.saved ? diffCount() : 0;
  $('#argv-note').textContent = `命令只做预览，不会改 PATH。与已保存配置有 ${n} 处差异`;
  const e = est(); const pct = e.total / 16;
  $('#est-meter').innerHTML = `<i class="c1" style="--w:${e.w}"></i><i class="c2" style="--w:${e.k}"></i><i class="c3" style="--w:${e.r}"></i><i class="c0" style="--w:${Math.max(0, 16 - e.total)}"></i>`;
  $('#est-text').textContent = `权重 ${gb(e.w)} + KV ${gb(e.k)} + 预留 ${gb(e.r)} = ${gb(e.total)} GB`;
  const chip = $('#est-chip'); const lvl = pct > 1 ? ['超出', 'error'] : pct > 0.9 ? ['紧张', 'warning'] : ['安全', 'success'];
  if (chip.dataset.l !== lvl[0]) { chip.dataset.l = lvl[0]; chip.innerHTML = `${ico(lvl[1], true)}${lvl[0]}`; if (lvl[0] !== '安全') flash(chip); }
  setDirty(S.saved !== null && snapshot() !== S.saved);
}
function diffCount() { const a = JSON.parse(S.saved), b = JSON.parse(snapshot()); let n = 0; a[1].forEach((x, i) => { if (x !== b[1][i]) n++; }); const pa = a[2][S.sel] || {}, pb = b[2][S.sel] || {}; Object.keys(pb).forEach((k) => { if (pa[k] !== pb[k]) n++; }); n += Math.abs(a[3].length - b[3].length); return n; }
function setDirty(d) {
  const prev = S.dirty; S.dirty = d;
  const c = $('#param-state');
  if (d) c.innerHTML = `${ico('warning', true)}未保存`; else c.innerHTML = `${ico('save', true)}已保存`;
  if (prev !== d) flash(c);
}
function renderRunButtons() {
  const lk = locked();
  $$('[data-cfg]').forEach((x) => { x.disabled = lk; });
  $('#run-line').innerHTML = lk ? `${ico('lock', true)}字段已锁定` : `${ico('check', true)}可编辑`;
  const lb = $('#lock-banner'); const was = !lb.hidden; lb.hidden = !lk; if (lk && !was) flash(lb);
  $('#run-note').textContent = lk ? '字段已锁定' : '';
  $('#cfg-runtime').textContent = S.run.engine === S.sel ? `${{ running: '运行中', starting: '启动中', stopping: '停止中', error: '出错' }[S.run.state]} · v0.9.4 · PID ${S.run.pid ?? '—'} · 端口 ${eng().port}` : `未运行 · 端口 ${eng().port}`;
  const rs = S.run.engine === S.sel ? S.run.state : 'stopped';
  const start = $('#btn-start'), stop = $('#btn-stop'), rst = $('#btn-restart');
  if (start) { start.disabled = rs !== 'stopped'; stop.disabled = rs === 'stopped' || rs === 'stopping'; rst.disabled = rs !== 'running'; }
  const prep = $('#btn-prepare-cache span'); if (prep) prep.textContent = { strata: '准备原生 pack 缓存', poly: '准备 tokenizer 缓存', basalt: '转换并校验 Basalt pack', llama: '准备 GGUF 项目缓存' }[eng().fam] + (eng().id === 'strata-gguf' ? '（GGUF 派生）' : '');
  const n = $('#cfg-notice'); if (S.run.state === 'error' && S.run.engine === S.sel) { n.hidden = false; n.querySelector('span').textContent = '上次启动失败：显存不足（估算 17.4 GB）。降低上下文或增大预留后重试'; } else n.hidden = true;
}
function renderTuning() {
  renderTabs(); renderStale();
  const e = eng();
  $$('[data-for]').forEach((el) => { el.hidden = !el.dataset.for.split(' ').includes(e.id); });
  $('#f-exe').value = e.exe; $('#f-port').value = e.port;
  $('#f-tier').value = e.fam === 'llama' ? 'q8_0' : 'q4-lite';
  renderParams(); renderAdv(); renderPreview(); renderRunButtons();
  if (S.saved === null) { S.saved = snapshot(); renderPreview(); }
}
function goTuningStale() { S.sel = 'strata-gguf'; location.hash = '#/tuning'; renderAll(); later(() => { const p = $('#stale-panel'); bad(p); }, 200); }

/* ---------- assets / logs ---------- */
function renderFiles() {
  $('#files').innerHTML = FILES.map((f) => { const [ic, lb] = ST[f.st]; return `<li>${ico(ic)}<span class="grow"><span class="t-item" style="overflow-wrap:anywhere">${f.n}</span><span class="t-meta">${f.role} · ${f.size}${f.note ? ' · ' + f.note : ''}</span><span class="sha">${f.sha ? 'SHA-256 ' + f.sha : '未公布；只检查尺寸'}</span></span><span class="chip ${f.st === 'verified' ? '' : 'line'}">${lb}</span><button class="btn btn-ghost sm" data-action="copy" data-copy="${esc(f.n)}" data-label="复制路径" aria-label="复制 ${f.n} 的路径">${ico('copy', true)}</button></li>`; }).join('');
  const bad2 = FILES.filter((f) => f.st !== 'verified' && f.st !== 'nohash');
  $('#diag-chip').innerHTML = bad2.length ? `${ico('warning', true)}${bad2.length} 项需要处理` : `${ico('success', true)}校验通过`;
  $('#diag-body').innerHTML = bad2.length ? `<ul class="items">${bad2.map((f) => `<li>${ico(ST[f.st][0], true)}<span class="grow"><span class="t-ink">${f.n} · ${ST[f.st][1]}</span><span class="t-meta">${f.st === 'missing' ? '可选文件，不影响文本模式。可以下载缺失文件' : f.note}</span></span></li>`).join('')}</ul>` : `<div class="notice">${ico('success', true)}<span>全部文件校验通过</span></div>`;
  const cs = S.cache['strata-gguf'];
  $('#cache-badge').textContent = cs === 'stale' ? '缓存过期' : cs === 'rebuilding' ? '重建中' : '就绪'; $('#cache-badge').className = `badge ${cs === 'fresh' ? 'sage' : cs === 'rebuilding' ? 'ink' : 'sand'}`;
  $('#cache-key').textContent = cs === 'fresh' ? 'hash(b7e4…09c8, strata, 0.9.4, q4-lite) = 51ab…77e0' : 'hash(3f9c…a1d2, strata, 0.9.4, q4-lite) = 51ab…77e0（已过期）';
}
function initLogs() {
  const lines = ['16:02:03  strata  加载 pack qwen4-35b-a3b-ud-q4_k_xl', '16:02:05  strata  Shard 2 复用 · mmap 11.52 GB', '16:02:09  cuda    sm_120 · RTX 5070 Ti · 16 GB', '16:02:11  server  监听 127.0.0.1:18082', '16:02:12  server  /v1/models 200'];
  $('#runlog').innerHTML = lines.map((l) => `<p>${l}</p>`).join('');
  $('#spec').textContent = JSON.stringify({ engine: 'strata-native', port: 18082, ctx: 32768, model: 'D:\\AI 模型\\SC117\\Qwen4-35B-A3B-abliterated' }, null, 1);
  const rows = [['16:11:40', 'GET', '/v1/models', 200, '4 ms'], ['16:10:52', 'POST', '/v1/chat/completions', 200, '388 ms'], ['16:09:07', 'POST', '/v1/chat/completions', 200, '402 ms'], ['16:08:31', 'GET', '/v1/models', 200, '3 ms'], ['16:06:15', 'POST', '/v1/chat/completions', 499, '—'], ['16:05:02', 'POST', '/v1/chat/completions', 200, '431 ms'], ['16:03:44', 'GET', '/v1/models', 200, '4 ms'], ['16:02:12', 'GET', '/v1/models', 200, '4 ms']];
  $('#accesslog').innerHTML = rows.map((r) => `<tr>${r.map((c) => `<td>${c}</td>`).join('')}</tr>`).join('');
  $('#roots').innerHTML = [['程序资源（只读）', 'D:\\Plinth\\app\\resources', 'components'], ['运行时组件', 'D:\\Plinth\\components', 'components'], ['用户数据', 'C:\\Users\\me\\AppData\\Roaming\\Plinth', 'data'], ['派生缓存', 'D:\\Plinth\\cache\\derived', 'derived'], ['运行记录', 'D:\\Plinth\\runs', 'runs']].map(([n, p, f]) => `<li><span class="grow"><span class="t-ink">${n}</span><span class="sha">${p}</span></span><button class="btn btn-outline sm" data-action="open-folder" data-folder="${f}" aria-label="打开 ${n}">${ico('folder', true)}打开</button></li>`).join('');
}

/* ---------- actions ---------- */
async function copyText(text) { try { await navigator.clipboard.writeText(text); } catch { const t = document.createElement('textarea'); t.value = text; document.body.append(t); t.select(); try { document.execCommand('copy'); } catch {} t.remove(); } }
function openDlg(id) { const d = $(id); if (!d.open) d.showModal(); }
const PICKS = { bdir: 'D:\\Plinth\\components\\basalt\\v0.6.2', appdir: 'D:\\Plinth', mdir: 'D:\\AI 模型\\SC117\\Qwen4-35B-A3B-abliterated', 'f-mdir': 'D:\\AI 模型\\SC117\\Qwen4-35B-A3B-abliterated', 'f-exe': 'D:\\Plinth\\components\\strata\\strata.exe', 'f-srv': 'D:\\Plinth\\components\\strata\\server.py' };
const ACTIONS = {
  theme() { setTheme(THEMES[(THEMES.indexOf(S.theme) + 1) % 3]); },
  'refresh-all'(el) { const i = el.querySelector('svg'); i.classList.add('spin'); later(() => { i.classList.remove('spin'); toast('状态已刷新', 'refresh'); }, 700); },
  'refresh-jobs'() { renderJobs(); toast('任务已刷新', 'refresh'); },
  'refresh-log'() { logLine('日志已刷新'); toast('日志已刷新', 'refresh'); },
  'open-folder'(el) { toast(`已在资源管理器中打开：${{ data: '数据目录', logs: '日志目录', models: '模型目录', components: '组件目录', derived: '派生缓存', runs: '运行记录' }[el.dataset.folder]}`, 'folder'); },
  copy(el) {
    const text = el.dataset.copy ?? $(`#${el.dataset.copyFrom}`).textContent;
    copyText(text);
    const label = el.dataset.label || '复制'; const span = el.querySelector('span');
    const html = el.innerHTML; el.classList.add('copied');
    if (span) span.textContent = '已复制'; el.querySelector('svg')?.replaceWith(Object.assign(document.createElement('span'), { innerHTML: ico('check', true) }).firstChild);
    toast('已复制到剪贴板');
    later(() => { el.classList.remove('copied'); el.innerHTML = html; }, 1600);
  },
  'toggle-run'(el) { toggleRun(el); },
  'test-api'(el) { testApi(el); },
  start(el) { startEngine(el); }, stop() { stopEngine(); }, restart() { restartEngine(); },
  'select-engine'(el) { S.sel = el.dataset.eng; lastSlab = ''; renderAll(); },
  tab(el) { S.sel = el.dataset.eng; lastSlab = ''; $('#adv-search').value = ''; S.saved = null; renderAll(); renderTuning(); },
  goto(el) { if (el.dataset.dlg) $(`#${el.dataset.dlg}`).close(); location.hash = `#/${el.dataset.to}`; },
  acc(el) { const open = el.getAttribute('aria-expanded') !== 'true'; el.setAttribute('aria-expanded', open); $(`#${el.getAttribute('aria-controls')}`).classList.toggle('open', open); },
  pick(el) { const t = $(`#${el.dataset.pick}`); t.value = PICKS[el.dataset.pick] || t.value; t.dispatchEvent(new Event('input', { bubbles: true })); toast('已选择路径（演示）', 'folder'); },
  'detect-basalt'(el) { detectBasalt(el); },
  'preview-plan'() { renderPlan(); flash($('#plan-badge')); $('#plan-assets').closest('.card').animate([{ opacity: 0.6 }, { opacity: 1 }], { duration: 200 }); toast('方案已更新'); },
  install(el) { install(el); },
  'dl-toggle'() { S.dl.state = S.dl.state === 'running' ? 'paused' : 'running'; renderJobs(); renderStatus(); toast(S.dl.state === 'paused' ? '已暂停，断点已保留' : '继续下载', S.dl.state === 'paused' ? 'pause' : 'resume'); },
  mirror(el) { S.dl.mirror = S.dl.mirror === 'hf-mirror.com' ? 'huggingface.co' : 'hf-mirror.com'; S.dl.speed = S.dl.mirror === 'hf-mirror.com' ? 3.1 : 1.2; renderJobs(); $$('[data-action=mirror] svg')[0]?.classList.add('spin'); later(() => $$('[data-action=mirror] svg')[0]?.classList.remove('spin'), 600); toast(`已切换到 ${S.dl.mirror}，从 312.4 MB 处续传`, 'mirror-switch'); },
  'dl-cancel'() { S.dl.state = 'paused'; renderJobs(); toast('已取消下载，缓存与断点已保留', 'info'); },
  'conv-cancel'() { S.conv.state = 'cancelled'; renderAll(); renderJobs(); toast('已取消转换，缓存与断点已保留', 'info'); },
  'conv-resume'() { S.conv.state = 'running'; renderAll(); renderJobs(); toast('继续转换', 'resume'); },
  'job-retry'() { S.jobs.failed = false; renderJobs(); renderStatus(); alerts(); toast('已按当前来源继续，tokenizer.model 下载完成'); const f = FILES.find((x) => x.n === 'tokenizer.model'); f.st = 'nohash'; renderFiles(); },
  'mirror-fail'(el) { bad(el, '官方来源在本机网络不可达，已保留断点'); },
  'job-test'(el) { if (!running()) return bad(el, '实例未运行，先启动'); toast('测试通过：200 OK · 412 ms'); },
  'job-start'(el) { S.sel = 'strata-native'; startEngine(el); }, 'job-stop'(el) { if (!running()) return bad(el, '实例未运行'); stopEngine(); },
  rebuild() { S.cache[S.sel === 'strata-gguf' ? 'strata-gguf' : S.sel] = 'rebuilding'; S.rebuild = 0; renderAll(); renderStale(); toast('开始重建缓存', 'restart'); },
  'rebuild-cancel'() { S.cache[S.sel] = 'stale'; renderAll(); renderStale(); toast('已取消重建，已转换部分保留', 'info'); },
  'prepare-cache'(el) { const e = eng(); if (e.fam === 'basalt') { S.conv.state = 'running'; renderAll(); renderJobs(); return toast('开始转换并校验 Basalt pack', 'convert'); } if (S.cache[S.sel] === 'stale') return ACTIONS.rebuild(); if (S.cache[S.sel] === 'rebuilding') return bad(el, '正在重建'); toast('缓存已是最新，无需准备'); },
  'apply-rec'() { const v = pv(); PARAMS[eng().fam].forEach((p) => { v[p.k] = p.rec; }); renderParams(); renderPreview(); renderRunButtons(); $$('#params-common .param').forEach((n) => { n.classList.add('pulse'); }); toast('已应用本机推荐'); },
  'reset-defaults'() { const v = pv(); PARAMS[eng().fam].forEach((p) => { v[p.k] = p.def; }); renderParams(); renderPreview(); renderRunButtons(); toast('已恢复引擎默认', 'reset'); },
  'reload-disk'() { if (S.dirty) openDlg('#dlg-discard'); else toast('磁盘配置与当前一致', 'refresh'); },
  'discard-ok'() { $('#dlg-discard').close(); S.pv[S.sel] = null; delete S.pv[S.sel]; S.adv = [{ k: 'rope-scaling', v: 'yarn' }, { k: 'rope-scale', v: '4' }, { k: 'spec-min-p', v: '0.5' }, { k: 'env:STRATA_IQ_MT_MIN', v: '1' }]; S.saved = null; renderTuning(); toast('已重新加载磁盘配置', 'refresh'); },
  'use-rec'(el) { const p = PARAMS[eng().fam].find((x) => x.k === el.dataset.k); pv()[p.k] = p.rec; renderParams(); renderPreview(); const n = $(`.param[data-k=${p.k}]`); flash(n); $(`#p-${p.k}`)?.focus(); },
  'adv-add'(el) { const k = $('#adv-pick').value; if (!k) return bad($('#adv-pick'), '没有可添加的参数'); S.adv.push({ k, v: ADV_POOL.find((a) => a[0] === k)[3] }); renderAdv(); renderPreview(); toast('已添加参数'); },
  'adv-del'(el) { S.adv.splice(+el.dataset.i, 1); renderAdv(); renderPreview(); },
  'save-cfg'(el) {
    let ok = true; try { JSON.parse($('#f-ovr').value); } catch { ok = false; }
    if (!ok) { $('#f-ovr').classList.add('bad'); $('#ovr-hint').textContent = '覆盖映射不是合法 JSON，请检查逗号与引号'; return bad($('#f-ovr'), '覆盖映射 JSON 无效，未保存'); }
    $('#f-ovr').classList.remove('bad'); $('#ovr-hint').textContent = '键为逻辑文件名，值为相对模型目录的路径';
    S.saved = snapshot(); renderPreview(); el.classList.add('done'); later(() => el.classList.remove('done'), 1600); toast('配置已保存');
  },
  validate(el) {
    const out = $('#validate-result'); out.innerHTML = `${ico('loader', true).replace('class="icon', 'class="icon spin')} 校验中…`;
    later(() => {
      if (S.cache[S.sel] === 'stale') { out.textContent = '失败：缓存过期，源权重 SHA-256 与缓存指纹不一致'; bad(out.closest('.card')); return; }
      out.innerHTML = `<span class="draw">${ico('success', true)}</span> 校验通过：3 个分片 SHA-256 匹配，与 ${eng().name} 兼容；mmproj 缺失（可选）`;
    }, 900);
  },
  missing() { openDlg('#dlg-missing'); },
  'dlg-missing-ok'() { $('#dlg-missing').close(); if (S.dl.state === 'paused') S.dl.state = 'running'; renderJobs(); toast('已开始下载 mmproj-BF16.gguf', 'download'); },
  'dlg-close'(el) { $(`#${el.dataset.dlg}`).close(); },
  'demo-down'() { openDlg('#dlg-down'); },
};

document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-action]'); if (!el || el.disabled) return;
  if (el.getAttribute('aria-disabled') === 'true' && el.id === 'slab-main') { return startEngine(el); }
  if (el.getAttribute('aria-disabled') === 'true') return bad(el, '实例未运行，无法测试');
  ACTIONS[el.dataset.action]?.(el);
});
document.addEventListener('input', (e) => {
  const t = e.target;
  if (t.id === 'adv-search') return renderAdv();
  if (t.dataset.adv !== undefined) { S.adv[+t.dataset.adv].v = t.value; return renderPreview(); }
  if (t.dataset.p) { const p = PARAMS[eng().fam].find((x) => x.k === t.dataset.p); pv()[p.k] = t.type === 'checkbox' ? t.checked : p.kind === 'number' ? +t.value : t.value; if (t.type === 'checkbox') t.parentElement.lastElementChild.textContent = t.checked ? '开' : '关'; if (t.tagName === 'SELECT' || t.type === 'checkbox') { renderParams(); $(`#p-${p.k}`)?.focus(); } return renderPreview(); }
  if (t.closest('#cfg-form')) { if (t.id === 'f-ctx') { const v = +t.value; t.classList.toggle('bad', v < 512 || v > 32768); } return renderPreview(); }
});
document.addEventListener('change', (e) => {
  const t = e.target;
  if (t.id === 'adv-pick') return renderAdv();
  if (t.id === 'route') { renderBuild(); S.install = { stage: -1, failed: false, busy: false }; renderStages(); }
  if (['build'].includes(t.id) || t.name === 'acq' || t.name === 'src') renderPlan();
  if (t.name === 'theme') setTheme(t.value);
  if (t.id === 'adv-pick') renderAdv();
});
document.addEventListener('keydown', (e) => {
  if (e.target.matches('#engine-list') || e.target.closest('#engine-list')) {
    const rows = $$('#engine-list .row'); const i = rows.indexOf(e.target.closest('.row'));
    if (['ArrowDown', 'ArrowRight'].includes(e.key) && i < rows.length - 1) { e.preventDefault(); rows[i + 1].focus(); }
    if (['ArrowUp', 'ArrowLeft'].includes(e.key) && i > 0) { e.preventDefault(); rows[i - 1].focus(); }
  }
});
window.addEventListener('beforeunload', (e) => { if (S.dirty) { e.preventDefault(); e.returnValue = ''; } });
window.addEventListener('hashchange', () => route(false));
$$('dialog').forEach((d) => d.addEventListener('click', (e) => { if (e.target === d) d.close(); }));

/* ---------- init ---------- */
renderBuild(); renderStages(); renderJobs(); renderFiles(); initLogs(); renderAll();
if (q.get('theme')) setTheme(q.get('theme'), true); else setTheme('system', true);
if (q.has('state')) { const s = q.get('state'); if (s === 'stopped') { S.run = { state: 'stopped', engine: null, pid: null }; } if (s === 'rebuilding') { S.cache['strata-gguf'] = 'rebuilding'; S.rebuild = 42; } if (s === 'gguf') { S.sel = 'strata-gguf'; S.run = { state: 'stopped', engine: null, pid: null }; } renderAll(); }
route(true);
setInterval(tick, 1000);

/* Badges: only all-Latin tags (READY, BETA, CAS) keep the tracked uppercase style.
   Han characters or digits get the .plain class (normal case, 0.3px tracking). */
function autoPlainBadges(rootEl = document.body) {
  const TAG = /^[A-Za-z .\-\/_]+$/;
  const mark = (b) => { const t = b.textContent.trim(); if (t) b.classList.toggle('plain', !TAG.test(t)); };
  const scan = (n) => {
    if (n.nodeType === 3) n = n.parentElement;
    if (!n || n.nodeType !== 1) return;
    const own = n.closest('.badge');
    if (own) mark(own);
    n.querySelectorAll?.('.badge').forEach(mark);
  };
  scan(rootEl);
  new MutationObserver((list) => {
    for (const m of list) { if (m.type === 'characterData') scan(m.target); else { scan(m.target); m.addedNodes.forEach(scan); } }
  }).observe(rootEl, { childList: true, characterData: true, subtree: true });
}

autoPlainBadges();
