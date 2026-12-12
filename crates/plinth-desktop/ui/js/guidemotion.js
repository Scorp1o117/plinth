// The guide bar's progress (item 365). A task row that is finished lets its words go, its rounded ground gathers into
// the icon dot, and that dot flies — with a little momentum, along a curve — into the next free place of the progress
// rail, while the row after it moves up into the place it left and takes focus. When the last node has landed the
// nodes gather into one short capsule with a check, which stretches to both sides into the real primary action.
//
// What this module decides, and what it must never decide:
//   * onboarding.js says which step is on screen; nothing here reads the saved onboarding step, so a resumed or
//     replayed guide claims nothing it did not do in this session.
//   * A node is earned only by a real forward move of the guide. An error, a wait, a recovery, Back, Skip and a
//     repeated store refresh earn nothing, take nothing away and replay nothing.
//   * The state is committed at once and the travel is dressing. Every piece made here is `aria-hidden` and
//     `pointer-events: none` (css/guide.css), so nothing in it can take a click, and an interruption settles the
//     state it was flying to instead of leaving a half-finished picture.
//   * With reduced motion nothing travels: the nodes are simply filled.
const STAGES = ['find', 'prepare', 'progress', 'chat'];
// The real stages of a first run, by the guide's own step ids. Ids that are not a stage of the run (a help topic,
// a parameter page, a log page) are not here: they claim nothing.
const STAGE_OF = {
  find: 0, import: 0, library: 0, indexing: 0, libraryError: 0,
  prepare: 1,
  progress: 2, waiting: 2, failed: 2,
  chat: 3, running: 3,
};
// The row that waits behind the current one. Only where the guide's own order says what comes next.
const NEXT_TASK = { find: 'prepare', import: 'prepare', library: 'prepare', prepare: 'progress', progress: 'chat' };
const ICON = {
  find: 'search', import: 'folder', library: 'folder', indexing: 'folder', libraryError: 'warning',
  prepare: 'prepare', progress: 'download', waiting: 'clock', failed: 'warning',
  chat: 'chat', running: 'start', done: 'check',
};

export const stageCount = STAGES.length;
/** The stage a step belongs to; `done` is the end of the run; anything else is a branch and claims nothing. */
export const stageOf = (id) => (id === 'done' ? STAGES.length : Object.hasOwn(STAGE_OF, id) ? STAGE_OF[id] : null);
/** The task row that waits behind this one, or null when the guide's own order does not say. */
export const nextTask = (id) => NEXT_TASK[id] || null;
export const iconOf = (id) => ICON[id] || 'info';
/**
 * How many nodes a guide that now shows `id` has proved. Reaching a stage proves the ones before it — a model was
 * found, a model was prepared — and never itself: a download that failed or is still going proves nothing.
 * The count never goes down, so Back and a recovery branch replay nothing.
 */
export const earnedFor = (earned, id) => {
  const s = stageOf(id);
  return s == null ? earned : Math.max(earned, Math.min(s, STAGES.length));
};

const icon = (name) => `<svg class="icon sm" aria-hidden="true" focusable="false"><use href="vendor/sprite.svg#i-${name}"/></svg>`;

/* ---------- state ---------- */
let earned = 0;      // nodes this session has proved (committed the moment the guide moves)
let landed = 0;      // nodes the rail already shows; one that is still flying lands later
let started = false; // the first step of a session is where it starts, not something it finished
let lastId = null;
let snap = null;     // where the row on screen was before the last repaint
let generation = 0;  // a superseded flight must not land on the picture that replaced it
let live = { anims: [], els: [] };
let spent = false;   // the rail has become the primary action: it is not drawn again
let gated = null;
const timers = new Set();    // the bar whose next row is still waiting for the finished row's words to go

