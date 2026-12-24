<script lang="ts">
  import { language, t } from '$lib/i18n/i18n.svelte';
  import { toasts, type Toast } from '$lib/state/ui.svelte';
  import { giveBack, topmost } from '$lib/util/focus';
  import { standstill } from '$lib/util/waits';
  import Icon from './Icon.svelte';
  import { portal } from './Popover.svelte';
  import Progress from './Progress.svelte';

  let now = $state(Date.now());
  const counting = $derived(toasts.items.some((x) => x.until !== undefined));
  $effect(() => {
    if (!counting) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 250);
    return () => clearInterval(timer);
  });
  /** Seconds in which the action still works. */
  const left = (x: Toast) => (x.until === undefined ? null : Math.max(0, Math.ceil((x.until - now) / 1000)));

  /** Nothing outside of a dialog can be used or is read aloud, so while one is open they are shown inside of it. */
  const dialog = $derived(topmost());
  let stacks: HTMLElement[] = [];
  function stack(node: HTMLElement): () => void {
    stacks.push(node);
    const off = giveBack(node);
    return () => { off(); stacks = stacks.filter((s) => s !== node); };
  }
  toasts.busy = () => stacks.some((s) => s.matches(':is(:hover, :focus-within)'));

  /** How far they are from the edges of the window, and from what they do not cover. */
  const EDGE = 20, GAP = 8;
  let below = $state<HTMLElement>();
  let width = $state(0);
  let height = $state(0);
  /** How much higher they are, so that they are in nobody's way. */
  let lift = $state(0);

  /** The room they take where they would be without that. */
  function room(node: HTMLElement): { right: number; tall: number } | null {
    const shown = [...node.children] as HTMLElement[];
    const [first, last] = [shown[0], shown.at(-1)];
    return first && last ? { right: EDGE + Math.max(...shown.map((t) => t.offsetWidth)), tall: last.offsetTop + last.offsetHeight - first.offsetTop } : null;
  }
  /** The lowest place where they cover nothing of a message that is being written, or else as little as possible. */
  function lowest({ right, tall }: { right: number; tall: number }): number {
    const floor = height - EDGE;
    for (const least of [1, 2, 3]) {
      const boxes = [...toasts.around].filter(([, weight]) => weight >= least).map(([e]) => e.getBoundingClientRect()).filter((b) => b.height > 0 && (language.rtl ? width - b.right < right && width - b.left > EDGE : b.left < right && b.right > EDGE));
      const free = (at: number) => at - tall >= GAP && !boxes.some((b) => b.top < at + GAP && b.bottom > at - tall - GAP);
      const at = [floor, ...boxes.map((b) => b.top - GAP).filter((t) => t < floor)].sort((a, b) => b - a).find(free);
      if (at !== undefined) return floor - at;
    }
    return 0;
  }
  $effect(() => {
    void toasts.items;
    const size = below && !dialog ? room(below) : null;
    if (!size) return void (lift = 0);
    lift = lowest(size);
    // Windows open and grow, and conversations are scrolled, so what they do not cover can also come to them.
    // The document is named as the root, because in a frame of another site the margin has no effect otherwise.
    const top = height - EDGE - lift - size.tall;
    const watch = new IntersectionObserver((seen) => { if (seen.some((s) => s.isIntersecting)) lift = lowest(size); }, { root: document, rootMargin: language.rtl ? `${-top}px ${-EDGE}px ${-EDGE - lift}px ${size.right - width}px` : `${-top}px ${size.right - width}px ${-EDGE - lift}px ${-EDGE}px` });
    for (const e of toasts.around.keys()) watch.observe(e);
    return () => watch.disconnect();
  });
</script>

<svelte:window bind:innerWidth={width} bind:innerHeight={height} />

