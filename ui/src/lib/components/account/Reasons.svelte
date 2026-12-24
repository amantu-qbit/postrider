<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // What a refusal usually means, and the words of the server for those who can use them.
  import type { Problem } from '$lib/util/signin';

  let { problem }: { problem: Problem } = $props();
</script>

{#if problem.reasons.length === 1}<p>{problem.reasons[0]}</p>
{:else if problem.reasons.length > 1}
  <ul>{#each problem.reasons as r (r)}<li>{r}</li>{/each}</ul>
{/if}
{#if problem.detail}
  <details><summary>{t('common.details')}</summary><p class="said selectable">{problem.detail}</p></details>
{/if}

<style>
  p, ul { margin: 0; line-height: 1.5; }
  ul { display: grid; gap: 4px; padding-inline-start: 18px; }
  li::marker { color: var(--text-3); }
  summary { width: fit-content; border-radius: 4px; font-weight: 600; }
  .said { margin-top: 4px; font: 12px/1.5 var(--mono); white-space: pre-line; overflow-wrap: anywhere; }
</style>
