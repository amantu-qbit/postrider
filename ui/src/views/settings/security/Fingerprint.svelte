<script lang="ts">
  // In groups of four, so that two people can compare it by reading it out.
  import { groups } from '$lib/util/keys';
  let { value }: { value: string } = $props();
  const parts = $derived(groups(value));
</script>

<code style:--columns={parts.length > 10 ? 8 : 5}>{#each parts as g, i (i)}<span>{g}</span>{' '}{/each}</code>

<style>
  code { display: inline-grid; grid-template-columns: repeat(var(--columns), auto); gap: 5px 12px; padding: 10px 14px; border-radius: var(--r-1); background: var(--sunken); font-family: var(--mono); font-size: 13.5px; letter-spacing: 0.04em; }
  @media (max-width: 520px) { code { grid-template-columns: repeat(4, auto); } }
</style>
