<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // The one question everybody can answer. Everything else is looked up.
  import Field from '$lib/components/form/Field.svelte';
  import Mark from '$lib/components/Mark.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { INBOX, router } from '$lib/state/router.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { domainOf } from '$lib/util/address';
  import { sentence } from '$lib/util/signin';
  import Step from './Step.svelte';
  import Way from './Way.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';

  let { setup }: { setup: Setup } = $props();

  const step = $derived(setup.step);
  const welcome = $derived(setup.first && setup.added.length === 0);
  const looking = $derived(step.name === 'looking');
  const lost = $derived(step.name === 'lost' ? step : null);
  const note = $derived(setup.note);
  const domain = $derived(setup.email ? domainOf(setup.email) : '');
  /** Nobody knows the domain, so asking again is the last thing that helps. */
  const nothing = $derived(lost !== null && lost.error === null);
  /** The provider lets no other program in. Neither asking again nor entering servers changes that. */
  const closed = $derived(lost?.error?.kind === 'unsupported');
  let form: HTMLFormElement;
  let proxy = $state(false);

  /** It was tried and works, so the search can go on. */
  async function again(saved: Promise<void>): Promise<void> {
    const from = setup.step;
    try { await saved; } catch (e) { return toasts.error(e); }
    if (setup.step === from) void setup.start();
  }

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    if (nothing) setup.byHand();
    else if (closed) another();
    else void setup.start();
  }
  /** The field is ready for another address, and says so by being selected. */
  function another(): void {
    form.querySelector('input')?.focus();
    form.querySelector('input')?.select();
  }
</script>

{#snippet mark()}{#if welcome}<Mark size={44} />{/if}{/snippet}

<Step
  title={welcome ? t('setup.welcomeToPostrider') : setup.added.length > 0 ? t('action.addAnotherAccount') : t('setup.addAnAccount')}
  lead={welcome ? t('setup.postriderBringsAllYourMailboxesInto') : t('setup.enterTheAddressPostriderFindsOut')}
  onback={setup.canGoBack && !looking ? () => setup.back() : null} part={looking ? 'looking' : 'address'} {mark}>
  <form novalidate onsubmit={submit} bind:this={form}>
    <Field label={t('setup.emailAddress')} inputmode="email" autocomplete="email" placeholder="name@example.com" autofocus disabled={looking} value={setup.typed} onchange={(v) => setup.setAddress(v)}
      error={note?.type === 'invalid' ? t('setup.enterTheWholeAddressLikeName') : null} />

    {#if looking}
      <Waiting text={t('setup.lookingUpHowToConnectTo', { domain })} slow={t('setup.someServersTakeTheirTimeTo')} />
    {:else if note?.type === 'exists'}
      {const account = $derived(note.account)}
      <div role="status"><Notice icon="info">
        {t('setup.youHaveAlreadyAddedEmail', { email: account.email })}
        {#snippet actions()}
          <button type="button" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>{t('setup.openItsInbox')}</button>
          <button type="button" onclick={() => router.settings('accounts')}>{t('common.settings')}</button>
        {/snippet}
      </Notice></div>
    {:else if note?.type === 'meant'}
      {const meant = $derived(note.email)}
      <div role="status"><Notice icon="info">
        <T k="setup.didYouMeanIfTheAddress" values={{ email: meant }} />
        {#snippet actions()}<button type="button" onclick={() => { setup.setAddress(meant); void setup.start(); }}>{t('setup.yesUseThat')}</button>{/snippet}
      </Notice></div>
    {:else if note?.type === 'short'}
      <div role="status"><Notice icon="info">
        <T k="setup.hasNoEndingLikeComIf" values={{ domain: note.domain }} />
      </Notice></div>
    {:else if nothing}
      <div role="status"><Notice icon="search">
        <T k="setup.noSettingsFoundForCheckThe" values={{ domain }} />
      </Notice></div>
    {:else if closed}
      <div role="status"><Notice icon="info">
        <T k="setup.itsMailCanOnlyBeRead" values={{ why: sentence(lost?.error?.message ?? '') }} />
      </Notice></div>
    {:else if lost?.error}
      {const error = $derived(lost.error)}
      <div role="status"><Notice icon={error.kind === 'network' ? 'offline' : 'warning'} tone="warn">
        <b>{error.kind === 'network' ? t('setup.postriderCannotLookItUpRight') : error.kind === 'timeout' ? t('setup.noAnswerCameInTime') : t('setup.theSearchDidNotWork')}</b> {sentence(error.message)}
        {#snippet actions()}
          {#if error.kind === 'network' || error.kind === 'timeout'}<button type="button" onclick={() => (proxy = true)}>{t('setup.proxySettings')}</button>{/if}
          {#if error.detail}<button type="button" onclick={() => toasts.error(error)}>{t('common.details')}</button>{/if}
        {/snippet}
      </Notice></div>
    {/if}

    <div class="buttons">
      {#if looking}
        <button type="button" class="btn" onclick={() => setup.back()}>{t('common.cancel')}</button>
      {:else if nothing}
        <button class="btn primary">{t('setup.setUpByHand')}</button>
        <button type="button" class="btn" onclick={() => setup.start()}>{t('setup.searchAgain')}</button>
      {:else if closed}
        <button class="btn primary">{t('setup.enterAnotherAddress')}</button>
      {:else}
        <button class="btn primary">{lost ? t('common.tryAgain') : t('common.continue')}</button>
      {/if}
    </div>
  </form>

  {#if !looking}
    <section aria-label={t('setup.otherWaysToBegin')}>
      <!-- The big button does that already where nothing was found. -->
      {#if !nothing}<Way title={t('setup.chooseTheServersYourself')} note={t('setup.protocolServerPortAndEncryption')} onclick={() => setup.byHand()} />{/if}
      <Way title={t('setup.protonMailWithBridge')} note={t('setup.protonNeedsItsOwnProgram')} onclick={() => setup.toBridge()} />
    </section>
  {/if}
</Step>

{#if proxy}
  {#await import('$lib/components/account/ProxyDialog.svelte') then { default: ProxyDialog }}<ProxyDialog onclose={() => (proxy = false)} onsave={(saved) => void again(saved)} />{/await}
{/if}

<style>
  form { display: grid; gap: 16px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  section { display: grid; margin-top: 6px; padding-top: 10px; border-top: 1px solid var(--line); }
</style>
