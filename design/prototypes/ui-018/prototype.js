(() => {
  const titles = {
    workspace: '工作台',
    models: '模型',
    engines: '引擎',
    prepare: '准备并启动',
    downloads: '下载',
    params: '启动参数',
    chat: '对话',
    monitor: '监控',
    settings: '设置',
    help: '帮助'
  };
  const firstLevelRoutes = new Set(['workspace', 'models', 'engines', 'prepare', 'downloads', 'chat', 'monitor', 'settings', 'help']);
  const routeOrder = ['workspace', 'models', 'engines', 'prepare', 'downloads', 'params', 'chat', 'monitor', 'settings', 'help'];

  const paramContexts = {
    'qwen4-35b': {
      model: 'Qwen4-35B-A3B · UD Q4_K_XL',
      file: 'Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf',
      engine: 'PolyStrata',
      engineKey: 'polystrata',
      engineNote: '当前运行引擎 · catalog 示例非生产事实',
      profile: '双卡均衡 · 默认',
      json: '%APPDATA%\\Plinth\\params\\qwen4-35b-a3b.launch.json',
      running: true,
      restartText: '当前模型正在运行；这里保存的是下一次启动配置，不会热更新。保存后服务器卡会显示「需重启」。',
      devices: '0,1'
    },
    'heretic-27b': {
      model: 'Qwen3.8-27B Heretic Abliterated',
      file: 'Qwen3.8-27B-Heretic-Q4_K_M.gguf',
      engine: 'llama.cpp',
      engineKey: 'llama',
      engineNote: 'GGUF 直接运行 · llama.cpp 参数示例',
      profile: '长上下文 · 示例',
      json: '%APPDATA%\\Plinth\\params\\qwen38-27b-heretic.launch.json',
      running: false,
      restartText: '模型当前未运行；保存后会在下一次启动时使用。启动后若要再次修改，需要先保存再重启实例。',
      devices: '0,1'
    },
    'vl-12b': {
      model: 'Qwen3.8-VL-12B Instruct',
      file: 'Qwen3.8-VL-12B-Q5_K_M.gguf',
      engine: 'llama.cpp',
      engineKey: 'llama',
      engineNote: '视觉模型 · mmproj 随模型加载',
      profile: '视觉推荐 · 示例',
      json: '%APPDATA%\\Plinth\\params\\qwen38-vl-12b.launch.json',
      running: false,
      restartText: '模型当前未运行；保存后会在下一次启动时使用。视觉投影相关项只在模型带 mmproj 时有意义。',
      devices: '0'
    },
    'qwen4-4b': {
      model: 'Qwen4-4B Instruct · Q4_K_M',
      file: 'Qwen4-4B-Instruct-Q4_K_M.gguf',
      engine: 'llama.cpp',
      engineKey: 'llama',
      engineNote: '部署确认中的推荐引擎 · 可改选',
      profile: '推荐启动 · 未保存',
      json: '%APPDATA%\\Plinth\\params\\qwen4-4b-instruct.launch.json',
      running: false,
      restartText: '这是部署确认打开的同一份运行配置；保存后回到部署确认会继续使用，不会复制成第二套参数页。',
      devices: '0'
    }
  };

  const entryCopy = {
    models: {
      eyebrow: 'MODELS · LAUNCH PARAMETERS',
      back: '#/models/downloaded',
      backLabel: '返回模型库',
      copy: '同一个 per-model 参数编辑器可从模型库、运行中服务器和部署确认进入；这里是静态原型数据，不代表后端或 PEC 已支持'
    },
    prepare: {
      eyebrow: 'PREPARE · CUSTOM RUN CONFIG',
      back: '#/prepare',
      backLabel: '返回部署确认',
      copy: '从部署确认进入时仍打开同一个 per-model 参数编辑器；它不是另一套专家页，保存后回到部署流程继续'
    }
  };

  function parseRoute() {
    const hash = location.hash || '#/workspace';
    const withoutHash = hash.replace(/^#\/?/, '');
    const queryIndex = withoutHash.indexOf('?');
    const pathPart = queryIndex >= 0 ? withoutHash.slice(0, queryIndex) : withoutHash;
    const query = new URLSearchParams(queryIndex >= 0 ? withoutHash.slice(queryIndex + 1) : '');
    let raw = pathPart.replace(/\/+$/, '');
    if (raw === 'tuning' || raw === 'workspace/tuning') {
      history.replaceState(null, '', '#/prepare/config');
      raw = 'prepare/config';
    } else if (raw === 'prepare/confirm') {
      history.replaceState(null, '', '#/prepare');
      raw = 'prepare';
    } else if (raw === 'models' || raw === 'assets') {
      history.replaceState(null, '', '#/models/downloaded');
      raw = 'models/downloaded';
    } else if (raw === 'workspace/overview') {
      history.replaceState(null, '', '#/workspace');
      raw = 'workspace';
    } else if (raw === 'logs') {
      history.replaceState(null, '', '#/monitor');
      raw = 'monitor';
    } else if (raw === 'feedback') {
      history.replaceState(null, '', '#/help');
      raw = 'help';
    }
    const parts = raw.split('/').filter(Boolean);
    const root = parts[0] || 'workspace';
    if (root === 'models') {
      if (parts[1] === 'find') return { name: 'models', modelsTab: 'discover' };
      if (parts[1] === 'params') {
        let model = parts[2] || 'qwen4-35b';
        if (!paramContexts[model]) {
          history.replaceState(null, '', '#/models/params/qwen4-35b');
          model = 'qwen4-35b';
        }
        return { name: 'params', entry: 'models', model };
      }
      return { name: 'models', modelsTab: 'downloaded', modelFocus: query.get('model') || '' };
    }
    if (root === 'prepare') {
      if (parts[1] === 'config') return { name: 'params', entry: 'prepare', model: 'qwen4-4b' };
      return { name: 'prepare' };
    }
    if (firstLevelRoutes.has(root)) return { name: root, duplicate: query.get('duplicate') || '' };
    return { name: 'workspace' };
  }

  const reduceMotion = () => !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  const tok = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const ms = (name) => parseFloat(tok(name)) || 0;
  const px = (name) => parseFloat(tok(name)) || 0;
  const curve = (name) => tok(name);
  let currentView = null;
  let viewAnim = null;

  function slideView(el, dir) {
    if (!el) return;
    viewAnim?.cancel();
    viewAnim = null;
    if (!dir || reduceMotion()) return;
    const x = (dir > 0 ? 1 : -1) * px('--motion-shift-lg');
    viewAnim = el.animate([
      { opacity: 0, transform: 'translate3d(' + x + 'px, 0, 0)' },
      { opacity: 1, transform: 'none' },
    ], { duration: ms('--motion-base'), easing: curve('--motion-ease-enter') });
  }

  function glideRail(animate = true) {
    const rail = document.querySelector('.rail');
    if (!rail) return;
    let ind = rail.querySelector(':scope > .rail-ind');
    if (!ind) {
      ind = document.createElement('span');
      ind.className = 'rail-ind';
      ind.setAttribute('aria-hidden', 'true');
      rail.append(ind);
    }
    const cur = rail.querySelector('.rail-item[aria-current="page"]');
    if (!cur) { ind.dataset.on = 'false'; return; }
    const r = rail.getBoundingClientRect();
    const b = cur.getBoundingClientRect();
    ind.style.height = b.height + 'px';
    const y = b.top - r.top + rail.scrollTop;
    if (!animate || reduceMotion()) {
      const was = ind.style.transition;
      ind.style.transition = 'none';
      ind.style.transform = 'translate3d(0, ' + y + 'px, 0)';
      void ind.offsetWidth;
      ind.style.transition = was;
    } else {
      ind.style.transform = 'translate3d(0, ' + y + 'px, 0)';
    }
    ind.dataset.on = 'true';
  }

  function syncSeg(seg) {
    if (!seg) return;
    let pill = seg.querySelector(':scope > .seg-pill');
    const fresh = !pill;
    if (!pill) {
      pill = document.createElement('i');
      pill.className = 'seg-pill';
      pill.setAttribute('aria-hidden', 'true');
      seg.prepend(pill);
    }
    const input = seg.querySelector('input:checked');
    const label = input?.closest('label');
    const box = seg.getBoundingClientRect();
    if (!label || !box.width) { pill.dataset.on = 'false'; return; }
    const labels = [...seg.querySelectorAll('label')];
    const key = input.value && input.value !== 'on' ? input.value : String(labels.indexOf(label));
    const travel = !fresh && seg.dataset.segOn != null && seg.dataset.segOn !== key;
    const lb = label.getBoundingClientRect();
    const full = seg.clientWidth;
    const x = lb.left - box.left;
    const y = lb.top - box.top;
    const sx = lb.width / full;
    const sy = lb.height / Math.max(1, seg.clientHeight);
    pill.style.width = full + 'px';
    pill.style.transform = 'translate3d(' + x + 'px, ' + y + 'px, 0) scale(' + sx + ', ' + sy + ')';
    if (travel && !reduceMotion()) pill.dataset.on = 'true';
    else {
      const was = pill.style.transition;
      pill.style.transition = 'none';
      pill.dataset.on = 'true';
      void pill.offsetWidth;
      pill.style.transition = was;
    }
    seg.dataset.segOn = key;
  }
  const syncSegs = () => document.querySelectorAll('.seg').forEach(syncSeg);
  let segQueued = false;
  const queueSegs = () => {
    if (segQueued) return;
    segQueued = true;
    requestAnimationFrame(() => { segQueued = false; syncSegs(); });
  };
  window.addEventListener('resize', () => { glideRail(false); queueSegs(); }, { passive: true });
  document.addEventListener('change', (event) => { if (event.target.closest?.('.seg')) queueSegs(); }, true);
  document.addEventListener('toggle', (event) => { if (event.target.open) queueSegs(); }, true);

  function selectTab(scope, name) {
    if (!scope) return;
    scope.querySelectorAll('[data-tab]').forEach((button) => button.setAttribute('aria-selected', String(button.dataset.tab === name)));
    scope.querySelectorAll('[data-panel]').forEach((panel) => { panel.hidden = panel.dataset.panel !== name; });
  }

  document.querySelectorAll('[data-tab-scope]').forEach((scope) => {
    scope.querySelectorAll('[data-tab]').forEach((button) => button.addEventListener('click', () => {
      if (button.dataset.tabRoute && location.hash !== button.dataset.tabRoute) location.hash = button.dataset.tabRoute;
      else selectTab(scope, button.dataset.tab);
    }));
  });

  const modelDetails = {
    'qwen4-35b': {
      icon: '#i-assets', tone: 'sage', eyebrow: 'SELECTED · MODEL SERVER', title: 'Qwen4-35B-A3B', subtitle: 'UD Q4_K_XL · PolyStrata · 正在运行', badge: '<span class="badge ink">RUNNING</span>',
      rows: [['服务状态', '端口 17870 · API 就绪'], ['内存提示', '24.5 GB 显存 · 估算'], ['活动 profile', '双卡均衡 · 默认'], ['参数文件', '%APPDATA%\\Plinth\\params\\qwen4-35b-a3b.launch.json']],
      warning: '这个服务器正在运行；编辑启动参数不会热更新，保存后会标记「需重启」并给出重启入口。',
      actions: '<a class="btn btn-primary" href="#/chat"><svg class="icon sm" aria-hidden="true"><use href="#i-chat"/></svg>打开聊天</a><a class="btn btn-outline" href="#/models/params/qwen4-35b"><svg class="icon sm" aria-hidden="true"><use href="#i-tuning"/></svg>编辑启动参数</a><button class="btn btn-pebble" type="button" data-demo-action="restart-server"><svg class="icon sm" aria-hidden="true"><use href="#i-restart"/></svg>重启应用参数</button>',
      files: [['权重', 'Qwen4-35B-A3B-UD-Q4_K_XL · 2 个分片', '22.8 GB', '已校验'], ['MTP 草稿头', 'MTP/qwen4-mtp-Q4_0.gguf', '1.1 GB', '可选']],
      fit: 'Q4_K_XL 是双 16 GB 显卡的推荐版本；Q5_K_XL 提供更高质量，Q3_K_XL 提供更低占用。已验证只表示当前组合实测过，不代表其他引擎被禁用。'
    },
    'heretic-27b': {
      icon: '#i-file', tone: 'mist', eyebrow: 'SELECTED · LIBRARY MODEL', title: 'Qwen3.8-27B Heretic', subtitle: 'Abliterated · llama.cpp · 已停止', badge: '<span class="badge sage plain">完整</span>',
      rows: [['运行状态', '未运行 · 可部署'], ['内存提示', '约 19.8 GB 显存 · 估算'], ['活动 profile', '长上下文 · 示例'], ['参数文件', '%APPDATA%\\Plinth\\params\\qwen38-27b-heretic.launch.json']],
      warning: '切换到它会先停止当前运行的 Qwen4-35B-A3B；会话记录保留，首个回答会慢一些。',
      actions: '<a class="btn btn-primary" href="#/prepare"><svg class="icon sm" aria-hidden="true"><use href="#i-start"/></svg>部署/使用</a><a class="btn btn-outline" href="#/models/params/heretic-27b"><svg class="icon sm" aria-hidden="true"><use href="#i-tuning"/></svg>编辑启动参数</a><button class="btn btn-pebble" type="button" data-demo-action="show-folder"><svg class="icon sm" aria-hidden="true"><use href="#i-folder"/></svg>打开文件夹</button>',
      files: [['权重', 'Qwen3.8-27B-Heretic-Q4_K_M.gguf', '17.2 GB', '已校验']],
      fit: '本地导入的单文件 GGUF；llama.cpp 兼容面广，适合保守回退。导入来源和校验状态保留在文件事实里。'
    },
    'vl-12b': {
      icon: '#i-eye', tone: 'lavender', eyebrow: 'SELECTED · LIBRARY MODEL', title: 'Qwen3.8-VL-12B', subtitle: 'Instruct · 视觉模型 · 已下载', badge: '<span class="badge mist plain">视觉</span>',
      rows: [['运行状态', '未运行 · 可准备启动'], ['内存提示', '约 12.4 GB 显存 · 估算'], ['活动 profile', '视觉推荐 · 示例'], ['参数文件', '%APPDATA%\\Plinth\\params\\qwen38-vl-12b.launch.json']],
      warning: '视觉投影 mmproj 会随主模型加载；它是组件，不应该在模型库里冒充另一个模型。',
      actions: '<a class="btn btn-primary" href="#/prepare"><svg class="icon sm" aria-hidden="true"><use href="#i-start"/></svg>准备启动</a><a class="btn btn-outline" href="#/models/params/vl-12b"><svg class="icon sm" aria-hidden="true"><use href="#i-tuning"/></svg>编辑启动参数</a><button class="btn btn-pebble" type="button" data-demo-action="test-vision"><svg class="icon sm" aria-hidden="true"><use href="#i-eye"/></svg>测试图片输入</button>',
      files: [['权重', 'Qwen3.8-VL-12B-Q5_K_M.gguf', '8.9 GB', '已校验'], ['视觉投影', 'mmproj-F16.gguf', '0.9 GB', '随模型加载']],
      fit: '视觉能力必须同时检查主权重与投影组件；缺少 mmproj 时部署确认应明确列出获取或降级路径。'
    }
  };

  function fileRows(files) {
    return files.map(([kind, name, size, badge]) => {
      const action = kind.includes('MTP') ? '<label class="switch"><input type="checkbox" checked><span class="track"></span><span class="sr">启用 ' + kind + '</span></label>' : '<button class="btn btn-ghost sm" type="button">文件明细</button>';
      return '<div class="file-row"><div><span class="file-kind t-meta">' + kind + '</span><div class="mono">' + name + '</div></div><span>' + size + '</span><span class="badge sage plain">' + badge + '</span>' + action + '</div>';
    }).join('');
  }

  function renderModelDetail(key) {
    const data = modelDetails[key] || modelDetails['qwen4-35b'];
    const detail = document.getElementById('model-detail');
    if (!detail) return;
    detail.innerHTML = '<div class="detail-head"><span class="thumb ' + data.tone + '"><svg class="icon" aria-hidden="true"><use href="' + data.icon + '"/></svg></span><div class="grow"><p class="t-eyebrow">' + data.eyebrow + '</p><h2 class="t-section">' + data.title + '</h2><p class="t-meta">' + data.subtitle + '</p></div>' + data.badge + '</div>' +
      '<div class="kv">' + data.rows.map(([k, v]) => '<div><span class="kv-k">' + k + '</span><span class="kv-v' + (v.includes('params\\') ? ' mono' : '') + '">' + v + '</span></div>').join('') + '</div>' +
      '<div class="inline-warning"><svg class="icon" aria-hidden="true"><use href="#i-warning"/></svg><span>' + data.warning + '</span></div>' +
      '<div class="detail-actions">' + data.actions + '</div>' +
      '<details class="fold" open><summary>文件与组件</summary><div class="fold-body"><div class="file-table">' + fileRows(data.files) + '</div></div></details>' +
      '<details class="fold"><summary>版本与引擎适配</summary><div class="fold-body">' + data.fit + '</div></details>';
    document.querySelectorAll('[data-model-card]').forEach((card) => card.classList.toggle('is-selected', card.dataset.modelCard === key));
    document.querySelectorAll('[data-model-select]').forEach((button) => button.setAttribute('aria-pressed', String(button.dataset.modelSelect === key)));
  }

  document.querySelectorAll('[data-model-select]').forEach((button) => {
    button.addEventListener('click', () => renderModelDetail(button.dataset.modelSelect));
  });

  function paramContextFor(info) {
    if (info.entry === 'prepare') return paramContexts['qwen4-4b'];
    return paramContexts[info.model] || paramContexts['qwen4-35b'];
  }

  function setText(id, text) {
    const node = document.getElementById(id);
    if (node) node.textContent = text;
  }

  function currentParamState() {
    const state = {};
    document.querySelectorAll('[data-param-input]').forEach((input) => {
      if (!(input.dataset.key in state)) state[input.dataset.key] = input.type === 'checkbox' ? input.checked : input.value;
    });
    return state;
  }

  let activeParamContext = paramContexts['qwen4-35b'];

  function renderCommand() {
    const output = document.getElementById('params-command');
    if (!output) return;
    const s = currentParamState();
    const extra = String(s.extra || '').trim();
    const suffix = extra ? ' ' + extra : '';
    let command = '';
    if (activeParamContext.engineKey === 'llama') {
      command = 'llama-server.exe -m "' + activeParamContext.file + '" -c ' + s.ctx +
        ' --n-gpu-layers ' + s.ngl + ' -ctk ' + s.kv + ' -b ' + s.batch + ' -t ' + s.threads +
        ' --parallel ' + s.parallel + ' --temp ' + s.temp + ' --top-p ' + s.topP + (s.fa ? ' --flash-attn' : '') + suffix;
    } else {
      command = 'polystrata.exe --model "' + activeParamContext.file + '" --max-context ' + s.ctx +
        ' --kv ' + s.kv + ' --devices ' + activeParamContext.devices + ' --threads ' + s.threads +
        ' --temp ' + s.temp + ' --top-p ' + s.topP + suffix;
    }
    output.textContent = command;
  }

  function markParamsDirty() {
    const dirty = document.getElementById('params-dirty');
    if (dirty) {
      dirty.textContent = '未保存修改';
      dirty.className = 'badge sand';
    }
    setText('params-save-copy', '修改尚未保存；保存后写入 per-model JSON，并只在下次启动或重启后生效');
    renderCommand();
  }

  function syncLinkedInputs(input) {
    if (!input.dataset.key) return;
    document.querySelectorAll('[data-param-input][data-key="' + input.dataset.key + '"]').forEach((other) => {
      if (other !== input && other.type !== 'checkbox') other.value = input.value;
    });
  }

  function applyEngineSupport(context) {
    document.querySelectorAll('[data-param-row]').forEach((row) => {
      const supported = (row.dataset.supports || '').split(/\s+/).includes(context.engineKey);
      row.classList.toggle('is-unsupported', !supported);
      row.querySelectorAll('input, select, textarea, button').forEach((control) => {
        if (control.readOnly) return;
        control.disabled = !supported;
      });
      const badge = row.querySelector('[data-support-badge]');
      if (badge) {
        badge.textContent = supported ? '引擎支持' : '当前引擎不支持';
        badge.className = supported ? 'badge sage plain' : 'badge sand plain';
      }
    });
  }

  function filterParams() {
    const search = document.getElementById('param-search');
    const term = (search?.value || '').trim().toLowerCase();
    let visible = 0;
    document.querySelectorAll('[data-param-group]').forEach((group) => {
      let groupVisible = 0;
      group.querySelectorAll('[data-param-row]').forEach((row) => {
        const haystack = ((row.dataset.search || '') + ' ' + row.textContent).toLowerCase();
        const show = !term || haystack.includes(term);
        row.hidden = !show;
        if (show) groupVisible += 1;
      });
      group.hidden = groupVisible === 0;
      visible += groupVisible;
    });
    const empty = document.getElementById('param-empty');
    if (empty) empty.hidden = visible !== 0;
    setText('param-count', visible + ' 项可见');
  }

  function updateParamContext(info) {
    const context = paramContextFor(info);
    activeParamContext = context;
    const entry = entryCopy[info.entry || 'models'];
    setText('params-entry-label', entry.eyebrow);
    setText('params-entry-copy', entry.copy);
    const back = document.getElementById('params-back');
    if (back) {
      back.setAttribute('href', entry.back);
      back.textContent = entry.backLabel;
    }
    setText('params-model', context.model);
    setText('params-model-file', context.file);
    setText('params-engine', context.engine);
    setText('params-engine-note', context.engineNote);
    setText('params-profile', context.profile);
    setText('params-check', '1 个冲突 · 2 项改动需重启');
    setText('params-json-path', context.json);
    setText('params-restart', context.restartText);
    const restart = document.getElementById('params-restart');
    if (restart) restart.insertAdjacentHTML('afterbegin', '<svg class="icon" aria-hidden="true"><use href="#i-restart"/></svg>');
    applyEngineSupport(context);
    filterParams();
    renderCommand();
  }

  let downloadHighlightTimer = 0;

  function showDuplicateDownload(key = 'qwen4-4b') {
    const row = document.getElementById('download-' + key);
    if (!row) return;
    const note = document.getElementById('duplicate-note');
    if (note) note.hidden = false;
    row.scrollIntoView({ block: 'center', behavior: reduceMotion() ? 'auto' : 'smooth' });
    row.classList.add('is-highlighted');
    clearTimeout(downloadHighlightTimer);
    downloadHighlightTimer = setTimeout(() => row.classList.remove('is-highlighted'), 2600);
    showToast('这个下载任务已存在；已定位到对应行');
  }

  function clearDuplicateDownload() {
    const note = document.getElementById('duplicate-note');
    if (note) note.hidden = true;
    clearTimeout(downloadHighlightTimer);
    document.querySelectorAll('.download-row.is-highlighted').forEach((row) => row.classList.remove('is-highlighted'));
  }

  function handleDownloadsRoute(info) {
    if (!info.duplicate) {
      clearDuplicateDownload();
      return;
    }
    const key = info.duplicate;
    history.replaceState(null, '', '#/downloads');
    window.setTimeout(() => showDuplicateDownload(key), reduceMotion() ? 0 : 120);
  }

  document.querySelectorAll('[data-download-jump]').forEach((button) => {
    button.addEventListener('click', () => {
      const key = button.dataset.downloadJump || 'qwen4-4b';
      const downloadsVisible = document.querySelector('[data-view="downloads"]:not([hidden])');
      if (downloadsVisible) showDuplicateDownload(key);
      else location.hash = '#/downloads?duplicate=' + encodeURIComponent(key);
    });
  });

  const downloadConfirm = document.getElementById('download-confirm');
  const downloadConfirmAccept = document.getElementById('download-confirm-accept');

  function openDownloadConfirm(kind, trigger) {
    if (!downloadConfirm) return;
    const model = trigger?.dataset.model || '';
    const kindCopy = trigger?.dataset.kindCopy || '部分下载与 checkpoint';
    let title = '';
    let copy = '';
    let consequence = '';
    let accept = '';
    if (kind === 'history') {
      title = '清除已结束下载的历史记录？';
      copy = '这只移除「最近记录」里的完成、失败、取消和启动失败条目。不会删除模型文件、分片、mmproj、tokenizer、partial 文件或 checkpoint；进行中、已暂停和校验中的任务也会保留。';
      consequence = '后果：列表变空不代表磁盘空间已经释放。想释放空间必须在对应行单独使用「删除磁盘文件」。';
      accept = '只清除历史';
    } else {
      title = '删除 ' + model + ' 的磁盘文件？';
      copy = '这会删除这一行对应的' + kindCopy + '。删除后无法从 checkpoint 续传，下一次下载必须从头开始；它不会清除历史记录本身，也不会影响其他模型。';
      consequence = '保护：如果文件正在被运行中的模型使用，真实版本会先要求停止模型并再次确认；原型里的运行中行已禁用这个动作。';
      accept = '删除磁盘文件';
    }
    setText('download-confirm-title', title);
    setText('download-confirm-copy', copy);
    setText('download-confirm-consequence', consequence);
    if (downloadConfirmAccept) downloadConfirmAccept.textContent = accept;
    downloadConfirm.dataset.kind = kind;
    if (downloadConfirm.open) downloadConfirm.close();
    if (typeof downloadConfirm.showModal === 'function') downloadConfirm.showModal();
    else downloadConfirm.setAttribute('open', '');
  }

  document.querySelectorAll('[data-download-confirm]').forEach((button) => {
    button.addEventListener('click', () => openDownloadConfirm(button.dataset.downloadConfirm, button));
  });
  downloadConfirmAccept?.addEventListener('click', () => {
    showToast(downloadConfirm?.dataset.kind === 'history' ? '原型示例：只清除了历史记录，磁盘文件未被动过' : '原型示例：这里会删除该行磁盘文件；历史清除仍是独立动作');
  });

  function route() {
    const info = parseRoute();
    const name = info.name;
    const previous = currentView;
    let active = null;
    document.querySelectorAll('[data-view]').forEach((view) => {
      view.hidden = view.dataset.view !== name;
      if (view.dataset.view === name) active = view;
    });
    document.querySelectorAll('[data-nav]').forEach((item) => {
      const navMatch = item.dataset.nav === name || (name === 'params' && info.entry === 'models' && item.dataset.nav === 'models');
      if (navMatch) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    });
    if (name === 'models') {
      selectTab(document.querySelector('[data-view="models"]'), info.modelsTab || 'downloaded');
      if (info.modelFocus && modelDetails[info.modelFocus]) renderModelDetail(info.modelFocus);
    }
    if (name === 'downloads') handleDownloadsRoute(info);
    if (name === 'params') updateParamContext(info);
    document.title = titles[name] + ' · Plinth 0.1.8 UI 重构原型';
    const heading = document.querySelector('[data-view="' + name + '"] h1[tabindex="-1"]');
    if (heading) heading.focus({ preventScroll: true });
    document.getElementById('main')?.scrollTo({ top: 0 });
    if (previous && previous !== name) {
      const dir = Math.sign(routeOrder.indexOf(name) - routeOrder.indexOf(previous));
      slideView(active, dir);
    }
    currentView = name;
    glideRail(!!previous);
    queueSegs();
  }

  window.addEventListener('hashchange', route);

  document.querySelectorAll('summary a, summary button, summary label, summary .hint-dot').forEach((el) => {
    el.addEventListener('click', (event) => event.stopPropagation());
  });

  const guideButton = document.getElementById('guide-button');
  const guideMenu = document.getElementById('guide-menu');
  guideButton?.addEventListener('click', () => {
    const open = guideMenu.hidden;
    guideMenu.hidden = !open;
    guideButton.setAttribute('aria-expanded', String(open));
  });
  document.addEventListener('click', (event) => {
    if (!guideMenu || guideMenu.hidden) return;
    if (!event.target.closest('.guide-wrap')) {
      guideMenu.hidden = true;
      guideButton?.setAttribute('aria-expanded', 'false');
    }
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && guideMenu && !guideMenu.hidden) {
      guideMenu.hidden = true;
      guideButton?.setAttribute('aria-expanded', 'false');
      guideButton?.focus();
    }
  });

  const toast = document.getElementById('toast');
  let toastTimer = 0;
  function showToast(text) {
    if (!toast) return;
    toast.textContent = text;
    toast.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { toast.hidden = true; }, 1800);
  }

  async function copyText(text) {
    try {
      await navigator.clipboard.writeText(text);
      showToast('已复制');
    } catch {
      showToast(text);
    }
  }

  document.querySelectorAll('[data-copy]').forEach((button) => {
    button.addEventListener('click', () => copyText(button.dataset.copy || ''));
  });
  document.querySelector('[data-copy-command]')?.addEventListener('click', () => copyText(document.getElementById('params-command')?.textContent || ''));

  document.querySelectorAll('[data-param-input]').forEach((input) => {
    input.addEventListener('input', () => {
      syncLinkedInputs(input);
      markParamsDirty();
    });
    input.addEventListener('change', () => {
      syncLinkedInputs(input);
      markParamsDirty();
    });
  });
  document.getElementById('param-search')?.addEventListener('input', filterParams);
  document.querySelector('[data-filter-params]')?.addEventListener('click', filterParams);

  const demoMessages = {
    'open-json': '原型示例：真实版本会用系统默认编辑器打开 JSON',
    'show-folder': '原型示例：真实版本会在文件管理器中显示这个文件',
    'reload-json': '原型示例：重新载入前会先解决外部修改冲突',
    'reset-defaults': '原型示例：会重置为 Plinth 推荐值，重置前需要确认',
    'keep-mine': '原型示例：保留 GUI 修改并提示外部版本已被跳过',
    'open-diff': '原型示例：会打开只读 diff，对比 GUI 修改和磁盘 JSON',
    revert: '原型示例：还原到文件中的已保存状态',
    'save-profile': '原型示例：把当前值另存为 launch profile，可设为默认',
    'restart-server': '原型示例：会重启运行中服务器并应用已保存参数',
    'test-vision': '原型示例：会打开一张测试图片验证视觉链路',
    'pause-download': '原型示例：会在安全块边界暂停；已下载部分和 checkpoint 会保留',
    'resume-download': '原型示例：会匹配现有 checkpoint 并继续下载，而不是从头开始',
    'cancel-download': '原型示例：取消会停止任务但保留 partial 文件；删除磁盘文件需要单独确认',
    'retry-download': '原型示例：会从失败前的匹配 checkpoint 重试，不重复下载已确认字节',
    'retry-startup': '原型示例：只会重试启动阶段；已经通过校验的模型文件不会重新下载',
    'download-details': '原型示例：详情会展开任务 id、来源回退、文件清单、checkpoint 与错误上下文'
  };
  document.addEventListener('click', (event) => {
    const button = event.target.closest?.('[data-demo-action]');
    if (button) showToast(demoMessages[button.dataset.demoAction] || '原型示例操作');
  });
  document.querySelector('[data-save-params]')?.addEventListener('click', () => {
    showToast('示例冲突未解决：先处理 --ctx-size 与结构化上下文长度');
    setText('params-save-copy', '保存被冲突检查拦住；恢复设计必须说明先解决哪一项，而不是静默覆盖');
  });

  const themeButton = document.getElementById('theme-button');
  const themeIcon = document.getElementById('theme-icon');
  const modes = ['system', 'light', 'dark'];
  const params = new URLSearchParams(location.search);
  let theme = params.get('theme') || localStorage.getItem('plinth-prototype-theme') || 'system';
  if (!modes.includes(theme)) theme = 'system';

  function paintTheme(mode) {
    theme = mode;
    if (mode === 'system') document.documentElement.removeAttribute('data-theme');
    else document.documentElement.dataset.theme = mode;
    if (themeIcon) themeIcon.setAttribute('href', mode === 'dark' ? '#i-moon' : mode === 'light' ? '#i-sun' : '#i-monitor');
    const label = mode === 'system' ? '跟随系统' : mode === 'light' ? '浅色' : '深色';
    themeButton?.setAttribute('aria-label', '切换主题：' + label);
    localStorage.setItem('plinth-prototype-theme', mode);
  }
  function applyTheme(mode, animate = true) {
    if (animate && document.startViewTransition && !reduceMotion()) document.startViewTransition(() => paintTheme(mode));
    else paintTheme(mode);
  }
  applyTheme(theme, false);
  themeButton?.addEventListener('click', () => {
    applyTheme(modes[(modes.indexOf(theme) + 1) % modes.length]);
  });

  document.querySelectorAll('[data-scroll-target]').forEach((item) => {
    item.addEventListener('click', () => {
      const target = document.getElementById(item.dataset.scrollTarget);
      if (!target) return;
      target.open = true;
      target.scrollIntoView({ block: 'start', behavior: reduceMotion() ? 'auto' : 'smooth' });
      document.querySelectorAll('[data-scroll-target]').forEach((link) => link.classList.toggle('active', link === item));
    });
  });

  route();
  glideRail(false);
  syncSegs();
})();
