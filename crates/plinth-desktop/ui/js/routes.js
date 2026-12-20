import { lz } from './i18n.js';
// Routes. A URL is #/<view> or #/<view>/<tab>. A view is one entry of the rail; a tab is one of its pages.
// The screen modules in js/screens/ are called panels: one panel draws one tab (or the whole view when it has no tabs).
// Add a tab here (TABS, PANEL), give its panel a <section data-view="..."> in index.html, and register the module in main.js.

/** Tabs of a view: [tab id, label]. The first one is the default. */
export const TABS = {
  models: [['downloaded', lz('nav.my_models')], ['find', lz('nav.find_models')]],
  monitor: [['live', lz('nav.overview')], ['api', lz('nav.api')], ['bench', lz('nav.benchmark')], ['logs', lz('common.logs')]],
  help: [['help', lz('nav.help')], ['feedback', lz('nav.feedback')]],
};

/** Which panel draws a tab. */
export const PANEL = {
  models: { downloaded: 'assets', find: 'models' },
  monitor: { live: 'monitor', api: 'monitor', bench: 'monitor', logs: 'monitor' },
  help: { help: 'help', feedback: 'feedback' },
};

/** Page titles, one per view. */
export const TITLES = { workspace: lz('common.studio'), instances: lz('common.instances'), models: lz('common.models'), engines: lz('common.engines'), prepare: lz('common.prepare'), downloads: lz('common.downloads'), chat: lz('common.chat'), monitor: lz('common.monitor'), audio: lz('common.audio'), settings: lz('common.settings'), help: lz('common.help') };

/** Pages that used to have their own rail entry, and where they live now. Old links and bookmarks keep working. */
export const MOVED = { tuning: 'prepare/config', assets: 'models/downloaded', logs: 'monitor/logs', feedback: 'help/feedback' };

// The model-level parameter editor (`#/models/params/<model-id>`) and its per-model `params/<model-id>.launch.json` are
// the parameter-editor work's own route and file (issue #219). Every other parameter entry point of 0.1.9 lands on the same
// surface, `#/prepare/config` (and `#/tuning` for old bookmarks), so there is never a second editor.

/** { view, tab, panel, moved } for a location hash. Unknown views fall back to the workspace, unknown tabs to the first tab. */
export function parse(hash) {
  const m = String(hash).match(/^#\/(\w+)(?:\/(\w+))?(?:\/(.+))?/) || [];
  // The model-level parameter editor (issue #219): `#/models/params/<library id>`. It is a page of its own
  // under Models, not a third tab, so the id after the page name is kept for the screen to decode.
  if (m[1] === 'models' && m[2] === 'params') return { view: 'models', tab: 'params', panel: 'params', model: m[3] || '', moved: false };
  let moved = !!MOVED[m[1]];
  let [view, tab] = moved ? MOVED[m[1]].split('/') : [m[1], m[2]];

  // The parameters used to be a Studio tab. They are now the custom-configuration state of Prepare;
  // canonical Prepare itself has no visible tab strip, so `#/prepare/confirm` is written as `#/prepare`.
  if (view === 'workspace' && tab === 'tuning') { view = 'prepare'; tab = 'config'; moved = true; }
  else if (view === 'workspace' && tab) { tab = undefined; moved = true; }
  if (view === 'prepare' && tab !== 'config') {
    if (tab) moved = true;
    tab = undefined;
  }

  // The downloads manager (#235) is one page under the persistent top-bar entry, not a tab strip: a tab in the address
  // is replaced by the canonical `#/downloads`.
  if (view === 'downloads' && tab) { tab = undefined; moved = true; }

  // Request history belongs with the activity log in the object-first monitor. `#/monitor/hist` remains a deep link.
  if (view === 'monitor' && tab === 'hist') { tab = 'logs'; moved = true; }

  if (!TITLES[view]) { view = 'workspace'; tab = undefined; }
  const tabs = TABS[view];
  if (tabs && !tabs.some(([k]) => k === tab)) tab = tabs[0][0];
  const panel = view === 'prepare' && tab === 'config' ? 'params' : tabs ? PANEL[view][tab] : view;
  return { view, tab: tabs ? tab : tab, panel, model: '', moved };
}

/** The hash a parsed route should show (used to replace an old address). */
export const hashOf = (r) => `#/${r.view}${r.tab ? `/${r.tab}` : ''}`;
