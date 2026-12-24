<script lang="ts">
  // What stands in front of the mail while the store cannot be opened, and the way past it.
  import Mark from '$lib/components/Mark.svelte';
  import NewPassphrase from '$lib/components/NewPassphrase.svelte';
  import SecretField from '$lib/components/SecretField.svelte';
  import { RpcError } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { dialogs, toasts } from '$lib/state/ui.svelte';
  import { keepPlace } from '$lib/util/focus';

  let passphrase = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let field = $state<ReturnType<typeof SecretField>>();

  async function run(work: () => Promise<void>): Promise<RpcError | null> {
    busy = true;
    error = null;
    try {
      await work();
      return null;
    } catch (e) {
      return RpcError.from(e);
    } finally {
      busy = false;
    }
  }
  async function unlock(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (busy || !passphrase) return;
    const failed = await run(() => app.unlock(passphrase));
    if (!failed) return;
    error = failed.kind === 'auth' ? 'That is not the passphrase. Try again.' : failed.message;
    field?.focus();
  }
  /** It was tried again, and nothing else on the page says that it did not help. */
  let same = $state(false);
  async function retry(): Promise<void> {
    const before = app.phase;
    same = false;
    const failed = await run(() => app.reload());
    if (failed) toasts.error(failed);
    else same = app.phase === before;
  }
  async function reset(lead: string): Promise<void> {
    const sure = await dialogs.confirm({
      title: 'Erase this device and start over?',
      text: `${lead}\n\nMail on your servers stays as it is and is downloaded again. What exists only here is lost for good: drafts that were not uploaded, mail collected from POP3 accounts, settings, and encryption keys without a backup.`,
      confirm: 'Erase and start over', danger: true,
    });
    const failed = sure ? await run(() => app.reset()) : null;
    if (failed) toasts.error(failed);
  }
</script>

{#snippet again(result: string)}
  <button type="button" class="btn primary" disabled={busy} onclick={retry}>{busy ? 'Trying…' : 'Try again'}</button>
  <p class="result" role="status">{same ? result : ''}</p>
{/snippet}

<main {@attach keepPlace}>
  <div class="card">
    <Mark size={52} />
    {#if app.phase === 'locked'}
      <h1>Your mail is locked</h1>
      <form onsubmit={unlock}>
        <SecretField bind:this={field} label="Passphrase" bind:value={passphrase} {error} autofocus />
        <button class="btn primary" disabled={busy || !passphrase}>{busy ? 'Unlocking…' : 'Unlock'}</button>
      </form>
      <button type="button" class="text" onclick={() => reset('Nobody can recover a forgotten passphrase, because it is the key to your mail.')}>I have forgotten it</button>
    {:else if app.phase === 'needs_passphrase'}
      <h1>Choose a passphrase</h1>
      <p>This computer has no keychain where Postrider could keep the key to your mail, so a passphrase protects it. You enter it when Postrider starts. Nobody can recover it for you.</p>
      <NewPassphrase confirm={busy ? 'One moment…' : 'Continue'} {busy} onchoose={async (p) => { const failed = await run(() => app.setPassphrase(null, p)); if (failed) toasts.error(failed); }} />
    {:else if app.phase === 'key_missing'}
      <h1>The key to your mail is missing</h1>
      <p>Your mail is on this device, but the keychain does not give out the key to it. The keychain may be locked, or it was reset, or this folder comes from another computer. Unlock the keychain and try again. Nothing has been changed.</p>
      {@render again('Postrider has just tried again. The keychain still does not give out the key.')}
      <button type="button" class="text" onclick={() => reset('Without the key, the mail on this device cannot be read by anybody.')}>The key is gone</button>
    {:else}
      <h1>The mail on this device is damaged</h1>
      <p>The database cannot be read, for example after a disk error. Your mail on the servers is not affected. If you have a backup of this computer, you can restore Postrider’s folder and try again.</p>
      {@render again('Postrider has just tried again. The database still cannot be read.')}
      <button type="button" class="text" onclick={() => reset('Everything on this device is erased.')}>Start over</button>
    {/if}
  </div>
</main>

<style>
  main { display: grid; place-items: center; height: 100%; padding: 24px; overflow: auto; }
  .card { display: grid; justify-items: center; gap: 14px; width: min(360px, 100%); text-align: center; }
  form { display: grid; gap: 14px; width: 100%; }
  h1 { margin-top: 6px; font-size: 20px; font-weight: 600; }
  p { color: var(--text-2); line-height: 1.55; }
  .card > .btn { width: 100%; }
  .result { color: var(--text); }
  .result:empty { display: none; }
  .text { padding: 4px 8px; border-radius: 6px; font-size: 12.5px; color: var(--text-3); text-decoration: underline; text-underline-offset: 2px; }
  .text:hover { background: var(--hover); }
</style>
