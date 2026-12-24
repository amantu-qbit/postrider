<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Everything by hand, starting from what is known already.
  import Password from '$lib/components/account/Password.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import SendingPassword from '$lib/components/account/SendingPassword.svelte';
  import ServerForm from '$lib/components/account/ServerForm.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import { INBOX, router } from '$lib/state/router.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { providerName } from '$lib/util/provider';
  import type { Servers } from '$lib/util/servers';
  import { carry, fieldFor, secretLabel, type Secrets } from '$lib/util/signin';
  import Step from './Step.svelte';

  let { setup, secrets = $bindable() }: { setup: Setup; secrets: Secrets } = $props();

  const problem = $derived(setup.problem);
  const signIn = $derived(setup.signIn);
  const note = $derived(setup.note);
  const once = $derived(t('setup.ifTheAddressIsRightAs'));

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    void setup.submit(secrets);
  }
  function edit(servers: Servers): void {
    const { signIn: before, servers: { protocol } } = setup;
    setup.edit(servers);
    if (servers.protocol === protocol) carry(secrets, before, setup.signIn);
  }
</script>

{#snippet secret()}
  <Password label={secretLabel(signIn)} bind:value={secrets[fieldFor(signIn)]} {problem} disabled={setup.busy} autocomplete={signIn.type === 'password' ? 'current-password' : 'off'} />
{/snippet}

{#snippet sending()}
  <SendingPassword separate={setup.separate} bind:value={secrets.sending} {problem} disabled={setup.busy} onseparate={(on) => (setup.separate = on)} />
{/snippet}

{#snippet without()}<button type="button" class="btn" onclick={() => setup.withoutFilters(secrets)}>{t('setup.goOnWithoutFilters')}</button>{/snippet}

<Step title={t('setup.setUpByHand')} lead={t('setup.yourProviderListsTheseSettingsUsually')} onback={() => setup.back()} form>
  <form novalidate onsubmit={submit}>
    <Field label={t('setup.emailAddress')} inputmode="email" autocomplete="email" placeholder="name@example.com" disabled={setup.busy} value={setup.typed} onchange={(v) => setup.setAddress(v)}
      error={note === null ? null : note.type === 'invalid' ? t('setup.enterTheWholeAddressLikeName') : note.type === 'exists' ? t('setup.youHaveAlreadyAddedThisAccount')
        : note.type === 'meant' ? t('setup.didYouMeanEmailOnce', { email: note.email, once }) : t('setup.domainHasNoEndingLikeCom', { domain: note.domain, once })} />
    {#if note?.type === 'exists'}
      {const { account } = $derived(note)}
      <div class="answer"><button type="button" class="btn" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>{t('setup.openItsInbox')}</button></div>
    {:else if note?.type === 'meant'}
      {const { email } = $derived(note)}
      <div class="answer"><button type="button" class="btn" onclick={() => { setup.setAddress(email); void setup.submit(secrets); }}>{t('setup.yesUseThat')}</button></div>
    {/if}

    <ServerForm value={setup.servers} onchange={edit} errors={setup.errors} {problem} {without} disabled={setup.busy} {secret} {sending} />

    <!-- What is about a field stands there. -->
    {#if problem?.at === null}<Refusal {problem} actions={problem.part === 'filters' ? without : undefined} />{/if}
    {#if setup.busy}<Waiting text={t('setup.checkingTheConnection')} slow={t('setup.thisTakesLongerThanUsualThe')} />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>{signIn.type === 'oauth' ? t('setup.signInWithName', { name: providerName(signIn.provider) }) : setup.busy ? t('setup.signingIn') : t('setup.signIn')}</button>
      {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>{t('common.cancel')}</button>{/if}
    </div>
  </form>
</Step>

<style>
  form { display: grid; gap: 24px; }
  .answer { margin-top: -12px; }
  .buttons { display: flex; gap: 8px; }
</style>
