<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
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
    error = failed.kind === 'auth' ? t('app.thatIsNotThePassphraseTry') : engine(failed.message);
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
      title: t('app.eraseThisDeviceAndStartOver'),
      text: `${lead}\n\n${t('app.mailOnYourServersStaysAs')}`,
      confirm: t('app.eraseAndStartOver'), danger: true,
    });
    const failed = sure ? await run(() => app.reset()) : null;
    if (failed) toasts.error(failed);
  }
</script>

{#snippet again(result: string)}
  <button type="button" class="btn primary" disabled={busy} onclick={retry}>{busy ? t('app.trying') : t('common.tryAgain')}</button>
  <p class="result" role="status">{same ? result : ''}</p>
{/snippet}

<main {@attach keepPlace}>
  <div class="card">
    <Mark size={52} />
    {#if app.phase === 'locked'}
      <h1>{t('app.yourMailIsLocked')}</h1>
      <form onsubmit={unlock}>
        <SecretField bind:this={field} label={t('app.passphrase')} bind:value={passphrase} {error} autofocus />
        <button class="btn primary" disabled={busy || !passphrase}>{busy ? t('app.unlocking') : t('app.unlock')}</button>
      </form>
      <button type="button" class="text" onclick={() => reset(t('app.nobodyCanRecoverAForgottenPassphrase'))}>{t('app.iHaveForgottenIt')}</button>
    {:else if app.phase === 'needs_passphrase'}
      <h1>{t('app.chooseAPassphrase')}</h1>
      <p>{t('app.thisComputerHasNoKeychainWhere')}</p>
      <NewPassphrase confirm={busy ? t('common.oneMoment') : t('common.continue')} {busy} onchoose={async (p) => { const failed = await run(() => app.setPassphrase(null, p)); if (failed) toasts.error(failed); }} />
    {:else if app.phase === 'key_missing'}
      <h1>{t('app.theKeyToYourMailIs')}</h1>
      <p>{t('app.yourMailIsOnThisDevice')}</p>
      {@render again(t('app.postriderHasJustTriedAgainThe'))}
      <button type="button" class="text" onclick={() => reset(t('app.withoutTheKeyTheMailOn'))}>{t('app.theKeyIsGone')}</button>
    {:else}
      <h1>{t('app.theMailOnThisDeviceIs')}</h1>
      <p>{t('app.theDatabaseCannotBeReadFor')}</p>
      {@render again(t('app.postriderHasJustTriedAgainThe2'))}
      <button type="button" class="text" onclick={() => reset(t('app.everythingOnThisDeviceIsErased'))}>{t('app.startOver')}</button>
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
  .text { padding: 4px 8px; border-radius: var(--r-1); font-size: 12.5px; color: var(--text-3); text-decoration: underline; text-underline-offset: 2px; }
  .text:hover { background: var(--hover); }
</style>
