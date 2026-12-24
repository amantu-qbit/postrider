<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // What went wrong, in our words, with those of the server behind a button.
  import type { RpcError } from '$lib/ipc/client';
  import { dialogs } from '$lib/state/ui.svelte';
  import type { Snippet } from 'svelte';
  import Notice from '../Notice.svelte';

  interface Props {
    error: RpcError | null;
    /** What did not work, where that is not clear from the place. A sentence. */
    what?: string;
    /** Buttons for what may help. */
    children?: Snippet;
  }
  let { error, what, children }: Props = $props();
</script>

{#if error}
  {const { message, detail } = $derived(error)}
  <Notice icon="warning" tone="danger">{#if what}{what}{' '}{/if}{engine(message)}
    {#snippet actions()}
      {#if detail}<button type="button" onclick={() => dialogs.tell(t('app.theServerSaid'), detail)}>{t('common.details')}</button>{/if}
      {@render children?.()}
    {/snippet}
  </Notice>
{/if}
