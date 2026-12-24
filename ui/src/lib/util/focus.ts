// Where the keyboard goes on when what had the focus is gone: a row that was deleted, a button that was
// replaced by another one. The browser would start again at the top of the window.

import { SvelteSet } from 'svelte/reactivity';

const USABLE = 'button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex="0"]';
const usable = (e: Element | null | undefined): e is HTMLElement => e instanceof HTMLElement && e.matches(USABLE);

/** Remembers a place. The function returned gives the focus back to it, or to what is there now, unless something else has it. */
export function place(at: Element | null): () => void {
  const path: { parent: Element; index: number }[] = [];
  for (let e = at; e?.parentElement && e !== document.body; e = e.parentElement) path.push({ parent: e.parentElement, index: Array.prototype.indexOf.call(e.parentElement.children, e) });

  const find = (): HTMLElement | null => {
    if (at?.isConnected) return usable(at) ? at : null;
    const from = path.findIndex((p) => p.parent.isConnected);
    if (from < 0) return null;
    // The same way down again: in the next row this leads to the same button.
    const down = [path[from]!.parent];
    for (let i = from; i >= 0; i--) {
      const next = down.at(-1)!.children[Math.min(path[i]!.index, down.at(-1)!.children.length - 1)];
      if (!next) break;
      down.push(next);
    }
    const end = down.at(-1);
    if (usable(end)) return end;
    // Nothing there: look further and further around it.
    for (const e of [...down.reverse(), ...path.slice(from + 1).map((p) => p.parent)]) {
      const near = e.querySelector(USABLE);
      if (usable(near)) return near;
    }
    return null;
  };
  return () => { if (document.activeElement === document.body) find()?.focus({ preventScroll: true }); };
}

/** An attachment for something small on top of the page: when it goes away with the focus in it, the focus returns to where it came from. */
export function giveBack(node: HTMLElement): () => void {
  let back = () => {};
  const come = (e: FocusEvent) => { if (!node.contains(e.relatedTarget as Node | null)) back = place(e.relatedTarget as Element | null); };
  const watch = new MutationObserver(() => back());
  node.addEventListener('focusin', come);
  watch.observe(node, { childList: true });
  return () => { node.removeEventListener('focusin', come); watch.disconnect(); };
}

/** An attachment for the element around a page. */
export function keepPlace(node: HTMLElement): () => void {
  let at: Element | null = null;
  let back = () => {};
  const come = (e: FocusEvent) => { at = e.target as Element; back = place(at); };
  // Somebody who clicks beside everything wants the focus to be nowhere. Some browsers report the same when an element is taken away.
  const go = () => { const was = at; queueMicrotask(() => { if (at === was && usable(was) && was.isConnected && document.activeElement === document.body) at = null; }); };
  // A button that is switched off while it works gets the focus back when it can be used again.
  const watch = new MutationObserver(() => { if (at && document.activeElement === document.body && !(at.isConnected && at.matches(':disabled'))) back(); });
  node.addEventListener('focusin', come);
  node.addEventListener('focusout', go);
  watch.observe(node, { childList: true, subtree: true, attributeFilter: ['disabled'] });
  return () => { node.removeEventListener('focusin', come); node.removeEventListener('focusout', go); watch.disconnect(); };
}

/**
 * A button that has done its work is often gone or out of use a moment later, and the keyboard with
 * it: from then on keys go nowhere. This passes it on to `next`, as long as nothing else has taken it.
 */
export const keepFocus = (next: () => void) => (node: HTMLElement): (() => void) => {
  let last: Element | null = null;
  const note = (e: FocusEvent) => (last = e.target as Element);
  const watch = new MutationObserver(() => {
    if (last === null || (last.isConnected && !last.matches(':disabled'))) return;
    // The browser takes the keyboard away from what is out of use, but only when it paints.
    const now = document.activeElement;
    if (now !== document.body && now !== last) return;
    last = null;
    next();
  });
  node.addEventListener('focusin', note);
  watch.observe(node, { childList: true, subtree: true, attributeFilter: ['disabled'] });
  return () => { node.removeEventListener('focusin', note); watch.disconnect(); };
};

/** Shows all of a control, and the line that says something about it. The browser only shows the place where the text goes. */
export function reveal(control: Element): void {
  document.getElementById(control.getAttribute('aria-describedby') ?? '')?.scrollIntoView({ block: 'nearest' });
  control.scrollIntoView({ block: 'nearest' });
}

/** The dialogs that are open, the last one on top. The browser puts everything outside of that one out of reach. */
export const modals = new SvelteSet<HTMLDialogElement>();
export const topmost = (): HTMLDialogElement | null => [...modals].at(-1) ?? null;

/**
 * Opens a dialog over the page and gives the focus back when it is gone. The browser does that only for a
 * dialog that is closed, not for one that is taken out of the page.
 */
export function modal(node: HTMLDialogElement): () => void {
  const back = place(document.activeElement);
  node.showModal();
  modals.add(node);
  // The browser takes the first button, and that is the one for closing. Who opens a form wants to fill it in.
  if (!node.querySelector('[autofocus]')) node.querySelector<HTMLElement>('form :is(input, select, textarea, button):not(:disabled)')?.focus();
  // Whoever comes with Tab lets the key go on the new control.
  node.addEventListener('keyup', (e) => { if (e.key === 'Tab' && e.target instanceof Element && e.target !== node) reveal(e.target); });
  return () => {
    modals.delete(node);
    back();
  };
}
