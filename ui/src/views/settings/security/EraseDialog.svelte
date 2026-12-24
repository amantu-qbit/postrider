<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // The last question before everything on this device is gone.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import { rpc, startAnew } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { list } from '$lib/state/list.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { router } from '$lib/state/router.svelte';
  import { selection, toasts } from '$lib/state/ui.svelte';

  let { onclose }: { onclose: () => void } = $props();
  const WORD = $derived(t('security.wordToErase'));
  let word = $state('');
  /** However it is written in this language, and however the keyboard makes its accents. */
  const plain = (s: string): string => s.trim().normalize('NFKC').toLowerCase();

  // How much exists only here changes with every message that arrives, and nobody says so.
  const lost = loaded(async () => {
    const [keys] = await Promise.all([rpc('keys.list'), app.reload()]);
    return { messages: app.accounts.reduce((n, a) => n + a.only_here, 0), keys: keys.filter((k) => k.private).length };
  });
  const onlyHere = $derived(lost.value?.messages ?? 0);
  const own = $derived(lost.value?.keys ?? 0);

  async function erase(): Promise<void> {
    await app.reset();
    list.clear();
    selection.clear();
    toasts.clear();
    router.go({ page: 'add_account' }, true);
    if (!__DEMO__) startAnew();
  }
</script>

{#snippet b(text: string)}<b>{text}</b>{/snippet}

<FormDialog title={t('security.eraseThisDevice2')} confirm={t('security.eraseEverything')} danger dirty={false} disabled={plain(word) !== plain(WORD) || (lost.value === null && !lost.error)} onsubmit={erase} {onclose}>
  <p><T k="security.allMailAndAttachmentsThatAre" {b} /></p>
  <LoadError what={t('security.whatExistsOnlyOnThisDevice')} of={lost} />
  {#if onlyHere || own}
    <ul>
      {#if onlyHere}<li>{t('security.countMessagesExistOnlyHereAnd', { count: onlyHere })}</li>{/if}
      {#if own}<li>{t('security.yourCountEncryptionKeysAreLost', { count: own })}</li>{/if}
    </ul>
  {/if}
  <p>{t('security.nothingChangesOnYourMailServers')}</p>
  <Field label={t('security.typeWordToConfirm', { word: WORD })} bind:value={word} autofocus />
</FormDialog>

<style>
  p, li { color: var(--text-2); }
  b { font-weight: 650; color: var(--text); }
  ul { display: grid; gap: 6px; margin: 0; padding-block: 12px; padding-inline: 32px 14px; border-radius: var(--r-2); background: var(--danger-soft); }
  li { color: var(--danger); }
</style>
