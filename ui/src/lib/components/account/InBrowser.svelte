<script lang="ts">
  // The user is signing in elsewhere. This waits, and helps if the browser does not play along.
  import { openLink } from '$lib/state/links';
  import { toasts } from '$lib/state/ui.svelte';
  import type { Snippet } from 'svelte';
  import Frame from '../form/Frame.svelte';
  import Icon from '../Icon.svelte';
  import IconButton from '../IconButton.svelte';
  import Waiting from './Waiting.svelte';

  /** `name`: of the provider. `url`: `null` until the page was opened. `actions` stand next to the button for opening it again. */
  let { name, url, actions }: { name: string; url: string | null; actions?: Snippet } = $props();
  const copy = (text: string) => navigator.clipboard.writeText(text).then(() => toasts.show('Address copied'), (e: unknown) => toasts.error(e));
</script>

<Waiting text={url ? `Waiting for ${name}.` : 'Opening your browser.'} slow="Take your time." />
{#if url}
  {const page = $derived(url)}
  <Frame label="If no page has opened, copy this address into your browser">
    {#snippet children(id, note)}
      <span class="address">
        <input {id} class="field" readonly value={page} aria-describedby={note} onfocus={(e) => e.currentTarget.select()} />
        <IconButton icon="copy" label="Copy the address" small onclick={() => copy(page)} />
      </span>
    {/snippet}
  </Frame>
{/if}
<div class="actions">
  {#if url}{const page = $derived(url)}<button type="button" class="btn" onclick={() => openLink(page)}><Icon name="external" size={15} />Open the page again</button>{/if}
  {@render actions?.()}
</div>

<style>
  .address { position: relative; display: block; }
  .field { padding-right: 42px; font: 12px var(--mono); text-overflow: ellipsis; }
  .address :global(button) { position: absolute; right: 4px; top: 3px; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
