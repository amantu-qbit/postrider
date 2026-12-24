import { along } from '$lib/i18n/i18n.svelte';
/**
 * A toolbar is one stop for the Tab key. Inside, the arrow keys move from button to button. With
 * `data-columns`, the buttons stand in rows, and the keys for up and down move between those.
 */
export function roving(node: HTMLElement): () => void {
  const all = () => [...node.querySelectorAll<HTMLElement>('button')];
  const usable = () => all().filter((b) => !b.hasAttribute('disabled') && b.offsetParent !== null);
  let current: HTMLElement | undefined;
  const set = () => {
    if (!current?.isConnected || current.hasAttribute('disabled')) current = usable()[0];
    for (const b of all()) b.tabIndex = b === current ? 0 : -1;
  };
  const focusin = (e: FocusEvent) => { current = (e.target as HTMLElement).closest('button') ?? current; set(); };
  const keydown = (e: KeyboardEvent) => {
    const list = usable();
    const at = list.indexOf(document.activeElement as HTMLElement);
    const columns = Number(node.dataset.columns ?? 0);
    if (columns > 0 && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      list[at + (e.key === 'ArrowDown' ? columns : -columns)]?.focus();
      return;
    }
    const next = along(e.key) === 'ArrowRight' ? at + 1 : along(e.key) === 'ArrowLeft' ? at - 1 + list.length : e.key === 'Home' ? 0 : e.key === 'End' ? list.length - 1 : -1;
    if (next < 0 || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    list[next % list.length]?.focus();
  };
  // Buttons come and go with the width.
  const observer = new MutationObserver(set);
  observer.observe(node, { childList: true, subtree: true });
  node.addEventListener('focusin', focusin);
  node.addEventListener('keydown', keydown);
  set();
  return () => { observer.disconnect(); node.removeEventListener('focusin', focusin); node.removeEventListener('keydown', keydown); };
}