{#snippet all()}
  {#each toasts.items as x (x.id)}
    {const seconds = $derived(left(x))}
    {const progress = $derived(x.progress?.() ?? null)}
    <div class={['toast', { error: x.error }]}>
      <!-- Numbers that change all the time are not read aloud. -->
      <span>{x.text}{#if seconds}<span class="num" aria-hidden="true">{' '}{t('app.inSeconds', { count: seconds })}</span>{/if}{#if progress}{#if progress.total}<span class="num" aria-hidden="true">: {t('app.countOfTotal', { count: progress.done, total: progress.total })}</span>{/if}<Progress label={x.text} done={progress.done} total={progress.total} />{#if progress.waits}<span class="why">{standstill(progress.waits)}</span>{/if}{/if}</span>
      {#if x.also}
        <button type="button" class="action" onclick={() => { toasts.dismiss(x.id); x.also?.run(); }}>{x.also.label}</button>
      {/if}
      {#if x.action && seconds !== 0}
        <button type="button" class="action" onclick={() => { toasts.dismiss(x.id); x.action?.run(); }}>{x.action.label}</button>
      {/if}
      <button type="button" class="close" aria-label={t('app.dismiss')} onclick={() => toasts.dismiss(x.id)}><Icon name="close" size={16} /></button>
    </div>
  {/each}
{/snippet}

<!-- A press on a button must not take the keyboard out of what is being written. The first one is always there: what comes together with its frame is not read aloud. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div bind:this={below} class="stack" role="status" aria-live="polite" style="bottom:{EDGE + lift}px" onmousedown={(e) => e.preventDefault()} {@attach stack}>{#if !dialog}{@render all()}{/if}</div>
{#if dialog}
  {#key dialog}
    <!-- Read aloud like the first one. It has no role, because the dialog can have a status of its own. -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="stack" aria-live="polite" onmousedown={(e) => e.preventDefault()} {@attach portal} {@attach stack}>{@render all()}</div>
  {/key}
{/if}

<style>
  /* At the lower end of the box, and from its upper end down if they need more room than there is. */
  .stack { position: fixed; top: 8px; inset-inline-start: 20px; bottom: 20px; z-index: 80; display: flex; flex-direction: column; gap: 8px; align-items: flex-start; pointer-events: none; }
  .toast:first-child { margin-top: auto; }
  .toast {
    flex: none; display: flex; align-items: center; justify-content: end; gap: 0 6px; min-height: 44px; max-width: min(480px, calc(100vw - 40px)); padding-block: 6px; padding-inline: 16px 6px;
    border-radius: var(--r-2); background: #23262e; color: #f1f2f5; box-shadow: var(--shadow-2); pointer-events: auto; animation: in 0.16s var(--ease);
  }
  :global([data-theme='dark']) .toast { background: #e8eaef; color: #171a21; }
  .toast.error { background: var(--danger); color: var(--surface); }
  .toast > span { flex: 1 1 auto; min-width: 0; padding: 5px 0; overflow-wrap: anywhere; --bar: #adc2ff; }
  :global([data-theme='dark']) .toast > span { --bar: #1f43aa; }
  .toast > span > :global(.bar) { min-width: 200px; margin-top: 6px; }
  .why { display: block; margin-top: 5px; font-size: 0.93em; opacity: 0.85; }
  /* Where there is no room for two buttons beside the text, they are below it. */
  @media (max-width: 480px) {
    .toast:has(.action + .action) { flex-wrap: wrap; width: calc(100vw - 40px); }
    .toast:has(.action + .action) > span { flex-basis: 160px; }
  }
  .action { flex: none; height: 32px; padding: 0 12px; border-radius: var(--r-1); font-weight: 650; color: #adc2ff; }
  :global([data-theme='dark']) .toast:not(.error) .action { color: #1f43aa; }
  .error .action { color: inherit; text-decoration: underline; }
  .close { display: grid; flex: none; place-items: center; width: 32px; height: 32px; border-radius: var(--r-1); opacity: 0.75; }
  .action:hover, .close:hover { background: rgb(127 127 127 / 0.25); opacity: 1; }
  @keyframes in { from { opacity: 0; transform: translateY(8px); } }
</style>
