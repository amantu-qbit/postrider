<script lang="ts">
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
  title={welcome ? 'Welcome to Postrider' : setup.added.length > 0 ? 'Add another account' : 'Add an account'}
  lead={welcome ? 'Postrider brings all your mailboxes into one window. It connects directly to your mail servers, and keeps your mail on this computer, encrypted.' : 'Enter the address. Postrider finds out how to connect to it.'}
  onback={setup.canGoBack && !looking ? () => setup.back() : null} part={looking ? 'looking' : 'address'} {mark}>
  <form novalidate onsubmit={submit} bind:this={form}>
    <Field label="Email address" inputmode="email" autocomplete="email" placeholder="name@example.com" autofocus disabled={looking} value={setup.typed} onchange={(v) => setup.setAddress(v)}
      error={note?.type === 'invalid' ? 'Enter the whole address, like name@example.com.' : null} />

    {#if looking}
      <Waiting text="Looking up how to connect to {domain}. This needs no password." slow="Some servers take their time to answer." />
    {:else if note?.type === 'exists'}
      {const account = $derived(note.account)}
      <div role="status"><Notice icon="info">
        You have already added {account.email}.
        {#snippet actions()}
          <button type="button" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>Open its inbox</button>
          <button type="button" onclick={() => router.settings('accounts')}>Settings</button>
        {/snippet}
      </Notice></div>
    {:else if note?.type === 'meant'}
      {const meant = $derived(note.email)}
      <div role="status"><Notice icon="info">
        Did you mean <b>{meant}</b>? If the address is right as it is, press Continue once more.
        {#snippet actions()}<button type="button" onclick={() => { setup.setAddress(meant); void setup.start(); }}>Yes, use that</button>{/snippet}
      </Notice></div>
    {:else if note?.type === 'short'}
      <div role="status"><Notice icon="info">
        <b>{note.domain}</b> has no ending, like .com. If the address is right as it is, press Continue once more.
      </Notice></div>
    {:else if nothing}
      <div role="status"><Notice icon="search">
        <b>No settings found for {domain}.</b> Check the address for typing errors. If it is right, enter the servers by hand. Your provider lists them, usually under “IMAP” or “mail programs”.
      </Notice></div>
    {:else if closed}
      <div role="status"><Notice icon="info">
        <b>{sentence(lost?.error?.message ?? '')}</b> Its mail can only be read on its own website and in its own apps. Postrider works with nearly every other provider.
      </Notice></div>
    {:else if lost?.error}
      {const error = $derived(lost.error)}
      <div role="status"><Notice icon={error.kind === 'network' ? 'offline' : 'warning'} tone="warn">
        <b>{error.kind === 'network' ? 'Postrider cannot look it up right now.' : error.kind === 'timeout' ? 'No answer came in time.' : 'The search did not work.'}</b> {sentence(error.message)}
        {#snippet actions()}
          {#if error.kind === 'network' || error.kind === 'timeout'}<button type="button" onclick={() => (proxy = true)}>Proxy settings</button>{/if}
          {#if error.detail}<button type="button" onclick={() => toasts.error(error)}>Details</button>{/if}
        {/snippet}
      </Notice></div>
    {/if}

    <div class="buttons">
      {#if looking}
        <button type="button" class="btn" onclick={() => setup.back()}>Cancel</button>
      {:else if nothing}
        <button class="btn primary">Set up by hand</button>
        <button type="button" class="btn" onclick={() => setup.start()}>Search again</button>
      {:else if closed}
        <button class="btn primary">Enter another address</button>
      {:else}
        <button class="btn primary">{lost ? 'Try again' : 'Continue'}</button>
      {/if}
    </div>
  </form>

  {#if !looking}
    <section aria-label="Other ways to begin">
      <!-- The big button does that already where nothing was found. -->
      {#if !nothing}<Way title="Choose the servers yourself" note="Protocol, server, port and encryption, if you know them." onclick={() => setup.byHand()} />{/if}
      <Way title="Proton Mail (with Bridge)" note="Proton needs its own program on this computer. Postrider looks for it." onclick={() => setup.toBridge()} />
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
