<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A window over the page for one task. However it is closed, it asks before input is lost.
  import { discard, holdWhile } from '$lib/state/unsaved.svelte';
  import { composing } from '$lib/util/events';
  import { modal } from '$lib/util/focus';
  import type { Snippet } from 'svelte';
  import IconButton from '../IconButton.svelte';

  interface Props {
    title: string;
    /** Something was entered that closing would throw away. */
    dirty?: boolean;
    wide?: boolean;
    /** One step back within the window. Answers `false` if there is none, and it closes. */
    onback?: () => boolean;
    onclose: () => void;
    children: Snippet;
  }
  let { title, dirty = false, wide = false, onback, onclose, children }: Props = $props();
  const id = $props.id();
  holdWhile(() => dirty);

  export async function close(): Promise<void> {
    if (!onback?.() && (!dirty || (await discard()))) onclose();
  }
  /** Selecting text and letting go outside is not a click outside. */
  let outside = false;
</script>

<!-- Escape is handled as a key: the browser lets `cancel` be refused only once. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog {@attach modal} class={{ wide }} aria-labelledby={id} oncancel={(e) => { if (e.target === e.currentTarget) { e.preventDefault(); void close(); } }}
  onkeydown={(e) => { e.stopPropagation(); if (e.key === 'Escape' && !composing(e)) { e.preventDefault(); void close(); } }}
  onpointerdown={(e) => (outside = e.target === e.currentTarget)} onclick={(e) => { if (outside && e.target === e.currentTarget) void close(); }}>
  <header><h2 {id}>{title}</h2><IconButton small icon="close" label={t('common.close')} onclick={close} /></header>
  <div class="scroll body">{@render children()}</div>
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 32px)); max-height: calc(100vh - 40px); padding: 0; border: 1px solid var(--line); border-radius: var(--r-3);
    background: var(--raised); color: var(--text); box-shadow: var(--shadow-3); overflow: hidden;
  }
  dialog[open] { display: flex; flex-direction: column; }
  dialog::backdrop { background: var(--scrim); }
  .wide { width: min(640px, calc(100vw - 32px)); }
  header { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex: none; padding-block: 20px 10px; padding-inline: 24px 16px; }
  h2 { font-size: 18px; font-weight: 600; line-height: 1.3; overflow-wrap: anywhere; }
  .body { padding: 2px 24px 22px; }
  /* What ends the form stays in sight, however long it is. It never covers what has the focus, nor the line below that. */
  .body:has(> :global(form > .buttons)) { scroll-padding-bottom: 96px; }
  .body > :global(form > .buttons) { position: sticky; bottom: -22px; z-index: 1; margin: 0 -24px -22px; padding: 12px 24px 22px; background: var(--raised); }
</style>
