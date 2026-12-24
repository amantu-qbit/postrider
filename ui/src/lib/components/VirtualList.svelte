<script lang="ts">
  // Draws only the rows near the viewport. All rows have the same height, which is what makes
  // jumping to any place in a list of any length cost the same.
  import { flushSync, untrack, type Snippet } from 'svelte';

  interface Props {
    count: number;
    rowHeight: number;
    label: string;
    /** Id of the element the keyboard is on. */
    active?: string;
    /** Its row, or -1. It is drawn wherever it is, because a screen reader stays with it. */
    at?: number;
    multiselectable?: boolean;
    row: Snippet<[index: number, top: number]>;
    key: (index: number) => string | number;
    /** Rows that can be seen changed. */
    onrange: (first: number, last: number) => void;
    /** The keys that turn pages were pressed. */
    onjump?: (to: 'start' | 'end' | number) => void;
  }
  let { count, rowHeight, label, active, at = -1, multiselectable, row, key, onrange, onjump }: Props = $props();

  const OVERSCAN = 6;
  // Browsers cannot lay out elements taller than about 33 million pixels.
  const MAX_HEIGHT = 32_000_000;

  let el: HTMLDivElement;
  let top = $state(0);
  let height = $state(0);
  const rows = $derived(Math.min(count, Math.floor(MAX_HEIGHT / rowHeight)));
  const from = $derived(Math.min(Math.floor(top / rowHeight), Math.max(0, rows - 1)));
  const to = $derived(Math.min(rows - 1, Math.floor((top + Math.max(height, 1) - 1) / rowHeight)));
  const indices = $derived.by(() => {
    const first = Math.max(0, from - OVERSCAN);
    const last = Math.min(rows - 1, to + OVERSCAN);
    const near = Array.from({ length: Math.max(0, last - first + 1) }, (_, i) => first + i);
    if (at >= 0 && at < first) return [at, ...near];
    return at > last && at < rows ? [...near, at] : near;
  });
  $effect(() => onrange(from, Math.max(from, to)));

  // Another density: keep the first visible row where it is.
  let drawn = 0;
  $effect(() => {
    const h = rowHeight;
    untrack(() => {
      if (drawn && drawn !== h) scrollTo((top / drawn) * h);
      drawn = h;
    });
  });

  export function scrollTo(y: number): void {
    el.scrollTop = y;
    top = el.scrollTop;
  }
  export const scrollPosition = (): number => top;
  /** Rows have come or gone above. What is on the screen stays where it is. */
  export function shift(by: number): void {
    const y = el.scrollTop + by * rowHeight;
    // Before it is drawn, the list has its old height, and would stop there.
    flushSync();
    scrollTo(y);
  }
  export function reveal(index: number): void {
    const y = index * rowHeight;
    if (y < el.scrollTop) scrollTo(y);
    else if (y + rowHeight > el.scrollTop + el.clientHeight) scrollTo(y + rowHeight - el.clientHeight);
  }
  export function focus(): void {
    el.focus({ preventScroll: true });
  }
  export const pageSize = (): number => Math.max(1, Math.floor(height / rowHeight) - 1);

  function onkeydown(e: KeyboardEvent): void {
    if (!onjump || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
    const page = pageSize();
    const to = ({ Home: 'start', End: 'end', PageUp: -page, PageDown: page } as const)[e.key];
    if (to === undefined) return;
    e.preventDefault();
    onjump(to);
  }
  /** A click on a button in a row leaves the keyboard with the list. */
  function onmousedown(e: MouseEvent): void {
    if (!(e.target as Element).closest('button')) return;
    e.preventDefault();
    focus();
  }
</script>

<div bind:this={el} bind:clientHeight={height} class="list scroll" role="grid" tabindex="0" aria-label={label} aria-rowcount={count}
  aria-activedescendant={active} aria-multiselectable={multiselectable} onscroll={() => (top = el.scrollTop)} {onkeydown} {onmousedown}>
  <div class="space" role="presentation" style="height:{rows * rowHeight}px">
    {#each indices as i (key(i))}{@render row(i, i * rowHeight)}{/each}
  </div>
</div>

<style>
  .list { position: relative; height: 100%; overflow: hidden auto; overflow-anchor: none; }
  .list:focus-visible { outline: none; }
  .space { position: relative; contain: layout style; }
</style>
