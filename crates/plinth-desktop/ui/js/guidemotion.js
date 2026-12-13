import { curve, frames, ms, reduceMotion as reduced, travel } from './motion.js';

// A completed step folds into its icon. The icon docks above the copy, and the
// final rail opens into the real button in that same slot.
//
// What this module decides, and what it must never decide:
//   * onboarding.js says which step is on screen; nothing here reads the saved onboarding step, so a resumed or
//     replayed guide claims nothing it did not do in this session.
//   * A node is earned by a stage this session itself walked and has now moved beyond, and only when the step it
//     moved to is a milestone of the run. An error, a wait, a cancellation, a recovery, the answer of a diagnose,
//     Back, Skip and a repeated store refresh earn nothing, take nothing away and replay nothing: a download that
//     was resumed and then cancelled or failed earns nothing, because this session never walked the stages before
//     it and a failure completes nothing.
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
// The steps that are a milestone of the run: only these complete the stages before them. Everything else — an error,
// a wait, a cancellation, a recovery, the answer of a diagnose — completes nothing, whatever stage it sits in.
const MILESTONE = { prepare: 1, progress: 2, chat: 3, running: 3 };
// The row that waits behind the current one. Only where the guide's own order says what comes next.
const NEXT_TASK = { find: 'prepare', import: 'prepare', library: 'prepare', prepare: 'progress', progress: 'chat' };
const ICON = {
  find: 'search', import: 'folder', library: 'folder', indexing: 'folder', libraryError: 'warning',
  prepare: 'tuning', progress: 'download', waiting: 'clock', failed: 'warning',
  chat: 'chat', running: 'start', done: 'check',
};

export const stageCount = STAGES.length;
/** The stage a step belongs to; `done` is the end of the run; anything else is a branch and claims nothing. */
export const stageOf = (id) => (id === 'done' ? STAGES.length : Object.hasOwn(STAGE_OF, id) ? STAGE_OF[id] : null);
/** The task row that waits behind this one, or null when the guide's own order does not say. */
export const nextTask = (id) => NEXT_TASK[id] || null;
export const iconOf = (id) => ICON[id] || 'info';
/**
 * The nodes a guide that has already shown the stages in `walked` and earned the ones in `earned` earns by now
 * showing `id`: one for every stage this session itself walked and has now moved beyond, and only when `id` is a
 * milestone of the run. A stage the session never showed is never claimed for it, so a resumed run, a cancelled or
 * failed transfer and the answer of a diagnose back-fill nothing.
 */
export const nodesFor = (walked, earned, id) => {
  const s = id === 'done' ? STAGES.length : Object.hasOwn(MILESTONE, id) ? MILESTONE[id] : null;
  if (s == null) return [];
  const out = [];
  for (let k = 0; k < Math.min(s, STAGES.length); k++) if (walked[k] && !earned[k]) out.push(k);
  return out;
};

const icon = (name) => `<svg class="icon sm" aria-hidden="true" focusable="false"><use href="vendor/sprite.svg#i-${name}"/></svg>`;

/* ---------- state ---------- */
const none = () => STAGES.map(() => false);
let walked = none();  // the stages this session has shown
let earned = none();  // the nodes this session has proved (committed the moment the guide moves)
let landed = none();  // the nodes the rail already shows; one that is still flying lands later
let flying = [];      // the nodes a flight is carrying; an interruption lands them at once
let lastId = null;
let snap = null;      // where the row on screen was before the last repaint
let generation = 0;   // a superseded flight must not land on the picture that replaced it
let live = { anims: [], els: [] };
let spent = false;    // the rail has become the primary action: it is not drawn again
const timers = new Set();

