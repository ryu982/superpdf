/** Let go, let go where the page did not hear of it, or given up with Esc. */
type DragEnd = 'dropped' | 'lost' | 'cancelled';

/** Something moved with the mouse. */
export interface MouseDrag {
  start: () => void;
  /** Once a frame, with the mouse in window coordinates and the time since the frame before. */
  follow: (x: number, y: number, elapsedMs: number) => void;
  end: (how: DragEnd) => void;
}

export interface DragOptions {
  /**
   * Optional stationary container element (e.g. tab strip) that captures the active pointer so
   * drags keep reporting coordinates even after leaving the window frame or across monitors.
   */
  captureTarget?: HTMLElement | null;
}

/**
 * Drags what the mouse was pressed on until it is let go. By hand instead of with `draggable`: on Windows the window
 * takes every drag for files from Explorer (`dragDropEnabled`) and tells the page nothing about it.
 */
export function dragByMouse(press: MouseEvent | PointerEvent, drag: MouseDrag, dragOpts?: DragOptions) {
  let { clientX: x, clientY: y } = press;
  let state: 'pressed' | 'dragging' | 'over' = 'pressed';
  let lastFrame = 0;
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };

  const pointerId =
    'pointerId' in press && typeof press.pointerId === 'number' ? press.pointerId : null;
  const captureEl = pointerId !== null ? (dragOpts?.captureTarget ?? null) : null;
  let captured = false;

  const releaseCapture = () => {
    if (!captured || !captureEl || pointerId === null) return;
    captured = false;
    try {
      if (captureEl.hasPointerCapture?.(pointerId)) {
        captureEl.releasePointerCapture(pointerId);
      }
    } catch {
      // ignore if pointer already ended
    }
  };

  if (captureEl && pointerId !== null && typeof captureEl.setPointerCapture === 'function') {
    try {
      captureEl.setPointerCapture(pointerId);
      captured = true;
    } catch {
      // non-fatal fallback to window listeners
    }
  }

  const frame = (now: number) => {
    if (state !== 'dragging') return;
    drag.follow(x, y, lastFrame && now - lastFrame);
    lastFrame = now;
    requestAnimationFrame(frame);
  };
  const finish = (how: DragEnd) => {
    releaseCapture();
    if (state !== 'dragging') return;
    if (how === 'dropped') drag.follow(x, y, 0);
    state = 'over';
    drag.end(how);
  };

  const matchesPointer = (e: MouseEvent | PointerEvent) =>
    pointerId === null || !('pointerId' in e) || e.pointerId === pointerId;

  const onMove = (e: MouseEvent | PointerEvent) => {
    if (!matchesPointer(e)) return;
    if (!(e.buttons & 1)) {
      listeners.abort();
      finish('lost');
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
  const onUp = (e: MouseEvent | PointerEvent) => {
    if (!matchesPointer(e)) return;
    if (e.button !== 0) return;
    listeners.abort();
    releaseCapture();
    if (state === 'pressed') return;
    x = e.clientX;
    y = e.clientY;
    finish('dropped');
    // The click that comes with letting go is none
    const ignore = (click: Event) => click.stopPropagation();
    window.addEventListener('click', ignore, { capture: true });
    setTimeout(() => window.removeEventListener('click', ignore, { capture: true }));
  };
  const onCancel = (e: PointerEvent) => {
    if (!matchesPointer(e)) return;
    listeners.abort();
    finish('lost');
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== 'Escape' || state !== 'dragging') return;
    e.stopPropagation();
    listeners.abort();
    finish('cancelled');
  };

  if (pointerId !== null) {
    window.addEventListener('pointermove', onMove, options);
    window.addEventListener('pointerup', onUp, options);
    window.addEventListener('pointercancel', onCancel, options);
    captureEl?.addEventListener('lostpointercapture', onCancel, options);
  } else {
    window.addEventListener('mousemove', onMove, options);
    window.addEventListener('mouseup', onUp, options);
  }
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

/**
 * Decides whether a dragged tab has been pulled far enough outside the tab bar or window frame
 * to tear off into a separate viewer window (or dock into another SuperPDF window).
 */
export function shouldDetachTab(
  x: number,
  y: number,
  strip: { top: number; bottom: number; left: number; right: number },
  viewportWidth: number,
  viewportHeight: number,
  tabCount: number,
): boolean {
  if (x < 0 || x > viewportWidth || y < 0 || y > viewportHeight) return true;
  const belowThreshold = tabCount > 1 ? 42 : 76;
  return y > strip.bottom + belowThreshold || y < strip.top - 28;
}
