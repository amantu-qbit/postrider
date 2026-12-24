<script lang="ts">
  // What a server said about the field right above, and what usually helps. Below the field itself, a port for
  // example, there would be no room for it, and at the end of the form nobody would see it.
  import type { Problem } from '$lib/util/signin';
  import type { Snippet } from 'svelte';
  import Reasons from './Reasons.svelte';

  /** `id`: the field names it as what says what is wrong. */
  let { id, problem, actions }: { id: string; problem: Problem; actions?: Snippet } = $props();
</script>

<div {id} class="blame" role="alert">
  <b>{problem.text}</b>
  <Reasons {problem} />
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</div>

<style>
  .blame { display: grid; gap: 6px; margin-top: -4px; font-size: 12.5px; line-height: 1.45; color: var(--text-2); scroll-margin-block: 24px; }
  b { font-weight: 500; color: var(--danger); overflow-wrap: anywhere; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
</style>
