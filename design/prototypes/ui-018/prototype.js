(() => {
  const routes = new Set(['workspace', 'models', 'engines', 'prepare', 'chat', 'monitor', 'settings', 'help']);
  const titles = {
    workspace: '工作台',
    models: '模型',
    engines: '引擎',
    prepare: '准备并启动',
    chat: '对话',
    monitor: '监控',
    settings: '设置',
    help: '帮助'
  };

  const routeName = () => {
    const raw = (location.hash || '#/workspace').replace(/^#\/?/, '').split('?')[0];
    return routes.has(raw) ? raw : 'workspace';
  };

  const reduceMotion = () => !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  const tok = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const ms = (name) => parseFloat(tok(name)) || 0;
  const px = (name) => parseFloat(tok(name)) || 0;
  const curve = (name) => tok(name);
  const routeOrder = ['workspace', 'models', 'engines', 'prepare', 'chat', 'monitor', 'settings', 'help'];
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

  function route() {
    const name = routeName();
    const previous = currentView;
    let active = null;
    document.querySelectorAll('[data-view]').forEach((view) => {
      view.hidden = view.dataset.view !== name;
      if (view.dataset.view === name) active = view;
    });
    document.querySelectorAll('[data-nav]').forEach((item) => {
      if (item.dataset.nav === name) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    });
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
  route();
  glideRail(false);
  syncSegs();

  document.querySelectorAll('[data-tab-scope]').forEach((scope) => {
    const buttons = [...scope.querySelectorAll('[data-tab]')];
    const panels = [...scope.querySelectorAll('[data-panel]')];
    const select = (name) => {
      buttons.forEach((button) => button.setAttribute('aria-selected', String(button.dataset.tab === name)));
      panels.forEach((panel) => { panel.hidden = panel.dataset.panel !== name; });
    };
    buttons.forEach((button) => button.addEventListener('click', () => select(button.dataset.tab)));
  });

  document.querySelectorAll('summary a, summary button, summary label').forEach((el) => {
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

  document.querySelectorAll('[data-copy]').forEach((button) => {
    button.addEventListener('click', async () => {
      const text = button.dataset.copy || '';
      try {
        await navigator.clipboard.writeText(text);
        showToast('已复制');
      } catch {
        showToast(text);
      }
    });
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
      target.scrollIntoView({ block: 'start', behavior: 'smooth' });
      document.querySelectorAll('[data-scroll-target]').forEach((link) => link.classList.toggle('active', link === item));
    });
  });
})();
