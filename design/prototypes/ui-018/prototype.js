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

  function route() {
    const name = routeName();
    document.querySelectorAll('[data-view]').forEach((view) => {
      view.hidden = view.dataset.view !== name;
    });
    document.querySelectorAll('[data-nav]').forEach((item) => {
      if (item.dataset.nav === name) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    });
    document.title = `${titles[name]} · Plinth 0.1.8 UI 重构原型`;
    const heading = document.querySelector(`[data-view="${name}"] h1[tabindex="-1"]`);
    if (heading) heading.focus({ preventScroll: true });
    document.getElementById('main')?.scrollTo({ top: 0 });
  }

  window.addEventListener('hashchange', route);
  route();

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

  function applyTheme(mode) {
    theme = mode;
    if (mode === 'system') document.documentElement.removeAttribute('data-theme');
    else document.documentElement.dataset.theme = mode;
    if (themeIcon) themeIcon.setAttribute('href', mode === 'dark' ? '#i-moon' : mode === 'light' ? '#i-sun' : '#i-monitor');
    themeButton?.setAttribute('aria-label', `切换主题：${mode === 'system' ? '跟随系统' : mode === 'light' ? '浅色' : '深色'}`);
    localStorage.setItem('plinth-prototype-theme', mode);
  }
  applyTheme(theme);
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
