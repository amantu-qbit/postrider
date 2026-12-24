<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // Setting, changing and removing the passphrase. What is typed here goes to the engine and nowhere else.
  import Failure from '$lib/components/form/Failure.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import Modal from '$lib/components/form/Modal.svelte';
  import NewPassphrase from '$lib/components/NewPassphrase.svelte';
  import SecretField from '$lib/components/SecretField.svelte';
  import { RpcError } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { onDestroy, tick, untrack } from 'svelte';

  let { mode: what, onclose }: { mode: 'set' | 'change' | 'remove'; onclose: () => void } = $props();

  const mode = untrack(() => what);
  let gone = false;
  onDestroy(() => (gone = true));

  let current = $state('');
  let wrong = $state(false);
  let busy = $state(false);
  let error = $state.raw<RpcError | null>(null);
  let window = $state<Modal>();
  let field = $state<ReturnType<typeof SecretField>>();
  let fields = $state<HTMLElement>();
  let dirty = $state(false);
  const look = () => (dirty = [...fields!.querySelectorAll('input')].some((i) => i.value !== ''));

  /** Answers `false` if the present passphrase was not the right one. */
  async function put(next: string | null): Promise<boolean> {
    wrong = false;
    try {
      await app.setPassphrase(mode === 'set' ? null : current, next);
    } catch (e) {
      if (RpcError.from(e).kind !== 'auth') throw e;
      wrong = true;
      return false;
    }
    toasts.show(next === null ? t('security.thePassphraseIsRemoved') : mode === 'set' ? t('security.yourMailIsProtectedByThe') : t('security.thePassphraseIsChanged'));
    return true;
  }
  async function choose(passphrase: string): Promise<void> {
    busy = true;
    error = null;
    try {
      if (await put(passphrase)) return gone ? undefined : onclose();
      // Whoever has left believes that it is done.
      if (gone) toasts.show(t('security.thePassphraseWasNotChangedThe'), { error: true });
    } catch (e) {
      error = RpcError.from(e);
      if (gone) toasts.error({ ...error, message: mode === 'set' ? t('security.thePassphraseWasNotSetWhy', { why: engine(error.message) }) : t('security.thePassphraseWasNotChangedWhy', { why: engine(error.message) }) });
    } finally {
      busy = false;
    }
    await tick();
    field?.focus();
  }
</script>

{#snippet present()}
  <SecretField bind:this={field} label={t('security.presentPassphrase')} bind:value={current} autofocus error={wrong ? t('security.thatIsNotThePassphraseTry') : null} />
{/snippet}

{#if mode === 'remove'}
  <FormDialog title={t('security.removeThePassphrase')} confirm={t('common.remove')} danger dirty={false} disabled={current === ''} onsubmit={() => put(null)} {onclose}>
    <p>{t('security.theKeyToYourMailGoes')}</p>
    {@render present()}
  </FormDialog>
{:else}
  <Modal bind:this={window} title={mode === 'set' ? t('action.setAPassphrase') : t('security.changeThePassphrase')} dirty={dirty && !busy} {onclose}>
    <div class="all" bind:this={fields} oninput={look}>
      <p>{t('security.youEnterItWhenPostriderStarts')}</p>
      {#if mode === 'change'}
        <!-- Enter goes on to the next field. -->
        <form onsubmit={(e) => { e.preventDefault(); fields?.querySelector<HTMLInputElement>('form + form input')?.focus(); }}>{@render present()}</form>
      {/if}
      <NewPassphrase confirm={busy ? t('common.oneMoment') : mode === 'set' ? t('security.setPassphrase') : t('security.changePassphrase')} {busy} onchoose={choose} oncancel={() => window?.close()} />
      <Failure {error} />
    </div>
  </Modal>
{/if}

<style>
  .all { display: grid; gap: 14px; }
  .all > :global(.notice) { margin: 0; }
  p { color: var(--text-2); }
</style>
