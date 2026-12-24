<script lang="ts">
  // A titled group of settings.
  import type { Snippet } from 'svelte';

  let { title, text, level = 2, actions, children }: { title: string; text?: string; /** 3 inside of a part that has a heading itself. */ level?: 2 | 3; actions?: Snippet; children?: Snippet } = $props();
  const id = $props.id();
</script>

<section aria-labelledby={id}>
  <header><svelte:element this={`h${level}`} {id} class="title">{title}</svelte:element>{#if actions}<div class="actions">{@render actions()}</div>{/if}</header>
  {#if text}<p>{text}</p>{/if}
  {#if children}<div class="rows">{@render children()}</div>{/if}
</section>

<style>
  section { margin-bottom: 34px; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 34px; }
  .title { font-size: 15px; font-weight: 650; }
  .actions { display: flex; gap: 8px; }
  p { max-width: 62ch; margin-bottom: 6px; color: var(--text-2); }
  .rows { display: grid; grid-template-columns: minmax(0, 1fr); }
  .rows > :global(* + *) { border-top: 1px solid var(--line); }
</style>
