<script lang="ts">
  // Where a message is on its way out, above that message in its conversation.
  import { onMount } from 'svelte';
  import type { OutboxItem } from '$lib/ipc/client';
  import { composers } from '$lib/state/composer.svelte';
  import { planned } from '$lib/state/nav';
  import { choices, refused, stop, trouble } from '$lib/state/outbox';
  import { router } from '$lib/state/router.svelte';
  import { seen, takeBack } from '$lib/state/sending';
  import { dialogs, toasts } from '$lib/state/ui.svelte';
  import { fullDate } from '$lib/util/format';
  import Notice from './Notice.svelte';

  /** `message` is what it is shown above. */
  let { item, message }: { item: OutboxItem; message: number } = $props();
  const wrong = $derived(trouble(item));
  const can = $derived(choices(item));
  // What happens from now on is news again, also when it is the answer to a button in here.
  onMount(() => seen(item.id));
  /** A button that is pressed twice means it once. None is disabled meanwhile: it would lose the keyboard. */
  let busy = false;
  function run(work: () => Promise<void>): void {
    if (busy) return;
    busy = true;
    void work().finally(() => (busy = false));
  }
</script>

{#snippet ways(edit: string)}
  {#each can as c (c.label)}{#if c !== stop}<button type="button" onclick={() => run(() => c.run([item.id]))}>{c.label}</button>{/if}{/each}
  {#if can.includes(stop)}<button type="button" onclick={() => run(() => takeBack(item.id))}>{edit}</button>{/if}
{/snippet}

{#if wrong}
  <Notice icon="warning" tone={wrong.tone}><b>{wrong.title}.</b> {wrong.text}
    {#snippet actions()}
      {#if refused(item)}<button type="button" onclick={() => router.putRight(item.account_id)}>Fix</button>{/if}
      {#if item.state === 'sent'}<button type="button" onclick={() => run(() => composers.readdress(message, item.rejected.map((r) => r.email)).catch((e) => toasts.error(e)))}>Correct the address{item.rejected.length > 1 ? 'es' : ''}</button>{/if}
      {@render ways('Edit')}
      {#if item.error?.detail}<button type="button" onclick={() => dialogs.details(item.error!)}>Details</button>{/if}
    {/snippet}
  </Notice>
{:else if planned(item)}
  <Notice icon="scheduled">Will be sent on <b>{fullDate(item.send_at)}</b>.
    {#snippet actions()}{@render ways('Cancel and edit')}{/snippet}
  </Notice>
{:else}
  <Notice icon="sent">Sending…
    {#snippet actions()}{#if can.includes(stop)}<button type="button" onclick={() => run(() => takeBack(item.id))}>Undo</button>{/if}{/snippet}
  </Notice>
{/if}
