<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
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
  const copy = (text: string) => navigator.clipboard.writeText(text).then(() => toasts.show(t('common.addressCopied')), (e: unknown) => toasts.error(e));
</script>

<Waiting text={url ? t('connection.waitingForName', { name }) : t('connection.openingYourBrowser')} slow={t('connection.takeYourTime')} />
{#if url}
  {const page = $derived(url)}
  <Frame label={t('connection.ifNoPageHasOpenedCopy')}>
    {#snippet children(id, note)}
      <span class="address">
        <input {id} class="field" readonly value={page} aria-describedby={note} onfocus={(e) => e.currentTarget.select()} />
        <IconButton icon="copy" label={t('connection.copyTheAddress')} small onclick={() => copy(page)} />
      </span>
    {/snippet}
  </Frame>
{/if}
<div class="actions">
  {#if url}{const page = $derived(url)}<button type="button" class="btn" onclick={() => openLink(page)}><Icon name="external" size={15} />{t('connection.openThePageAgain')}</button>{/if}
  {@render actions?.()}
</div>

<style>
  .address { position: relative; display: block; }
  .field { padding-inline-end: 42px; font: 12px var(--mono); text-overflow: ellipsis; }
  .address :global(button) { position: absolute; inset-inline-end: 4px; top: 3px; }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
