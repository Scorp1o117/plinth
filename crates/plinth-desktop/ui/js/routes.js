import { lz } from './i18n.js';
// Routes. A URL is #/<view> or #/<view>/<tab>. A view is one entry of the rail; a tab is one of its pages.
// The screen modules in js/screens/ are called panels: one panel draws one tab (or the whole view when it has no tabs).
// Add a tab here (TABS, PANEL), give its panel a <section data-view="..."> in index.html, and register the module in main.js.

/** Tabs of a view: [tab id, label]. The first one is the default. */
export const TABS = {
  workspace: [['overview', lz('nav.overview')], ['tuning', lz('nav.parameters')]],
  models: [['find', lz('nav.find_models')], ['downloaded', lz('common.downloaded')]],
  monitor: [['live', lz('nav.live')], ['hist', lz('nav.request_history')], ['logs', lz('common.logs')]],
  help: [['help', lz('nav.help')], ['feedback', lz('nav.feedback')]],
};

/** Which panel draws a tab. */
export const PANEL = {
  workspace: { overview: 'workspace', tuning: 'tuning' },
  models: { find: 'models', downloaded: 'assets' },
  monitor: { live: 'monitor', hist: 'monitor', logs: 'logs' },
  help: { help: 'help', feedback: 'feedback' },
};

/** Page titles, one per view. */
export const TITLES = { workspace: lz('common.studio'), models: lz('common.models'), prepare: lz('common.prepare'), chat: lz('common.chat'), monitor: lz('common.monitor'), settings: lz('common.settings'), help: lz('common.help') };

/** Pages that used to have their own rail entry, and where they live now. Old links and bookmarks keep working. */
export const MOVED = { tuning: 'workspace/tuning', assets: 'models/downloaded', logs: 'monitor/logs', feedback: 'help/feedback' };

/** { view, tab, panel, moved } for a location hash. Unknown views fall back to the workspace, unknown tabs to the first tab. */
export function parse(hash) {
  const m = String(hash).match(/^#\/(\w+)(?:\/(\w+))?/) || [];
  const moved = !!MOVED[m[1]];
  let [view, tab] = moved ? MOVED[m[1]].split('/') : [m[1], m[2]];
  if (!TITLES[view]) { view = 'workspace'; tab = undefined; }
  const tabs = TABS[view];
  if (tabs && !tabs.some(([k]) => k === tab)) tab = tabs[0][0];
  return { view, tab: tabs ? tab : undefined, panel: tabs ? PANEL[view][tab] : view, moved };
}

/** The hash a parsed route should show (used to replace an old address). */
export const hashOf = (r) => `#/${r.view}${r.tab ? `/${r.tab}` : ''}`;
