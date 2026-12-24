<script lang="ts">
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
    toasts.show(next === null ? 'The passphrase is removed' : mode === 'set' ? 'Your mail is protected by the passphrase now' : 'The passphrase is changed');
    return true;
  }
  async function choose(passphrase: string): Promise<void> {
    busy = true;
    error = null;
    try {
      if (await put(passphrase)) return gone ? undefined : onclose();
      // Whoever has left believes that it is done.
      if (gone) toasts.show('The passphrase was not changed: the present one was not right', { error: true });
    } catch (e) {
      error = RpcError.from(e);
      if (gone) toasts.error({ ...error, message: `The passphrase was not ${mode === 'set' ? 'set' : 'changed'}. ${error.message}` });
    } finally {
      busy = false;
    }
    await tick();
    field?.focus();
  }
</script>

{#snippet present()}
  <SecretField bind:this={field} label="Present passphrase" bind:value={current} autofocus error={wrong ? 'That is not the passphrase. Try again.' : null} />
{/snippet}

{#if mode === 'remove'}
  <FormDialog title="Remove the passphrase" confirm="Remove" danger dirty={false} disabled={current === ''} onsubmit={() => put(null)} {onclose}>
    <p>The key to your mail goes back to the keychain of this computer. Whoever can use your user account can then open Postrider, and it no longer locks.</p>
    {@render present()}
  </FormDialog>
{:else}
  <Modal bind:this={window} title={mode === 'set' ? 'Set a passphrase' : 'Change the passphrase'} dirty={dirty && !busy} {onclose}>
    <div class="all" bind:this={fields} oninput={look}>
      <p>You enter it when Postrider starts, and whenever it is locked. Nobody can recover it, because it is the key to your mail. If you forget it, what exists only on this device is lost, and the rest has to be downloaded again from your servers.</p>
      {#if mode === 'change'}
        <!-- Enter goes on to the next field. -->
        <form onsubmit={(e) => { e.preventDefault(); fields?.querySelector<HTMLInputElement>('form + form input')?.focus(); }}>{@render present()}</form>
      {/if}
      <NewPassphrase confirm={busy ? 'One moment…' : mode === 'set' ? 'Set passphrase' : 'Change passphrase'} {busy} onchoose={choose} oncancel={() => window?.close()} />
      <Failure {error} />
    </div>
  </Modal>
{/if}

<style>
  .all { display: grid; gap: 14px; }
  .all > :global(.notice) { margin: 0; }
  p { color: var(--text-2); }
</style>
