import assert from 'node:assert/strict';
import { test } from 'node:test';
import { dragByMouse, edgeScrollSpeed } from '../src/lib/dragging.ts';

test('a press becomes a drag when the mouse moves, until it is let go, lost or given up', async () => {
  const window = new EventTarget();
  let frames: ((now: number) => void)[] = [];
  Object.assign(globalThis, { window, requestAnimationFrame: (f: (now: number) => void) => frames.push(f) });
  const frame = (now: number) => frames.splice(0).forEach((f) => f(now));
  const send = (type: string, x = 0, props = {}) => {
    const event = new Event(type, { cancelable: true });
    window.dispatchEvent(Object.assign(event, { button: 0, buttons: 1, clientX: x, clientY: 0, ...props }));
    return event;
  };

  let seen: unknown[] = [];
  const heard = () => seen.splice(0);
  const goesThrough = (type: string, props = {}) => !send(type, 0, props).cancelBubble;
  const press = () =>
    dragByMouse({ clientX: 100, clientY: 0 } as MouseEvent, {
      start: () => seen.push('start'),
      follow: (x, _y, elapsedMs) => seen.push([x, elapsedMs]),
      end: (how) => seen.push(how),
    });

  // The mouse is not perfectly still in a click
  press();
  send('mousemove', 103);
  send('mouseup', 103);
  assert.equal(goesThrough('click'), true);
  assert.deepEqual(heard(), []);

  // Followed while it lies still too, up to the very place where it is let go
  press();
  assert.equal(send('dragstart').defaultPrevented, true);
  send('mousemove', 110);
  frame(1000);
  frame(1016);
  send('mouseup', 110, { button: 2 });
  send('mousemove', 120);
  send('mouseup', 121);
  frame(1032);
  assert.equal(goesThrough('click'), false);
  await new Promise((resolve) => setTimeout(resolve));
  assert.equal(goesThrough('click'), true);
  send('mousemove', 200);
  assert.deepEqual(heard(), ['start', [110, 0], [110, 16], [121, 0], 'dropped']);
  assert.equal(send('dragstart').defaultPrevented, false);

  // Esc is for the drag alone, and letting go after it is no click either
  press();
  send('mousemove', 110);
  assert.equal(goesThrough('keydown', { key: 'Escape' }), false);
  send('mousemove', 150);
  frame(2000);
  send('mouseup', 150);
  assert.equal(goesThrough('click'), false);
  assert.deepEqual(heard(), ['start', 'cancelled']);

  press();
  send('mousemove', 110);
  send('mousemove', 300, { buttons: 0 });
  send('mousemove', 300);
  assert.deepEqual(heard(), ['start', 'lost']);
});

test('a list scrolls while something is held near its ends, the faster the further out', () => {
  const speed = (at: number) => edgeScrollSpeed(at, 100, 500);
  assert.deepEqual([132, 300, 468].map(speed), [0, 0, 0]);
  assert.ok(speed(90) < speed(110) && speed(110) < 0 && speed(490) > 0 && speed(510) > speed(490));
  assert.deepEqual([-5000, 5000].map(speed), [-2, 2]);
});