const reduced = () => !!(typeof window !== 'undefined' && window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
const tok = (name) => (typeof getComputedStyle === 'function' ? getComputedStyle(document.documentElement).getPropertyValue(name).trim() : '');
const ms = (name) => parseFloat(tok(name)) || 0;
const curve = (name) => tok(name) || 'linear';
const box = (el) => {
  const r = el.getBoundingClientRect();
  return { left: r.left, top: r.top, width: r.width, height: r.height };
};
const track = (anim, el) => { if (anim) live.anims.push(anim); if (el) live.els.push(el); return anim; };
/** A deadline for a flight: an animation that never reports back (a window that stopped painting) still settles. */
const deadline = (fn, wait) => {
  const t = setTimeout(() => { timers.delete(t); fn(); }, wait);
  if (typeof t === 'object' && t.unref) t.unref();
  timers.add(t);
  return t;
};

/** Forgets a session: a new guide, a dismissal, a replay. Nothing earned carries over. */
export function reset() {
  finish();
  earned = 0; landed = 0; started = false; lastId = null; snap = null; spent = false;
}
/** What the rail knows right now (the repaint and the tests read this, nothing else). */
export const progress = () => ({ earned, landed, total: STAGES.length });
/** The rail's markup. `hidden` is a replay: a replayed topic claims nothing, so it shows no progress at all. */
export const railHtml = (hidden) => (hidden || spent ? ''
  : `<div class="guide-rail" aria-hidden="true">${STAGES.map((s, i) => `<i class="guide-dot${i < landed ? ' is-done' : ''}" data-stage="${i}">${icon(iconOf(s))}</i>`).join('')}</div>`);

/** Remembers where the row on screen is, before onboarding.js replaces the bar's markup. */
export function capture(dock) {
  const row = dock?.querySelector?.('.guide-row.is-current');
  if (!row) { snap = null; return; }
  const ico = row.querySelector('.guide-row-ico') || row;
  const next = dock.querySelector('.guide-row.is-next');
  snap = {
    row: box(row),
    ico: box(ico),
    icon: ico.innerHTML || '',
    text: row.querySelector('.guide-text')?.innerHTML || '',
    next: next ? box(next) : null,
  };
}

/**
 * The guide moved to `id` and has repainted. Earns what that move proves, and travels only for what is new.
 * Returns the number of nodes the move earned (0 for a repeat, a branch, Back or a recovery).
 */
export function advance(dock, id, { replay = false } = {}) {
  const changed = id !== lastId;
  lastId = id;
  if (!changed) { snap = null; return 0; }
  const before = earned;
  if (started && !replay) earned = earnedFor(earned, id);
  started = true;
  const gained = earned - before;
  const s = snap;
  snap = null;
  if (!gained) {
    // A move that proves nothing still ends a capsule that was stretching over the bar.
    if (live.els.length) { finish(); paintDots(dock); }
    return 0;
  }
  if (live.anims.length) finish();
  if (!dock || reduced() || !s || typeof document === 'undefined' || !dock.animate) {
    landed = earned; paintDots(dock);
    if (id === 'done') settle(dock);
    return gained;
  }
  fly(dock, gained, id, s);
  return gained;
}

/** The next row stays out of sight until the finished row's words are gone. The gate lives on the bar, so a repaint
 *  of the bar's markup (a language change, a target that is not there) cannot let the two rows overlap. */
function gate(dock, on) {
  if (on) { if (dock?.dataset) { dock.dataset.guideIn = '1'; gated = dock; } return; }
  if (gated?.dataset) delete gated.dataset.guideIn;
  gated = null;
}

/** Stops every flight at once and leaves the state it was flying to in place. */
function finish() {
  generation += 1;
  for (const t of timers) clearTimeout(t);
  timers.clear();
  gate(null, false);
  for (const a of live.anims) { try { a.cancel(); } catch { /* already finished */ } }
  for (const el of live.els) el.remove?.();
  live = { anims: [], els: [] };
  landed = earned;
}

function paintDots(dock) {
  if (!dock?.querySelectorAll) return;
  [...dock.querySelectorAll('.guide-dot')].forEach((d, i) => d.classList.toggle('is-done', i < landed));
}

/* ---------- one completed row -> the nodes it proved ---------- */
function fly(dock, gained, id, s) {
  const gen = generation;
  const from = landed;
  const slots = [...dock.querySelectorAll('.guide-dot')];
  const enter = curve('--motion-ease-enter'), move = curve('--motion-ease-move'), exit = curve('--motion-ease-exit');

  // The row that is finished stays where it was while its words go; its rounded ground gathers into the icon's box.
  gate(dock, true);
  const ghost = document.createElement('div');
  ghost.className = 'guide-ghost';
  ghost.setAttribute('aria-hidden', 'true');
  ghost.style.cssText = `left:${s.row.left}px;top:${s.row.top}px;width:${s.row.width}px;height:${s.row.height}px`;
  ghost.innerHTML = `<div class="guide-ghost-row"><span class="guide-row-ico">${s.icon}</span><div class="guide-text">${s.text.replace(/sid="[^"]*"/g, '')}</div></div>`;
  const ground = document.createElement('i');
  ground.className = 'guide-ghost guide-ghost-ground';
  ground.setAttribute('aria-hidden', 'true');
  ground.style.cssText = `left:${s.row.left}px;top:${s.row.top}px;width:${s.row.width}px;height:${s.row.height}px`;
  document.body.appendChild(ground);
  document.body.appendChild(ghost);
  live.els.push(ghost, ground);

  track(ghost.firstElementChild?.animate([{ opacity: 1 }, { opacity: 0 }], { duration: ms('--motion-short'), easing: exit }), null);
  const gx = s.ico.left - s.row.left, gy = s.ico.top - s.row.top;
  const sx = Math.max(0.05, s.ico.width / Math.max(1, s.row.width)), sy = Math.max(0.05, s.ico.height / Math.max(1, s.row.height));
  track(ground.animate([
    { transform: 'translate3d(0, 0, 0) scale(1, 1)' },
    { transform: `translate3d(${gx}px, ${gy}px, 0) scale(${sx}, ${sy})` },
  ], { duration: ms('--motion-base'), easing: move, fill: 'forwards' }), null);

  // Each node this move proved leaves that dot and lands in its own place of the rail.
  const stagger = ms('--motion-stagger');
  let last = null;
  for (let i = 0; i < gained; i++) {
    const slot = slots[from + i];
    if (!slot) break;
    const to = box(slot);
    const chip = document.createElement('span');
    chip.className = 'guide-dot is-done guide-ghost';
    chip.setAttribute('aria-hidden', 'true');
    chip.innerHTML = slot.innerHTML || s.icon;
    chip.style.cssText = `left:${s.ico.left}px;top:${s.ico.top}px;width:${s.ico.width}px;height:${s.ico.height}px`;
    document.body.appendChild(chip);
    live.els.push(chip);
    // The dot is there as the words go; it leaves only when the ground has gathered into it.
    track(chip.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms('--motion-short'), easing: enter, fill: 'forwards' }), null);
    const dx = to.left - s.ico.left, dy = to.top - s.ico.top;
    // x leads and y catches up: the dot travels along a curve, not a straight line, and settles with a little damping.
    const anim = chip.animate([
      { transform: 'translate3d(0, 0, 0)' },
      { transform: `translate3d(${dx * 0.62}px, ${dy * 0.22}px, 0)`, offset: 0.55 },
      { transform: `translate3d(${dx}px, ${dy}px, 0)` },
    ], { duration: ms('--motion-long'), delay: ms('--motion-base') + i * stagger, easing: curve('--motion-spring-selection'), fill: 'both' });
    track(anim, null);
    last = anim;
  }

  // The row that waited behind it moves up into the place the finished one left, once the finished row's words are gone.
  const cur = dock.querySelector('.guide-row.is-current');
  if (cur?.animate) {
    const a = box(cur);
    const from2 = s.next || { left: a.left, top: a.top + a.height, width: a.width, height: a.height };
    cur.animate([
      { transform: `translate3d(${from2.left - a.left}px, ${from2.top - a.top}px, 0)` },
      { transform: 'translate3d(0, 0, 0)' },
    ], { duration: ms('--motion-medium'), delay: ms('--motion-short'), easing: enter, fill: 'backwards' });
    const next = dock.querySelector('.guide-row.is-next');
    if (next?.animate) next.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms('--motion-short'), delay: ms('--motion-base'), easing: enter, fill: 'backwards' });
  }

  if (!last) { finish(); paintDots(dock); return; }
  let landedOnce = false;
  const land = () => {
    if (gen !== generation || landedOnce) return;
    landedOnce = true;
    for (const t of timers) clearTimeout(t);
    timers.clear();
    for (const el of live.els) el.remove?.();
    live = { anims: [], els: [] };
    gate(dock, false);
    landed = earned;
    paintDots(dock);
    if (id === 'done') settle(dock);
  };
  last.finished.then(land, () => {});
  deadline(land, ms('--motion-base') + ms('--motion-long') + gained * ms('--motion-stagger') + ms('--motion-expressive'));
}

