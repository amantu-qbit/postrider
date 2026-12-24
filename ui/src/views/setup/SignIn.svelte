<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // Signing in the way that was found: a password of some kind, or the browser.
  import Password from '$lib/components/account/Password.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import SendingPassword from '$lib/components/account/SendingPassword.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { openLink } from '$lib/state/links';
  import type { Setup } from '$lib/state/setup.svelte';
  import { listed } from '$lib/util/format';
  import { providerName } from '$lib/util/provider';
  import { isLoopback, serversOf, usernameOf } from '$lib/util/servers';
  import { fieldFor, secretLabel, type Secrets } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Step from './Step.svelte';
  import Way from './Way.svelte';

  let { setup, secrets = $bindable() }: { setup: Setup; secrets: Secrets } = $props();

  const candidate = $derived(setup.candidate!);
  const signIn = $derived(candidate.config.sign_in);
  const field = $derived(fieldFor(signIn));
  const provider = $derived(signIn.type === 'oauth' ? signIn.provider : null);
  const others = $derived(setup.candidates.filter((c) => c !== candidate));
  const servers = $derived(serversOf(candidate.config));
  const names = $derived(listed(servers));
  /** A program like Proton Mail Bridge stands between here and the provider. */
  const local = $derived(servers.length > 0 && servers.every(isLoopback));
  /** A page that the browser opens. Nothing else can help here. */
  const help = $derived(/^https?:\/\//i.test(candidate.help_url ?? '') ? candidate.help_url : null);
  const helps = $derived({ password: t('setup.openTheHelpPage'), app_password: t('setup.createAnAppPassword'), api_token: t('setup.createAnApiToken'), oauth: t('setup.openTheHelpPage') }[signIn.type]);
  const username = $derived(usernameOf(candidate.config) ?? setup.email ?? '');
  /** Company servers want `DOMAIN\name` often enough to ask at once. */
  const exchange = $derived(candidate.config.incoming.protocol === 'ews');
  /** So does a hint that says what to enter there, as for one's own domain at iCloud. */
  const named = $derived(setup.named || exchange || /\buser name\b/i.test(candidate.hint ?? ''));
  const problem = $derived(setup.problem);
  /** It is about a server, which can only be changed in the form. */
  const elsewhere = $derived(problem !== null && problem.at !== 'password' && problem.at !== 'smtp_password');
  let form: HTMLFormElement;

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    void setup.submit(secrets);
  }
  async function askName(): Promise<void> {
    setup.named = true;
    await tick();
    const line = form.querySelector('input');
    line?.focus();
    line?.select();
  }
</script>

<Step title={t('setup.signInToProvider', { provider: setup.provider })} lead={setup.email} onback={() => setup.back()}>
  {#if signIn.type === 'app_password' || candidate.hint || help}
    <div class="hint">
      {#if signIn.type === 'app_password'}<p>{t('setup.anAppPasswordIsNotYour', { provider: setup.provider })}</p>{/if}
      {#if candidate.hint}<p>{engine(candidate.hint)}</p>{/if}
      {#if help}
        {const url = $derived(help)}
        <button type="button" class="btn" onclick={() => openLink(url)}><Icon name="external" size={15} />{helps}</button>
      {/if}
    </div>
  {/if}

  {#if problem && elsewhere}
    {#snippet fixes()}
      {#if problem.part === 'filters'}<button type="button" class="btn" onclick={() => setup.withoutFilters(secrets)}>{t('setup.goOnWithoutFilters')}</button>{/if}
      {#if problem.at}<button type="button" class="btn" onclick={() => setup.byHand()}>{t('setup.checkTheSettings')}</button>{/if}
    {/snippet}
    <Refusal {problem} actions={problem.part === 'filters' || problem.at ? fixes : undefined} />
  {/if}

  <form novalidate onsubmit={submit} bind:this={form}>
    {#if provider}
      <p>{const custom = $derived(provider.type === 'custom')}<T k="setup.yourBrowserOpensAPageOf" values={{ provider: providerName(provider) }}>{#snippet name(text: string)}{#if custom}<b class="selectable">{text}</b>{:else}{text}{/if}{/snippet}</T></p>
    {:else}
      {#if named}
        <Field label={t('common.userName')} autocomplete="username" value={setup.username ?? username} placeholder={username} disabled={setup.busy} hint={exchange ? t('setup.theAddressOrDomainName') : null} onchange={(v) => setup.setUsername(v)} />
      {:else}
        <!-- For the password store of the system: it wants to know whose password this is. -->
        <input class="visually-hidden" type="text" autocomplete="username" value={username} readonly tabindex="-1" aria-hidden="true" />
      {/if}
      <Password label={secretLabel(signIn)} bind:value={secrets[field]} {problem} autofocus disabled={setup.busy} autocomplete={signIn.type === 'password' ? 'current-password' : 'off'}
        hint={local ? t('setup.itGoesToAProgramOn') : servers.length > 0 ? t('setup.itIsSentOnlyToNames', { names }) : null} />
      {#if setup.separate && candidate.config.outgoing.protocol === 'smtp'}<SendingPassword separate bind:value={secrets.sending} {problem} disabled={setup.busy} onseparate={(on) => (setup.separate = on)} />{/if}
    {/if}

    {#if setup.busy}<Waiting text={local ? t('setup.connectingToTheProgramOnThis') : t('setup.connectingToName', { name: names || setup.provider })} slow={t('setup.thisTakesLongerThanUsualThe')} />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>
        {#if provider}<Icon name="external" size={15} />{t('setup.signInWithName', { name: providerName(provider) })}{:else}{setup.busy ? t('setup.signingIn') : t('setup.signIn')}{/if}
      </button>
      {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>{t('common.cancel')}</button>
      {:else if provider}{#if setup.client(provider)}<button type="button" class="btn quiet" onclick={() => setup.editClient(provider)}>{t('setup.changeTheClientId')}</button>{/if}
      {:else if !named && signIn.type !== 'api_token'}<button type="button" class="btn quiet" onclick={askName}>{t('setup.useAnotherUserName')}</button>{/if}
    </div>
  </form>

  <section aria-labelledby="others">
    <h2 id="others">{t('setup.otherWaysToSignIn')}</h2>
    {#each others as c (c)}
      {const { sign_in } = $derived(c.config)}
      <Way title={engine(c.label)} disabled={setup.busy} onclick={() => setup.choose(c)}
        note={c.needs_client_id && sign_in.type === 'oauth' ? t('setup.nameAllowsThisOnlyToPrograms', { name: providerName(sign_in.provider) }) : null} />
    {/each}
    <Way title={t('setup.setUpByHand')} note={t('setup.chooseProtocolAndServersYourself')} disabled={setup.busy} onclick={() => setup.byHand()} />
  </section>
</Step>

<style>
  form { display: grid; gap: 14px; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  p b { font-weight: 600; color: var(--text); }
  .hint { display: grid; justify-items: start; gap: 10px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  section { display: grid; margin-top: 6px; padding-top: 14px; border-top: 1px solid var(--line); }
  h2 { margin-bottom: 4px; font-size: 12.5px; font-weight: 600; color: var(--text-2); }
</style>
