<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // All mail of an account as files: for another program, or before the account is removed.
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Progress from '$lib/components/Progress.svelte';
  import type { Account } from '$lib/ipc/client';
  import { exporting } from '$lib/state/export.svelte';
  import { sentences } from '$lib/util/format';
  import { standstill } from '$lib/util/waits';

  let { account }: { account: Account } = $props();
  const now = $derived(exporting.running);
  /** The one that is running is about this account, though perhaps only about one of its folders. */
  const mine = $derived(now?.account_id === account.id ? now : null);
  /** What is going on, how far it is, and why it waits. */
  const doing = $derived(mine && sentences(
    mine.total ? t('transfer.exportingWhatDoneOfTotalMessages', { what: mine.what, done: mine.done, total: mine.total }) : t('transfer.exportingWhat2', { what: mine.what }),
    mine.waits && standstill(mine.waits), t('transfer.youCanDoSomethingElseMeanwhile')));
  const hint = $derived(
    doing ? doing
    : now ? t('transfer.anotherExportIsRunningThisOne')
    : t('transfer.writesOneMboxFilePerFolder'),
  );
</script>

<Setting group label={t('transfer.takeYourMailWithYou')} {hint}>
  {#snippet children(id)}
    {#if mine}
      <div class="run"><Progress label={t('transfer.exportingWhat', { what: mine.what })} done={mine.done} total={mine.total} /></div>
      <button type="button" class="btn" disabled={mine.stopping} onclick={() => exporting.stop()}>{mine.stopping ? t('transfer.stopping') : t('common.stop')}</button>
    {:else}
      <button type="button" class="btn" aria-describedby={id} disabled={now !== null} onclick={() => exporting.start(account, null)}><Icon name="download" size={17} />{t('transfer.exportAllMail')}</button>
    {/if}
  {/snippet}
</Setting>

<style>
  .run { width: 120px; }
</style>
