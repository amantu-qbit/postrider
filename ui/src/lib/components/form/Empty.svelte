<script lang="ts">
  // On a page that is nothing but a list, while there is nothing in it.
  import type { Snippet } from 'svelte';
  import Icon from '../Icon.svelte';
  import type { IconName } from '../icons.gen';

  let { icon, children }: { icon: IconName; children: Snippet } = $props();
</script>

<div><Icon name={icon} size={26} />{@render children()}</div>

<style>
  div { display: grid; justify-items: center; gap: 12px; margin-top: 8px; padding: 48px 16px; border: 1px dashed var(--line-2); border-radius: var(--r-3); color: var(--text-2); text-align: center; }
  div > :global(svg) { color: var(--text-3); }
</style>
