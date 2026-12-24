<script lang="ts">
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
  import { plural } from '$lib/util/format';

  let { onclose }: { onclose: () => void } = $props();
  const WORD = 'erase';
  let word = $state('');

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

<FormDialog title="Erase this device?" confirm="Erase everything" danger dirty={false} disabled={word.trim().toLowerCase() !== WORD || (lost.value === null && !lost.error)} onsubmit={erase} {onclose}>
  <p>All mail and attachments that are stored here are deleted, along with your accounts, passwords, contacts, filters, templates and settings. <b>This cannot be undone.</b></p>
  <LoadError what="What exists only on this device" of={lost} />
  {#if onlyHere || own}
    <ul>
      {#if onlyHere}<li>{plural(onlyHere, 'message')} {onlyHere === 1 ? 'exists only here and is lost: a draft' : 'exist only here and are lost: drafts'}, mail that was not sent yet, or mail collected from a POP3 account.</li>{/if}
      {#if own}<li>{own === 1 ? 'Your encryption key is' : `Your ${own} encryption keys are`} lost. Without a backup, mail that was encrypted to {own === 1 ? 'it' : 'them'} can never be read again.</li>{/if}
    </ul>
  {/if}
  <p>Nothing changes on your mail servers: automatic replies go on, and the mail there is downloaded again when you add your accounts again.</p>
  <Field label="Type “{WORD}” to confirm" bind:value={word} autofocus />
</FormDialog>

<style>
  p, li { color: var(--text-2); }
  b { font-weight: 650; color: var(--text); }
  ul { display: grid; gap: 6px; margin: 0; padding: 12px 14px 12px 32px; border-radius: var(--r-2); background: var(--danger-soft); }
  li { color: var(--danger); }
</style>
