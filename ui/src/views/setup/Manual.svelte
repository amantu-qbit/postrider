<script lang="ts">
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
  const once = 'If the address is right as it is, sign in once more.';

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

{#snippet without()}<button type="button" class="btn" onclick={() => setup.withoutFilters(secrets)}>Go on without filters</button>{/snippet}

<Step title="Set up by hand" lead="Your provider lists these settings, usually under “IMAP” or “mail programs”. At work, the IT department knows them." onback={() => setup.back()} form>
  <form novalidate onsubmit={submit}>
    <Field label="Email address" inputmode="email" autocomplete="email" placeholder="name@example.com" disabled={setup.busy} value={setup.typed} onchange={(v) => setup.setAddress(v)}
      error={note === null ? null : note.type === 'invalid' ? 'Enter the whole address, like name@example.com.' : note.type === 'exists' ? 'You have already added this account.'
        : note.type === 'meant' ? `Did you mean ${note.email}? ${once}` : `${note.domain} has no ending, like .com. ${once}`} />
    {#if note?.type === 'exists'}
      {const { account } = $derived(note)}
      <div class="answer"><button type="button" class="btn" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>Open its inbox</button></div>
    {:else if note?.type === 'meant'}
      {const { email } = $derived(note)}
      <div class="answer"><button type="button" class="btn" onclick={() => { setup.setAddress(email); void setup.submit(secrets); }}>Yes, use that</button></div>
    {/if}

    <ServerForm value={setup.servers} onchange={edit} errors={setup.errors} {problem} {without} disabled={setup.busy} {secret} {sending} />

    <!-- What is about a field stands there. -->
    {#if problem?.at === null}<Refusal {problem} actions={problem.part === 'filters' ? without : undefined} />{/if}
    {#if setup.busy}<Waiting text="Checking the connection." slow="This takes longer than usual. The server may be slow to answer." />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>{signIn.type === 'oauth' ? `Sign in with ${providerName(signIn.provider)}` : setup.busy ? 'Signing in…' : 'Sign in'}</button>
      {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>Cancel</button>{/if}
    </div>
  </form>
</Step>

<style>
  form { display: grid; gap: 24px; }
  .answer { margin-top: -12px; }
  .buttons { display: flex; gap: 8px; }
</style>
