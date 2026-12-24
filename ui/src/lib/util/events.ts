// Small things about clicks and keys.

/** For what a double click would do twice although nothing on the screen has changed: a file would open two times. */
export const once = (run: () => void) => (e: MouseEvent): void => { if (e.detail < 2) run(); };

/**
 * The key belongs to an input method that is putting a character together. For the Enter that ends it,
 * WebKit only says so with this number.
 */
export const composing = (e: KeyboardEvent): boolean => e.isComposing || e.keyCode === 229;

/** What the last click was on, in which state that was, and when. */
let hit: Element | null = null;
let was: string | null = null;
let last = -Infinity;
/** What a button says and shows. */
const state = (b: Element): string => [b.getAttribute('aria-label') ?? b.textContent, ...['expanded', 'pressed', 'checked'].map((a) => b.getAttribute(`aria-${a}`))].join('|');
/**
 * Whoever double clicks means one thing. When the first half has changed the page, because a row was archived, a
 * conversation has opened in place of the list, or a question lies over it, the second half lands on something else,
 * and that was not meant. Neither is it on a star that has just been given, or on the button of a menu that has just
 * opened. This sees every click before anything else does, except those inside of a frame.
 * `data-steps`: for buttons that are pressed again and again.
 */
export function onlyMeant(e: MouseEvent): void {
  // Without a count it came from the keyboard, or from the label of a field.
  if (e.detail === 0 || !(e.target instanceof Element)) return;
  const button = e.target.closest('button, a, [role=row]');
  const on = button ?? e.target;
  const is = button && state(button);
  if (e.detail > 1 && (on !== hit || is !== was) && !on.closest('[data-steps]')) {
    e.preventDefault();
    e.stopPropagation();
  }
  [hit, was, last] = [on, is, performance.now()];
}
/** The same for a link that the shell reports, because WebKit keeps clicks in a message to itself: nobody counts them. */
export function firstClick(): boolean {
  const before = last;
  last = performance.now();
  return last - before > 500;
}