/* ---------- the last node -> a capsule with a check -> the real primary action ---------- */
function settle(dock) {
  const rail = dock?.querySelector?.('.guide-rail');
  const primary = dock?.querySelector?.('[data-guide-primary]');
  const dots = rail ? [...rail.querySelectorAll('.guide-dot')] : [];
  if (!rail || !primary || !dots.length || reduced() || typeof document === 'undefined') return;
  const gen = generation;
  const F = box(primary);
  const first = box(dots[0]);
  const H0 = first.height, W0 = H0 * 2;   // the short capsule: two dots wide, one dot high
  const S = { left: first.left, top: first.top, width: W0, height: H0 };
  const move = curve('--motion-ease-move'), enter = curve('--motion-ease-enter');

  // The nodes gather into the first place.
  dots.forEach((d, i) => {
    if (!i || !d.animate) return;
    const r = box(d);
    track(d.animate([
      { transform: 'translate3d(0, 0, 0)' },
      { transform: `translate3d(${first.left - r.left}px, ${first.top - r.top}px, 0)` },
    ], { duration: ms('--motion-base'), easing: move, fill: 'forwards' }), null);
  });

  // The capsule: two round ends and the ground between them, so a stretch never squashes the ends.
  const cap = document.createElement('div');
  cap.className = 'guide-ghost guide-capsule';
  cap.setAttribute('aria-hidden', 'true');
  cap.style.cssText = `left:${F.left}px;top:${F.top}px;width:${F.width}px;height:${F.height}px`;
  const piece = (cls, end, start) => {
    const el = document.createElement('i');
    el.className = `guide-capsule-${cls}`;
    el.style.cssText = `left:${end.left}px;top:${end.top}px;width:${end.width}px;height:${end.height}px`;
    cap.appendChild(el);
    const t = `translate3d(${start.left - end.left}px, ${start.top - end.top}px, 0)`;
    const sc = `scale(${Math.max(0.05, start.width / Math.max(1, end.width))}, ${Math.max(0.05, start.height / Math.max(1, end.height))})`;
    return { el, from: `${t} ${sc}`, to: 'translate3d(0, 0, 0) scale(1, 1)' };
  };
  const H1 = F.height, W1 = F.width;
  const parts = [
    piece('cap', { left: 0, top: 0, width: H1, height: H1 }, { left: S.left - F.left, top: S.top - F.top, width: H0, height: H0 }),
    piece('cap', { left: W1 - H1, top: 0, width: H1, height: H1 }, { left: S.left - F.left + W0 - H0, top: S.top - F.top, width: H0, height: H0 }),
    piece('mid', { left: H1 / 2, top: 0, width: Math.max(1, W1 - H1), height: H1 },
      { left: S.left - F.left + H0 / 2, top: S.top - F.top, width: Math.max(1, W0 - H0), height: H0 }),
  ];
  const cs = parseFloat(tok('--size-icon-sm')) || 20;
  const check = document.createElement('span');
  check.className = 'guide-capsule-check';
  check.innerHTML = icon('check');
  check.style.cssText = `left:${(W1 - cs) / 2}px;top:${(H1 - cs) / 2}px;width:${cs}px;height:${cs}px`;
  cap.appendChild(check);
  document.body.appendChild(cap);
  live.els.push(cap);

  const delay = ms('--motion-base') + ms('--motion-short');
  track(cap.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms('--motion-short'), delay: ms('--motion-base'), easing: enter, fill: 'both' }), null);
  for (const p of parts) {
    track(p.el.animate([{ transform: p.from }, { transform: p.to }], { duration: ms('--motion-long'), delay, easing: move, fill: 'both' }), null);
  }
  // The check rides the capsule and lets go of it as the real control's own words take over.
  const checkAnim = check.animate([
    { transform: `translate3d(${(S.left + W0 / 2) - (F.left + W1 / 2)}px, ${(S.top + H0 / 2) - (F.top + H1 / 2)}px, 0)`, opacity: 1 },
    { transform: 'translate3d(0, 0, 0)', opacity: 1, offset: 0.6 },
    { transform: 'translate3d(0, 0, 0)', opacity: 0 },
  ], { duration: ms('--motion-long'), delay, easing: move, fill: 'both' });
  track(checkAnim, null);

  // The capsule leaves the real control exactly as it is: the button was there, and clickable, all along. The rail
  // it came out of is spent, so it goes, and the row glides into the place it leaves.
  let doneOnce = false;
  const done = () => {
    if (gen !== generation || doneOnce) return;
    doneOnce = true;
    for (const t of timers) clearTimeout(t);
    timers.clear();
    cap.remove?.();
    live.els = live.els.filter((el) => el !== cap);
    if (reduced()) return;
    const movers = [dock.querySelector('.guide-row.is-current'), dock.querySelector('.guide-actions')].filter(Boolean);
    const before = movers.map((el) => [el, box(el)]);
    spent = true;
    dock.querySelector('.guide-rail')?.remove();
    for (const [el, b] of before) {
      const a = box(el);
      const dx = b.left - a.left, dy = b.top - a.top;
      if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5 || !el.animate) continue;
      el.animate([{ transform: `translate3d(${dx}px, ${dy}px, 0)` }, { transform: 'translate3d(0, 0, 0)' }],
        { duration: ms('--motion-base'), easing: move });
    }
  };
  checkAnim.finished.then(done, () => {});
  deadline(done, ms('--motion-base') + ms('--motion-short') + ms('--motion-long') + ms('--motion-expressive'));
}
