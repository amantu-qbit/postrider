<script lang="ts">
  // A problem that belongs to none of the fields on the page.
  import Icon from '$lib/components/Icon.svelte';
  import type { Problem } from '$lib/util/signin';
  import type { Snippet } from 'svelte';
  import Reasons from './Reasons.svelte';

  let { problem, actions }: { problem: Problem; actions?: Snippet } = $props();
  // Whoever closed the page in the browser knows that already, and needs no alarm.
  const calm = $derived(problem.kind === 'cancelled');
</script>

<div class={['refusal', { calm }]} role={calm ? 'status' : 'alert'}>
  <Icon name={calm ? 'info' : 'warning'} size={18} />
  <div class="text">
    <b>{problem.text}</b>
    <Reasons {problem} />
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
</div>

<style>
  /* The margin is for the button that follows. */
  .refusal { display: flex; gap: 12px; scroll-margin-block: 24px 96px; padding: 12px 14px; border-radius: var(--r-2); background: var(--danger-soft); }
  .refusal > :global(svg) { margin-top: 1px; color: var(--danger); }
  .calm { background: var(--sunken); }
  .calm > :global(svg) { color: var(--text-2); }
  .text { flex: 1; min-width: 0; display: grid; gap: 6px; }
  b { font-weight: 600; line-height: 1.45; overflow-wrap: anywhere; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
</style>
