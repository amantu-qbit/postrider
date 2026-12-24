<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Messages in windows of their own, side by side at the bottom of the screen. The one used first
  // is at the right. How many fit is decided in `util/dock.ts`.
  import Icon from '$lib/components/Icon.svelte';
  import { shell } from '$lib/ipc/client';
  import { composers, loadComposer } from '$lib/state/composer.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { GAP, MARGIN } from '$lib/util/dock';
  import { drops } from '$lib/util/drops';
  import { onMount } from 'svelte';

  const layout = $derived(composers.layout);
  const folded = $derived(composers.docked.filter((c) => c.window === 'minimised'));
  /** Title bars there is no room for. */
  const rest = $derived(folded.slice(layout.bars));
  const left = $derived(composers.width - MARGIN - layout.open * (layout.window + GAP) - layout.bars * (layout.bar + GAP) - (rest.length > 0 ? 76 : 0));

  /**
   * With room to spare, every window keeps its place, folded or not. Without, those at the left would
   * cover the folders and the button for a new message. Title bars are low enough to be there.
   */
  const tight = $derived(left < 260);

  $effect(() => { void layout; composers.fit(); });
  // The engine locks after a while without input, and asks nobody. Not while that would cost something:
  // text that could not be stored so far, or a message that waits for its files.
  $effect(() => {
    if (!composers.pending) return;
    shell().active();
    const timer = setInterval(() => shell().active(), 20_000);
    return () => clearInterval(timer);
  });
  onMount(() => {
    // The first message should open as fast as all others, so the editor is fetched before it is needed.
    const idle = window.requestIdleCallback ?? ((run: () => void) => setTimeout(run, 1500));
    idle(() => void loadComposer());
    void composers.reopen();
    shell().onFileDrop?.((paths, x, y) => drops.paths(() => {
      const key = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-composer]')?.dataset.composer;
      const entry = composers.open.find((c) => String(c.key) === key);
      if (!entry) return;
      composers.activate(entry);
      entry.handle?.drop(paths, { x, y });
    }));
  });
</script>

<svelte:window bind:innerWidth={composers.width} />

<div class={['dock', { tight }]} style="--gap:{GAP}px;--margin:{MARGIN}px">
  {#if composers.modal}<div class="scrim"></div>{/if}
  {#each composers.docked as c (c.key)}
    <section class={['window', c.window]} style={c.window === 'normal' ? `width:${layout.window}px` : c.window === 'minimised' ? `width:${layout.bar}px` : undefined} hidden={rest.includes(c)} inert={composers.modal && c.window !== 'maximised'} {@attach toasts.keepOff(1)}>
      {#await loadComposer() then { default: Composer }}<Composer entry={c} />{/await}
    </section>
  {/each}
  {#if rest.length > 0}
    <button type="button" class="rest" {@attach toasts.keepOff(3)} aria-haspopup="menu" aria-label={t('compose.countMoreMessages', { count: rest.length })} onclick={(e) => floating.openMenu(e.currentTarget, t('compose.messages'), rest.map((c) => ({ label: c.title, icon: 'edit', run: () => composers.bring(c) })), 'end')}>{rest.length}<Icon name="up" size={15} /></button>
  {/if}
</div>

<style>
  /* Over the other messages as well, and under the large one. */
  .scrim { position: fixed; z-index: 1; inset: 0; background: var(--scrim); pointer-events: auto; }
  .dock { position: fixed; z-index: 45; inset-inline-end: var(--margin); bottom: 0; display: flex; flex-direction: row-reverse; align-items: flex-end; gap: var(--gap); pointer-events: none; }
  .window { min-width: 0; border: 1px solid var(--line-2); border-bottom: 0; border-radius: var(--r-3) var(--r-3) 0 0; background: var(--surface); box-shadow: var(--shadow-3); pointer-events: auto; animation: in 0.14s var(--ease); }
  .window[hidden] { display: none; }
  .window :global(header) { border-radius: calc(var(--r-3) - 1px) calc(var(--r-3) - 1px) 0 0; }
  .normal { height: min(560px, 100vh - 72px); }
  .minimised { height: 41px; box-shadow: var(--shadow-2); }
  .tight .minimised { order: 1; } .tight .rest { order: 2; }
  .maximised { position: fixed; z-index: 2; inset: 36px 48px; width: auto; max-width: 1100px; margin: 0 auto; border-bottom: 1px solid var(--line-2); border-radius: var(--r-3); }
  .rest { display: flex; align-items: center; justify-content: center; gap: 5px; width: 64px; height: 41px; border: 1px solid var(--line-2); border-bottom: 0; border-radius: var(--r-3) var(--r-3) 0 0; background: var(--sunken); font-weight: 600; box-shadow: var(--shadow-2); pointer-events: auto; }
  .rest:hover { background: var(--hover); }
  @media (max-width: 700px) { .maximised { inset: 8px; } }
  @keyframes in { from { opacity: 0; transform: translateY(14px); } }
</style>
