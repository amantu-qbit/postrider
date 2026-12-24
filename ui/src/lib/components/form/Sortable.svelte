<script lang="ts" generics="T">
  import { t } from '$lib/i18n/i18n.svelte';
  // A short list that people put in order: by dragging the handle, or with the arrow keys on it.
  import { onDestroy, tick, type Snippet } from 'svelte';
  import Icon from '../Icon.svelte';

  interface Props {
    label: string;
    items: readonly T[];
    key: (item: T) => number;
    /** What an entry is called when it is read aloud. */
    name: (item: T) => string;
    /** Called with the keys in their new order. Show it at once. */
    onsort: (keys: number[]) => void;
    row: Snippet<[item: T]>;
    /** A box for each entry, for those with much in them. */
    cards?: boolean;
    /** No handles, e.g. while an entry is being edited. */
    fixed?: boolean;
  }
  let { label, items, key, name, onsort, row, cards = false, fixed = false }: Props = $props();

  const id = $props.id();
  let list: HTMLUListElement;
  /** What was moved, and to where. It is said as long as it is true: the order may be refused. */
  let moved = $state.raw<{ key: number; to: number } | null>(null);
  const said = $derived.by(() => {
    const item = moved && items[moved.to];
    return moved && item && key(item) === moved.key ? t('app.nameIsNowNumberPositionOf', { name: name(item), position: moved.to + 1, count: items.length }) : '';
  });
  let drag = $state.raw<{ from: number; to: number; by: number; room: number } | null>(null);
  let drop = () => {};
  onDestroy(() => drop());

  function move(from: number, to: number): void {
    if (from === to || to < 0 || to >= items.length) return;
    const keys = items.map(key);
    keys.splice(to, 0, ...keys.splice(from, 1));
    moved = { key: key(items[from]!), to };
    onsort(keys);
    // The element was moved in the page, which takes the focus away from it.
    void tick().then(() => list.children[to]?.querySelector<HTMLElement>('.handle')?.focus());
  }
  function onkeydown(e: KeyboardEvent, at: number): void {
    const to = { ArrowUp: at - 1, ArrowDown: at + 1, Home: 0, End: items.length - 1 }[e.key];
    if (to === undefined || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    move(at, to);
  }

  // With pointer events and not with the drag and drop of the browser: that one does not work on Windows
  // while the shell listens for files dropped onto the window.
  function grab(e: PointerEvent & { currentTarget: HTMLElement }, from: number): void {
    if (e.button !== 0 || items.length < 2) return;
    const handle: HTMLElement = e.currentTarget;
    const keys = items.map(key);
    const rows = [...list.children].map((r) => r.getBoundingClientRect());
    const own = rows[from]!;
    const room = own.height + (rows[1]!.top - rows[0]!.bottom);
    const scroller = list.closest('.scroll');
    const start = e.clientY + (scroller?.scrollTop ?? 0);
    let y = e.clientY;
    let frame = 0;
    const follow = () => {
      const by = y + (scroller?.scrollTop ?? 0) - start;
      const middle = (i: number) => (rows[i]!.top + rows[i]!.bottom) / 2;
      let to = from;
      while (to + 1 < rows.length && own.bottom + by > middle(to + 1)) to++;
      while (to > 0 && to <= from && own.top + by < middle(to - 1)) to--;
      drag = { from, to, by, room };
    };
    const scroll = () => {
      const box = scroller?.getBoundingClientRect();
      const near = box ? (y < box.top + 40 ? -8 : y > box.bottom - 40 ? 8 : 0) : 0;
      if (near) { scroller!.scrollTop += near; follow(); }
      frame = requestAnimationFrame(scroll);
    };
    const stop = new AbortController();
    const end = (done: boolean) => {
      stop.abort();
      cancelAnimationFrame(frame);
      const d = drag;
      drag = null;
      // Something else may have changed the list meanwhile. The places are those of another one then.
      if (done && d && keys.length === items.length && items.every((i, at) => key(i) === keys[at])) move(d.from, d.to);
    };
    drop = () => end(false);
    handle.setPointerCapture(e.pointerId);
    handle.addEventListener('pointermove', (m) => { y = m.clientY; follow(); }, { signal: stop.signal });
    handle.addEventListener('pointerup', () => end(true), { signal: stop.signal });
    // If the row itself is taken away, only the document hears of it.
    document.addEventListener('lostpointercapture', () => end(false), { signal: stop.signal });
    window.addEventListener('keydown', (k) => { if (k.key === 'Escape') { k.preventDefault(); k.stopPropagation(); end(false); } }, { signal: stop.signal, capture: true });
    frame = requestAnimationFrame(scroll);
  }

  /** While something is dragged, the rows between its old and its new place make room. */
  function offset(i: number): number {
    if (!drag) return 0;
    if (i === drag.from) return drag.by;
    if (i > drag.from && i <= drag.to) return -drag.room;
    return i < drag.from && i >= drag.to ? drag.room : 0;
  }
</script>

<ul bind:this={list} aria-label={label} class={{ dragging: drag, cards }}>
  {#each items as item, i (key(item))}
    <li class={{ held: drag?.from === i }} style:transform={drag ? `translateY(${offset(i)}px)` : undefined}>
      <button type="button" class="handle" aria-label={t('app.moveNamePositionOfCount', { name: name(item), position: i + 1, count: items.length })} aria-describedby="{id}-how" title={t('app.dragOrUseTheArrowKeys')} disabled={fixed || items.length < 2}
        onpointerdown={(e) => grab(e, i)} onkeydown={(e) => onkeydown(e, i)}><Icon name="drag" size={16} /></button>
      {@render row(item)}
    </li>
  {/each}
</ul>
<span class="visually-hidden" id="{id}-how">{t('app.theArrowKeysMoveItUp')}</span>
<span class="visually-hidden" role="status">{said}</span>

<style>
  ul { margin: 0; padding: 0; list-style: none; }
  li { position: relative; display: flex; align-items: flex-start; gap: 6px; background: var(--surface); }
  ul:not(.cards) li + li { border-top: 1px solid var(--line); }
  .cards { display: grid; gap: 12px; }
  .cards li { padding: 0 16px; border: 1px solid var(--line); border-radius: var(--r-3); }
  .dragging li { transition: transform 0.14s var(--ease); }
  .dragging .held { z-index: 1; border-radius: var(--r-2); box-shadow: var(--shadow-2); transition: none; }
  .dragging, .dragging .handle { user-select: none; cursor: grabbing; }
  .handle { display: grid; place-items: center; flex: none; width: 24px; height: 32px; margin-block: 11px 0; margin-inline: -7px 0; border-radius: var(--r-1); color: var(--text-3); cursor: grab; touch-action: none; }
  .handle:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  .handle:disabled { visibility: hidden; }
</style>
