<script lang="ts">
  // All mail of an account as files: for another program, or before the account is removed.
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Progress from '$lib/components/Progress.svelte';
  import type { Account } from '$lib/ipc/client';
  import { exporting } from '$lib/state/export.svelte';
  import { count } from '$lib/util/format';
  import { standstill } from '$lib/util/waits';

  let { account }: { account: Account } = $props();
  const now = $derived(exporting.running);
  /** The one that is running is about this account, though perhaps only about one of its folders. */
  const mine = $derived(now?.account_id === account.id ? now : null);
  const hint = $derived(
    mine ? `Exporting ${mine.what}${mine.total ? `: ${count(mine.done)} of ${count(mine.total)} messages` : ''}. ${mine.waits ? `${standstill(mine.waits)} ` : ''}You can do something else meanwhile.`
    : now ? 'Another export is running. This one can start when it is finished.'
    : 'Writes one mbox file per folder, a format that most mail programs can read. The files are not encrypted.',
  );
</script>

<Setting group label="Take your mail with you" {hint}>
  {#snippet children(id)}
    {#if mine}
      <div class="run"><Progress label="Exporting {mine.what}" done={mine.done} total={mine.total} /></div>
      <button type="button" class="btn" disabled={mine.stopping} onclick={() => exporting.stop()}>{mine.stopping ? 'Stopping…' : 'Stop'}</button>
    {:else}
      <button type="button" class="btn" aria-describedby={id} disabled={now !== null} onclick={() => exporting.start(account, null)}><Icon name="download" size={17} />Export all mail</button>
    {/if}
  {/snippet}
</Setting>

<style>
  .run { width: 120px; }
</style>
