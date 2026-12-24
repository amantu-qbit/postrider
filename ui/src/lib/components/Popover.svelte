<script lang="ts" module>
  import { language } from '$lib/i18n/i18n.svelte';
  import { composing } from '$lib/util/events';
  import { keepFocus, topmost } from '$lib/util/focus';
  import { onMount, tick, untrack, type Snippet } from 'svelte';

  export type Anchor = Element | { x: number; y: number };

  /** Out of the DOM tree of its owner, so that no ancestor can clip it. While a dialog is open, nothing outside of that can be used. */
  export function portal(node: HTMLElement): () => void {
    untrack(() => topmost() ?? document.body).append(node);
    return () => node.remove();
  }
</script>

<script lang="ts">
  // A floating surface next to its anchor. Closes on Escape, on a click elsewhere and when the
  // anchor scrolls away. Focus moves in and returns to where it was.
  interface Props {
    anchor: Anchor;
    onclose: () => void;
    align?: 'start' | 'end';
    side?: 'below' | 'above';
    role?: 'menu' | 'dialog' | 'listbox';
    label: string;
    children: Snippet;
  }
  let { anchor, onclose, align = 'start', side = 'below', role = 'dialog', label, children }: Props = $props();

  let el: HTMLDivElement;
  let pos = $state({ left: 0, top: 0, maxHeight: 0, ready: false });
  const GAP = 4;
  const EDGE = 8;

  function place(): void {
    const a = anchor instanceof Element ? anchor.getBoundingClientRect() : new DOMRect(anchor.x, anchor.y, 0, 0);
    const w = el.offsetWidth;
    const h = el.scrollHeight;
    const below = innerHeight - a.bottom - GAP - EDGE;
    const above = a.top - GAP - EDGE;
    const up = side === 'above' ? above >= Math.min(h, 160) || above > below : h > below && above > below;
    const maxHeight = Math.max(120, up ? above : below);
    const height = Math.min(h, maxHeight);
    const left = (align === 'end') !== language.rtl ? a.right - w : a.left;
    pos = {
      left: Math.max(EDGE, Math.min(left, innerWidth - w - EDGE)),
      top: up ? a.top - GAP - height : a.bottom + GAP,
      maxHeight,
      ready: true,
    };
  }

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    const below = new Set(document.querySelectorAll('dialog[open]'));
    place();
    void tick().then(enter);
    const outside = (e: PointerEvent) => {
      const t = e.target as Element;
      // A question that was asked from in here lies on top of it, not elsewhere.
      const dialog = t.closest('dialog');
      if (dialog && !below.has(dialog)) return;
      if (!el.contains(t) && !(anchor instanceof Element && anchor.contains(t))) onclose();
    };
    const observer = new ResizeObserver(place);
    observer.observe(el);
    document.addEventListener('pointerdown', outside, true);
    window.addEventListener('resize', onclose);
    return () => {
      observer.disconnect();
      document.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('resize', onclose);
      if (el.contains(document.activeElement) || document.activeElement === document.body) before?.focus?.({ preventScroll: true });
    };
  });

  function enter(): void {
    // What asks for it goes before what merely comes first.
    (el.querySelector<HTMLElement>('[data-autofocus]') ?? el.querySelector<HTMLElement>('[role^=menuitem]:not([aria-disabled=true]), input:not(:disabled), button:not(:disabled)') ?? el).focus();
  }

  function onkeydown(e: KeyboardEvent): void {
    e.stopPropagation();
    if (composing(e)) return;
    // A form that a menu has led to is used like a form: Tab goes on to the next field.
    const menu = role === 'menu' && !(e.target as Element).closest('form');
    if (e.key === 'Escape') {
      e.preventDefault();
      onclose();
    } else if (menu && (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Home' || e.key === 'End')) {
      e.preventDefault();
      const items = [...el.querySelectorAll<HTMLElement>('[role^=menuitem]:not([aria-disabled=true])')];
      const at = items.indexOf(document.activeElement as HTMLElement);
      const next = e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : (at + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
      items[next]?.focus();
    } else if (menu && e.key === 'Tab') {
      onclose();
    }
  }
</script>

<div bind:this={el} {@attach portal} {@attach keepFocus(enter)} class={['popover scroll', { ready: pos.ready }]} {role} aria-label={label} tabindex="-1" {onkeydown}
  style="left:{pos.left}px;top:{pos.top}px;max-height:{pos.maxHeight || 9999}px">
  {@render children()}
</div>

<style>
  .popover {
    position: fixed; z-index: 60; min-width: 180px; max-width: min(420px, calc(100vw - 16px)); padding: 6px; visibility: hidden;
    background: var(--raised); color: var(--text); border: 1px solid var(--line); border-radius: var(--r-3); box-shadow: var(--shadow-2);
  }
  .popover.ready { visibility: visible; animation: in 0.1s var(--ease); }
  .popover:focus-visible { outline: none; }
  @keyframes in { from { opacity: 0; transform: translateY(-3px); } }
</style>
