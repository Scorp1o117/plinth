import { lz } from './i18n.js';
import { glideRail } from './motion.js';
// The navigation rail. One list: a view's id, its icon (a symbol in design/icons) and its label. The pages inside a view are tabs (js/routes.js).
// `foot: true` puts an entry in the group pinned to the bottom. Every id here is a view in js/routes.js (TITLES).
// Icons are checked by design/mockups/tools/check-icons.mjs, but only literal names: keep them literal here.
export const RAIL = [
  { id: 'workspace', icon: 'studio', label: lz('common.studio') },
  { id: 'instances', icon: 'terminal', label: lz('common.instances') },
  { id: 'models', icon: 'discover', label: lz('common.models') },
  { id: 'engines', icon: 'cpu', label: lz('common.engines') },
  { id: 'chat', icon: 'chat', label: lz('common.chat') },
  { id: 'monitor', icon: 'pulse', label: lz('common.monitor') },
  { id: 'settings', icon: 'settings', label: lz('common.settings'), foot: true },
  { id: 'help', icon: 'help', label: lz('common.help'), foot: true },
];

const item = (e) => `<a class="rail-item" href="#/${e.id}" data-nav="${e.id}"><svg class="icon" aria-hidden="true"><use href="vendor/sprite.svg#i-${e.icon}"/></svg><span>${e.label}</span></a>`;

export function renderRail() {
  const rail = document.querySelector('.rail');
  rail.querySelectorAll('.rail-item, .rail-foot').forEach((n) => n.remove());
  rail.insertAdjacentHTML('beforeend', RAIL.filter((e) => !e.foot).map(item).join(''));
  rail.insertAdjacentHTML('beforeend', `<div class="rail-foot">${RAIL.filter((e) => e.foot).map(item).join('')}</div>`);
  // the painted rail gets its selection indicator back where the current page is
  glideRail(false);
}