const box = (el) => {
  const r = el.getBoundingClientRect();
  return { left: r.left, top: r.top, width: r.width, height: r.height };
};
const track = (anim, el) => { if (anim) live.anims.push(anim); if (el) live.els.push(el); return anim; };
const count = (nodes) => nodes.filter(Boolean).length;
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
  walked = none(); earned = none(); landed = none(); lastId = null; snap = null; spent = false;
}
/** What the rail knows right now (the repaint and the tests read this, nothing else). */
export const progress = () => ({ earned: count(earned), landed: count(landed), total: STAGES.length, nodes: [...earned], shown: [...landed] });
/** The rail's markup. `hidden` is a replay: a replayed topic claims nothing, so it shows no progress at all. */
export const railHtml = (hidden) => (hidden || spent ? ''
  : `<div class="guide-rail" aria-hidden="true">${STAGES.map((s, i) => `<i class="guide-dot${landed[i] ? ' is-done' : ''}" data-stage="${i}">${icon(iconOf(s))}</i>`).join('')}</div>`);

/** Remembers where the row on screen is, before onboarding.js replaces the bar's markup. */
export function capture(dock) {
  const row = dock?.querySelector?.('.guide-row.is-current');
  if (!row || dock.hidden) { snap = null; return; }
  const ico = row.querySelector('.guide-row-ico') || row;

  snap = {
    row: box(row),
    ico: box(ico),
    icon: ico.innerHTML || '',
    text: row.querySelector('.guide-text')?.innerHTML || '',
    opacity: typeof getComputedStyle === 'function' ? getComputedStyle(row).opacity : '1',
  };
}

/**
 * The guide moved to `id` and has repainted. Earns what that move proves, and travels only for what is new.
 * Returns the number of nodes the move earned (0 for a repeat, a branch, Back, a recovery or a failure).
 */
export function advance(dock, id, { replay = false } = {}) {
  const changed = id !== lastId;
  lastId = id;
  if (!changed) { snap = null; return 0; }
  const s = snap;
  snap = null;
  // A guide that was opened to look again claims nothing at all: it does not even walk a stage.
  if (replay) return 0;
  const gained = nodesFor(walked, earned, id);
  const stage = stageOf(id);
  if (stage != null) walked[stage] = true;
  for (const i of gained) earned[i] = true;
  if (!gained.length) {
    // A move that proves nothing still ends a capsule that was stretching over the bar.
    if (live.els.length) interrupt(dock);
    return 0;
  }
  // A superseded flight settles at once, with the nodes it was carrying; this move's own nodes then travel.
  if (live.anims.length || flying.length) { finish(); paintDots(dock); }
  if (!dock || reduced() || !s || typeof document === 'undefined' || !dock.animate) {
    for (const i of gained) landed[i] = true;
    paintDots(dock);
    if (id === 'done') reveal(dock);
    return gained.length;
  }
  fly(dock, gained, id, s);
  return gained.length;
}

// The button is mounted and hit-testable from frame one. Pointer or keyboard intent
// ends the decoration immediately, including during the pause on the check.
let listeners;
function reveal(dock) {
  spent = true;
  dock?.querySelector?.('.guide-rail')?.remove();
  dock?.querySelector?.('[data-guide-primary]')?.style.removeProperty?.('opacity');
}

export function interrupt(dock) {
  finish();
  paintDots(dock);
  if (lastId === 'done') reveal(dock);
}

/** Stops every flight at once and leaves the state it was flying to in place. */
function finish() {
  generation += 1;
  for (const t of timers) clearTimeout(t);
  timers.clear();
  listeners?.abort();
  for (const a of live.anims) { try { a.cancel(); } catch { /* already finished */ } }
  for (const el of live.els) el.remove?.();
  live = { anims: [], els: [] };
  for (const i of flying) landed[i] = true;
  flying = [];
}

function paintDots(dock) {
  if (!dock?.querySelectorAll) return;
  [...dock.querySelectorAll('.guide-dot')].forEach((d, i) => d.classList.toggle('is-done', !!landed[i]));
}

