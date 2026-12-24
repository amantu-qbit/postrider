// Following a pointer until it is let go. Escape calls it off, and so does whatever takes the pointer away.
export interface Follow { move: (e: PointerEvent) => void; done: () => void; cancel: () => void }

export function follow(start: PointerEvent, f: Follow): void {
  const stop = new AbortController();
  const end = (how: () => void) => { stop.abort(); how(); };
  const mine = (run: (e: PointerEvent) => void) => (e: PointerEvent) => { if (e.pointerId === start.pointerId) run(e); };
  const on = { signal: stop.signal, capture: true };
  window.addEventListener('pointermove', mine((e) => { e.preventDefault(); f.move(e); }), on);
  window.addEventListener('pointerup', mine(() => end(f.done)), on);
  window.addEventListener('pointercancel', mine(() => end(f.cancel)), on);
  // Of the window alone: what is dragged may lose the focus on its way.
  window.addEventListener('blur', (e) => { if (e.target === window) end(f.cancel); }, on);
  window.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); end(f.cancel); } }, on);
}
/** Less than this is a shaky click. */
export const far = (a: PointerEvent, b: PointerEvent): boolean => Math.abs(a.clientX - b.clientX) + Math.abs(a.clientY - b.clientY) > 5;

/** Which of `n` columns of the same width the pointer is over. */
export function columnAt(node: Element, x: number, n: number): number {
  const r = node.getBoundingClientRect();
  const part = Math.floor(((x - r.left) / r.width) * n);
  const column = getComputedStyle(node).direction === 'rtl' ? n - 1 - part : part;
  return Math.min(n - 1, Math.max(0, column));
}
/** The click that follows a drag is none. */
export function swallowClick(): void {
  const stop = (e: Event) => { e.preventDefault(); e.stopPropagation(); };
  window.addEventListener('click', stop, { capture: true, once: true });
  setTimeout(() => window.removeEventListener('click', stop, true));
}
