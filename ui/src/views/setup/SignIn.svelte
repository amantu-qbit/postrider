<script lang="ts">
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
  const helps = $derived({ password: 'Open the help page', app_password: 'Create an app password', api_token: 'Create an API token', oauth: 'Open the help page' }[signIn.type]);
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

<Step title="Sign in to {setup.provider}" lead={setup.email} onback={() => setup.back()}>
  {#if signIn.type === 'app_password' || candidate.hint || help}
    <div class="hint">
      {#if signIn.type === 'app_password'}<p>An app password is not your normal password: {setup.provider} makes it for one program alone, and you can take it back there at any time.</p>{/if}
      {#if candidate.hint}<p>{candidate.hint}</p>{/if}
      {#if help}
        {const url = $derived(help)}
        <button type="button" class="btn" onclick={() => openLink(url)}><Icon name="external" size={15} />{helps}</button>
      {/if}
    </div>
  {/if}

  {#if problem && elsewhere}
    {#snippet fixes()}
      {#if problem.part === 'filters'}<button type="button" class="btn" onclick={() => setup.withoutFilters(secrets)}>Go on without filters</button>{/if}
      {#if problem.at}<button type="button" class="btn" onclick={() => setup.byHand()}>Check the settings</button>{/if}
    {/snippet}
    <Refusal {problem} actions={problem.part === 'filters' || problem.at ? fixes : undefined} />
  {/if}

  <form novalidate onsubmit={submit} bind:this={form}>
    {#if provider}
      <p>Your browser opens a page of {#if provider.type === 'custom'}<b class="selectable">{providerName(provider)}</b>{:else}{providerName(provider)}{/if}, where you sign in. Postrider never sees your password.</p>
    {:else}
      {#if named}
        <Field label="User name" autocomplete="username" value={setup.username ?? username} placeholder={username} disabled={setup.busy} hint={exchange ? 'The address, or DOMAIN\\name.' : null} onchange={(v) => setup.setUsername(v)} />
      {:else}
        <!-- For the password store of the system: it wants to know whose password this is. -->
        <input class="visually-hidden" type="text" autocomplete="username" value={username} readonly tabindex="-1" aria-hidden="true" />
      {/if}
      <Password label={secretLabel(signIn)} bind:value={secrets[field]} {problem} autofocus disabled={setup.busy} autocomplete={signIn.type === 'password' ? 'current-password' : 'off'}
        hint={local ? 'It goes to a program on this computer, and nowhere else.' : servers.length > 0 ? `It is sent only to ${names}, encrypted.` : null} />
      {#if setup.separate && candidate.config.outgoing.protocol === 'smtp'}<SendingPassword separate bind:value={secrets.sending} {problem} disabled={setup.busy} onseparate={(on) => (setup.separate = on)} />{/if}
    {/if}

    {#if setup.busy}<Waiting text="Connecting to {local ? 'the program on this computer' : names || setup.provider}." slow="This takes longer than usual. The server may be slow to answer." />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>
        {#if provider}<Icon name="external" size={15} />Sign in with {providerName(provider)}{:else}{setup.busy ? 'Signing in…' : 'Sign in'}{/if}
      </button>
      {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>Cancel</button>
      {:else if provider}{#if setup.client(provider)}<button type="button" class="btn quiet" onclick={() => setup.editClient(provider)}>Change the client ID</button>{/if}
      {:else if !named && signIn.type !== 'api_token'}<button type="button" class="btn quiet" onclick={askName}>Use another user name</button>{/if}
    </div>
  </form>

  <section aria-labelledby="others">
    <h2 id="others">Other ways to sign in</h2>
    {#each others as c (c)}
      {const { sign_in } = $derived(c.config)}
      <button type="button" class="way" disabled={setup.busy} onclick={() => setup.choose(c)}>
        <span class="text">
          <span>{c.label}</span>
          {#if c.needs_client_id && sign_in.type === 'oauth'}<small>{providerName(sign_in.provider)} allows this only to programs that are registered there, and this build of Postrider is not. You can register it yourself.</small>{/if}
        </span>
        <Icon name="right" size={16} />
      </button>
    {/each}
    <button type="button" class="way" disabled={setup.busy} onclick={() => setup.byHand()}>
      <span class="text"><span>Set up by hand</span><small>Choose protocol and servers yourself.</small></span><Icon name="right" size={16} />
    </button>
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
  .way { display: flex; align-items: center; gap: 12px; min-height: 44px; margin: 0 -10px; padding: 6px 10px; border-radius: 9px; text-align: left; overflow-wrap: anywhere; }
  .way:hover:not(:disabled) { background: var(--hover); }
  .way:disabled { opacity: 0.5; }
  .way > :global(svg) { color: var(--text-3); }
  .text { flex: 1; min-width: 0; display: grid; gap: 1px; }
  small { font-size: 12.5px; line-height: 1.4; color: var(--text-3); }
</style>
