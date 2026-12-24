<script lang="ts" generics="T">
  // A list that is usually short, and still easy to use when it is not.
  import SearchField from '$lib/components/form/SearchField.svelte';
  import { count } from '$lib/util/format';
  import type { Snippet } from 'svelte';

  interface Props {
    /** What is listed, e.g. "Senders". */
    label: string;
    items: readonly T[];
    key: (item: T) => string;
    /** What the field for searching looks at. */
    words: (item: T) => string;
    row: Snippet<[T]>;
  }
  let { label, items, key, words, row }: Props = $props();
  const FEW = 8;
  let text = $state('');
  let all = $state(false);
  const found = $derived(text.trim() ? items.filter((i) => words(i).toLowerCase().includes(text.trim().toLowerCase())) : items);
  const shown = $derived(all || text.trim() ? found : found.slice(0, FEW));
</script>

{#if items.length > FEW || text}
  <div class="find"><SearchField label="Find in: {label}" placeholder="Find" bind:value={text} /></div>
{/if}
<ul aria-label={label}>
  {#each shown as item (key(item))}<li>{@render row(item)}</li>{/each}
</ul>
{#if shown.length === 0}<p>Nothing here matches “{text.trim()}”.</p>{/if}
{#if shown.length < found.length}<button type="button" class="btn quiet" onclick={() => (all = true)}>Show all {count(found.length)}</button>{/if}

<style>
  .find { margin: 8px 0; }
  ul { margin: 0; padding: 0; list-style: none; }
  /* Thousands are rare, but they must not make the page slow. */
  li { content-visibility: auto; contain-intrinsic-height: auto 52px; }
  li + li { border-top: 1px solid var(--line); }
  p { padding: 14px 0; color: var(--text-3); }
  .btn { margin-top: 4px; }
</style>
