import test from 'node:test';
import assert from 'node:assert/strict';
import { boundedCarry, frames, travel, swapView } from '../ui/js/motion.js';

test('an arc preserves both anchors, accelerates, then slows before landing', () => {
  const p = travel(14, 0, { bendY: 2 });
  assert.deepEqual([p[0].x, p[0].y], [0, 0]);
  assert.deepEqual([p.at(-1).x, p.at(-1).y], [14, 0]);
  const mid = (p.length - 1) / 2;
  assert.equal(p[mid].y, 2);
  const speed = i => Math.hypot(p[i].x - p[i - 1].x, p[i].y - p[i - 1].y);
  assert.ok(speed(1) < speed(mid) && speed(p.length - 1) < speed(mid));
  assert.ok(p.every(({ x }) => x >= 0 && x <= 14));
});

test('reversing at speed carries the old tangent briefly and still reaches the new destination', () => {
  const p = travel(-7, -1, { vx: 8, vy: 1 });
  assert.ok(p[1].x > 0 && p[1].y > 0);
  const path = frames(p, 7, 1);
  assert.equal(path[0].transform, 'translate3d(7px, 1px, 0)');
  assert.equal(path.at(-1).transform, 'translate3d(0px, 0px, 0)');
});

test('the optional docking overshoot is small and never shifts the resting point', () => {
  const p = travel(100, 0, { dock: true });
  const max = Math.max(...p.map(k => k.x));
  assert.ok(max > 100 && max < 105);
  assert.equal(p.at(-1).x, 100);
});

test('a screen commit is synchronous and requires no browser snapshot', () => {
  let count = 0;
  assert.equal(swapView(false, () => ++count), 1);
  assert.equal(count, 1);
});

test('interrupted action arcs stay in the space left by translated controls', () => {
  for (const room of [0, 8, 24, 140]) {
    for (const start of [-room, 0, room / 2, room]) {
      for (const velocity of [-420, -10, 10, 420]) {
        const vx = boundedCarry(start, room, velocity);
        const path = travel(-start, 0, { vx, bendY: -2 });
        assert.ok(path.every(p => Math.abs(p.x + start) <= room + 1e-6));
        assert.equal(path.at(-1).x + start, 0);
      }
    }
  }
  assert.equal(boundedCarry(10, 24, 30), 30);
});
