// What somebody reads stays where it is, whatever grows or appears above it: a text that is loaded only now, a
// picture that has arrived, or a message. So does the answer that is being written. Browsers see to that by themselves
// (CSS Scroll Anchoring), except for WebKit, in which the app runs on macOS and Linux.

/** An answer is being written further down. */
function isAboveWriting(el: HTMLElement): boolean {
  const at = document.activeElement;
  return !!at?.closest('.answer') && (el.compareDocumentPosition(at) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
}

const isAtEnd = (scroller: Element): boolean => scroller.scrollTop >= scroller.scrollHeight - scroller.clientHeight - 1;

/** How far each `.scroll` is scrolled, as it was before anything in it has changed. */
const places = new WeakMap<Element, { top: number }>();
function placeOf(scroller: Element): { top: number } {
  const known = places.get(scroller);
  if (known) return known;
  const place = { top: scroller.scrollTop };
  places.set(scroller, place);
  const accept = (): void => { place.top = scroller.scrollTop; };
  scroller.addEventListener('scroll', () => {
    // Up, and yet at the end: there is less in it, and the browser has moved it. Below, that is only heard of later in
    // this frame, and has to know where it was. The second callback runs in the next one.
    if (scroller.scrollTop < place.top && isAtEnd(scroller)) requestAnimationFrame(() => requestAnimationFrame(accept));
    else accept();
  }, { passive: true });
  return place;
}

/** For an element with a `.scroll` around it. */
export function keepPlace(el: HTMLElement): (() => void) | undefined {
  const scroller = el.closest('.scroll');
  if (!scroller || CSS.supports('overflow-anchor: auto')) return;
  const place = placeOf(scroller);
  let height = 0;
  const correct = (): void => {
    const grown = el.offsetHeight - height;
    if (grown === 0) return;
    height += grown;
    const now = scroller.scrollTop;
    // At the end the browser has moved it already if there is less in it than before, but not by as much as is missing.
    const before = isAtEnd(scroller) ? Math.max(now, place.top) : now;
    const bottom = el.getBoundingClientRect().bottom - grown - (before - now);
    // Only what was out of sight. Of everything else, the beginning is what somebody looks at.
    if (isAboveWriting(el) || bottom <= scroller.getBoundingClientRect().top) scroller.scrollTop = place.top = before + grown;
  };
  correct();
  const watch = new ResizeObserver(correct);
  watch.observe(el);
  return () => watch.disconnect();
}

function when(el: HTMLElement, rootMargin: string, then: () => void): () => void {
  const watch = new IntersectionObserver((all) => {
    if (!all.some((e) => e.isIntersecting)) return;
    watch.disconnect();
    then();
  }, { root: el.closest('.scroll'), rootMargin });
  watch.observe(el);
  return () => watch.disconnect();
}
/** Calls back once, as soon as the element is on the screen or little is missing. */
export const whenNear = (el: HTMLElement, then: () => void): (() => void) => when(el, '600px 0px', then);
/** Calls back once, as soon as more than its edge is on the screen. */
export const whenSeen = (el: HTMLElement, then: () => void): (() => void) => when(el, '-60px 0px', then);
