<!--
  A text with something in it that is not text. In the catalogue: `Sign in as <b>{email}</b>, or <other>choose another</other>.`
  <T k="…" values={{ email }}>{#snippet other(text)}<button type="button" onclick={…}>{text}</button>{/snippet}</T>
  `<b>` needs no snippet. The content of a tag comes with its values filled in, as text: nothing here can insert HTML.
-->
<script lang="ts">
  import type { Snippet } from 'svelte';
  import { fill, pattern, type Key, type Values } from './i18n.svelte';
  import { split } from './rich';

  let { k, values = {}, children: _, ...tags }: { k: Key; values?: Values; children?: Snippet } & Record<string, Snippet<[string]> | unknown> = $props();
  const parts = $derived(split(pattern(k, values.count)).map((p) => ({ tag: p.tag, text: fill(p.text, values), show: p.tag === null ? undefined : (tags[p.tag] as Snippet<[string]> | undefined) })));
</script>

{#each parts as p, i (i)}{#if p.show}{@render p.show(p.text)}{:else if p.tag === 'b'}<b>{p.text}</b>{:else}{p.text}{/if}{/each}