/* ---------- one completed row -> the nodes it proved ---------- */
function fly(dock, nodes, id, s) {
  const gen = generation;
  flying = nodes;
  const slots = [...dock.querySelectorAll('.guide-dot')];
  const enter = curve('--motion-ease-enter'), move = curve('--motion-ease-move'), exit = curve('--motion-ease-exit');

  // The row that is finished stays where it was while its words go; its rounded ground gathers into the icon's box.
  listeners = new AbortController();
  const options = { signal: listeners.signal };
  const stop = () => interrupt(dock);
  window.addEventListener?.('resize', stop, options);
  window.matchMedia?.('(prefers-reduced-motion: reduce)').addEventListener?.('change', stop, options);
  dock.addEventListener?.('scroll', stop, options);
  if (id === 'done') {
    const primary = dock.querySelector('[data-guide-primary]');
    if (primary) {
      primary.style.opacity = '0';
      for (const event of ['pointerenter', 'focus', 'pointerdown']) primary.addEventListener?.(event, stop, options);
    }
  }
  const ghost = document.createElement('div');
  ghost.className = 'guide-ghost';
  ghost.setAttribute('aria-hidden', 'true');
  ghost.style.cssText = `left:${s.row.left}px;top:${s.row.top}px;width:${s.row.width}px;height:${s.row.height}px`;
  ghost.innerHTML = `<div class="guide-ghost-row"><span class="guide-row-ico">${s.icon}</span><div class="guide-text">${s.text.replace(/\sid="[^"]*"/g, '')}</div></div>`;
  const ground = document.createElement('i');
  ground.className = 'guide-ghost guide-ghost-ground';
  ground.setAttribute('aria-hidden', 'true');
  ground.style.cssText = `left:${s.row.left}px;top:${s.row.top}px;width:${s.row.width}px;height:${s.row.height}px`;
  document.body.appendChild(ground);
  document.body.appendChild(ghost);
  live.els.push(ghost, ground);

  // The finished row's words go for good: the fade is held (never snaps back) and the words themselves are then
  // removed, so nothing of the old step can sit over the row that takes its place before the flight has landed.
  const words = ghost.firstElementChild;
  ground.style.opacity = ghost.style.opacity = s.opacity || '1';
  const gone = () => { words?.remove?.(); };
  const fade = words?.animate ? track(words.animate([{ opacity: 1 }, { opacity: 0 }], { duration: ms('--motion-short'), easing: exit, fill: 'forwards' }), null) : null;
  if (fade) fade.finished.then(gone, () => {}); else gone();
  deadline(gone, ms('--motion-short') + ms('--motion-instant'));

  const gx = s.ico.left - s.row.left, gy = s.ico.top - s.row.top;
  const sx = s.ico.width / Math.max(1, s.row.width), sy = Math.max(0.05, s.ico.height / Math.max(1, s.row.height));
  track(ground.animate([
    { transform: 'translate3d(0, 0, 0) scale(1, 1)' },
    { transform: `translate3d(${gx}px, ${gy}px, 0) scale(${sx}, ${sy})`, opacity: 0 },
  ], { duration: ms('--motion-base'), easing: move, fill: 'forwards' }), null);

  // Each node this move proved leaves that dot and lands in its own place of the rail.
  const stagger = ms('--motion-stagger');
  let last = null;
  nodes.forEach((node, i) => {
    const slot = slots[node];
    if (!slot) return;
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
    // Sample a quadratic arc with smooth acceleration and a small damped overshoot.
    // Approach from below the rail so we never cross an earlier node.
    const arc = travel(dx, dy, {
      dock: true, bendX: dx > 30 ? dx * 0.15 : -8, bendY: Math.abs(dy) * 0.16,
    });
    const anim = chip.animate(frames(arc), { duration: ms('--motion-long'), delay: ms('--motion-short') + i * stagger, fill: 'both' });
    track(anim, null);
    last = anim;
  });

  // Let the outgoing text disappear before the new line rises into its place.
  const cur = dock.querySelector('.guide-row.is-current');
  if (cur?.animate) {
    track(cur.animate([
      { opacity: 0, transform: 'translateY(var(--motion-shift-md))' },
      { opacity: 1, transform: 'translateY(0)' },
    ], { duration: ms('--motion-base'), delay: ms('--motion-base') + ms('--motion-short'), easing: move, fill: 'backwards' }));
  }
  const next = dock.querySelector('.guide-row.is-next');
  if (next?.animate) track(next.animate([{ opacity: 0 }, { opacity: 1 }],
    { duration: ms('--motion-short'), delay: ms('--motion-medium'), easing: enter, fill: 'backwards' }));

  if (!last) return interrupt(dock);
  let landedOnce = false;
  const land = () => {
    if (gen !== generation || landedOnce) return;
    landedOnce = true;
    for (const t of timers) clearTimeout(t);
    timers.clear();
    for (const el of live.els) el.remove?.();
    live = { anims: [], els: [] };
    if (id !== 'done') listeners?.abort();
    for (const i of nodes) landed[i] = true;
    flying = [];
    paintDots(dock);
    if (id === 'done') settle(dock);
  };
  last.finished.then(land, () => {});
  deadline(land, ms('--motion-base') + ms('--motion-long') + nodes.length * ms('--motion-stagger') + ms('--motion-expressive'));
}

