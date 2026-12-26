/** Let go, let go where the page did not hear of it, or given up with Esc. */
type DragEnd = 'dropped' | 'lost' | 'cancelled';

/** Something moved with the mouse. */
export interface MouseDrag {
  start: () => void;
  /** Once a frame, with the mouse in window coordinates and the time since the frame before. */
  follow: (x: number, y: number, elapsedMs: number) => void;
  end: (how: DragEnd) => void;
}

/**
 * Drags what the mouse was pressed on until it is let go. By hand instead of with `draggable`: on Windows the window
 * takes every drag for files from Explorer (`dragDropEnabled`) and tells the page nothing about it.
 */
export function dragByMouse(press: MouseEvent, drag: MouseDrag) {
  let { clientX: x, clientY: y } = press;
  let state: 'pressed' | 'dragging' | 'over' = 'pressed';
  let lastFrame = 0;
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };

  const frame = (now: number) => {
    if (state !== 'dragging') return;
    drag.follow(x, y, lastFrame && now - lastFrame);
    lastFrame = now;
    requestAnimationFrame(frame);
  };
  const end = (how: DragEnd) => {
    if (state !== 'dragging') return;
    if (how === 'dropped') drag.follow(x, y, 0);
    state = 'over';
    drag.end(how);
  };

  const onMove = (e: MouseEvent) => {
    if (!(e.buttons & 1)) {
      listeners.abort();
      end('lost');
      return;
    }
    x = e.clientX;
    y = e.clientY;
    // The mouse is seldom perfectly still in a click
    if (state !== 'pressed' || Math.hypot(x - press.clientX, y - press.clientY) < 6) return;
    state = 'dragging';
    drag.start();
    requestAnimationFrame(frame);
  };
  const onUp = (e: MouseEvent) => {
    if (e.button !== 0) return;
    listeners.abort();
    if (state === 'pressed') return;
    x = e.clientX;
    y = e.clientY;
    end('dropped');
    // The click that comes with letting go is none
    const ignore = (click: Event) => click.stopPropagation();
    window.addEventListener('click', ignore, { capture: true });
    setTimeout(() => window.removeEventListener('click', ignore, { capture: true }));
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== 'Escape' || state !== 'dragging') return;
    e.stopPropagation();
    end('cancelled');
  };
  window.addEventListener('mousemove', onMove, options);
  window.addEventListener('mouseup', onUp, options);
  window.addEventListener('keydown', onKey, options);
  // Pictures can be dragged without being asked to, and the page hears nothing of the mouse while one is
  window.addEventListener('dragstart', (e) => e.preventDefault(), options);
}

/** How fast to scroll a list from `start` to `end` while something is held at `at`, in px per ms: 0 unless that is near
    an end, and the further out the faster. */
export function edgeScrollSpeed(at: number, start: number, end: number): number {
  const out = at < start + 32 ? at - start - 32 : Math.max(0, at - end + 32);
  return Math.max(-2, Math.min(2, out * 0.025));
}
