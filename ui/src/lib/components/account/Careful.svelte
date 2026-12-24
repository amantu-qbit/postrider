<script lang="ts">
  // A button that answers a question. It sleeps for a moment: the page before may have had one in the same
  // place, and the second click of a double click must not answer what nobody has read yet.
  import type { Snippet } from 'svelte';

  let { primary = false, disabled = false, onclick, children }: { primary?: boolean; disabled?: boolean; onclick: () => void; children: Snippet } = $props();
  let awake = $state(false);
  $effect(() => {
    const timer = setTimeout(() => (awake = true), 600);
    return () => clearTimeout(timer);
  });
</script>

<button type="button" class={['btn', { primary }]} disabled={disabled || !awake} {onclick}>{@render children()}</button>

<style>
  button { transition: opacity 0.2s var(--ease), background-color 0.12s var(--ease), border-color 0.12s var(--ease); }
</style>