/* ---------- the last node -> a capsule with a check -> the real primary action ---------- */
// All four dots join in place. Only the gap between the circular ends stretches.
function settle(dock) {
  const rail = dock.querySelector('.guide-rail');
  const primary = dock.querySelector('[data-guide-primary]');
  if (!rail || !primary || reduced()) return interrupt(dock);
  const gen = generation;
  const move = curve('--motion-ease-move');
  const beat = ms('--motion-medium'), gather = ms('--motion-medium');
  const hold = ms('--motion-expressive'), unfold = ms('--motion-long'), fade = ms('--motion-short');
  const dots = [...rail.querySelectorAll('.guide-dot')];
  const first = box(dots[0]), last = box(dots.at(-1));
  const width = last.left + last.width - first.left, h = first.height;
  const cap = document.createElement('div');
  cap.className = 'guide-ghost guide-capsule';
  cap.setAttribute('aria-hidden', 'true');
  cap.style.cssText = `left:${first.left}px;top:${first.top}px;width:${width}px;height:${h}px`;
  const parts = [0, h / 2, width - h].map((x, i) => {
    const part = document.createElement('i');
    part.className = 'guide-capsule-' + (i === 1 ? 'mid' : 'cap');
    const w = i === 1 ? width - h : h;
    part.style.cssText = `left:${x}px;top:0;width:${w}px;height:${h}px`;
    cap.appendChild(part);
    return { part, x, w };
  });
  const check = document.createElement('span');
  check.className = 'guide-capsule-check';
  check.innerHTML = icon('check');
  check.style.cssText = 'inset:0';
  cap.appendChild(check);
  document.body.appendChild(cap);
  live.els.push(cap);
  track(cap.animate([{ opacity: 0 }, { opacity: 1 }], { duration: gather, delay: beat, easing: move, fill: 'both' }));
  track(parts[1].part.animate([{ transform: 'scaleY(.08)' }, { transform: 'scaleY(1)' }],
    { duration: gather, delay: beat, easing: move, fill: 'backwards' }));
  parts[1].part.style.transformOrigin = '0 50%';
  track(check.animate([{ opacity: 0, transform: 'scale(.7)' }, { opacity: 1, transform: 'scale(1)' }],
    { duration: fade, delay: beat + gather, easing: move, fill: 'backwards' }));

  deadline(() => {
    if (gen !== generation) return;
    rail.remove();
    spent = true;
    const target = box(primary);
    const dx = target.left - first.left, dy = target.top - first.top, H = target.height;
    parts.forEach(({ part, x, w }, i) => {
      const left = [0, H / 2, target.width - H][i];
      const scale = (i === 1 ? target.width - H : H) / w;
      part.style.transformOrigin = '0 0';
      track(part.animate([{ transform: 'none' },
        { transform: `translate(${dx + left - x}px, ${dy}px) scale(${scale}, ${H / h})` }],
      { duration: unfold, easing: move, fill: 'forwards' }));
    });
    track(check.animate([{ opacity: 1 }, { opacity: 0 }], { duration: fade, easing: move, fill: 'forwards' }));
    const release = { duration: fade, delay: unfold - fade, easing: move, fill: 'forwards' };
    track(primary.animate([{ opacity: 0 }, { opacity: 1 }], release));
    const end = track(cap.animate([{ opacity: 1 }, { opacity: 0 }], release));
    const done = () => { if (gen === generation) interrupt(dock); };
    end.finished.then(done, () => {});
    deadline(done, unfold + fade);
  }, beat + gather + hold);
}
