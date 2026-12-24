<script lang="ts">
  // The provider lets only registered programs use its sign-in page, and this build is not one of them.
  import ClientFields from '$lib/components/account/ClientFields.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import type { OAuthProvider } from '$lib/ipc/client';
  import type { Setup } from '$lib/state/setup.svelte';
  import { checkClient, entryOf, introduce, toClient } from '$lib/util/clients';
  import type { Secrets } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Step from './Step.svelte';

  let { setup, provider, secrets }: { setup: Setup; provider: OAuthProvider; secrets: Secrets } = $props();

  const client = $derived(setup.client(provider));
  const about = $derived(introduce(provider, client !== null));
  /** The way without a registration. */
  const other = $derived(setup.candidates.find((c) => c.config.sign_in.type !== 'oauth') ?? null);

  // svelte-ignore state_referenced_locally
  let entry = $state.raw(entryOf(client));
  let tried = $state(false);
  const errors = $derived(tried ? checkClient(provider, entry) : {});
  let form: HTMLFormElement;
  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    tried = true;
    if (setup.busy) return;
    if (Object.keys(checkClient(provider, entry)).length === 0) return setup.saveClient(toClient(provider, entry), secrets);
    await tick();
    form.querySelector<HTMLElement>('[aria-invalid=true]')?.focus();
  }
</script>

<Step title={about.title} lead={client ? about.lead : `${about.lead} ${other ? 'There are two ways to go on.' : 'With a registration of your own you can go on.'}`} onback={() => setup.back()}>
  {#if setup.problem}<Refusal problem={setup.problem} />{/if}

  {#if other && !client}
    <section aria-labelledby="without">
      <h2 id="without">Without a registration</h2>
      <p>{other.config.sign_in.type === 'app_password' ? 'Create an app password in the settings of your account, and enter it here. This is the quicker way.' : 'Sign in another way. This is quicker.'}</p>
      <div><button type="button" class="btn primary" onclick={() => setup.choose(other)}>{other.config.sign_in.type === 'app_password' ? 'Use an app password' : other.label}</button></div>
    </section>
  {/if}

  <section aria-labelledby="own">
    {#if other && !client}<h2 id="own">With a registration of your own</h2>{:else}<h2 id="own" class="visually-hidden">Your registration</h2>{/if}
    <form novalidate onsubmit={submit} bind:this={form}>
      <ClientFields {provider} value={entry} {errors} autofocus={!other || client !== null} disabled={setup.busy} onchange={(e) => (entry = e)} />
      <div><button class={['btn', { primary: !other || client !== null }]} disabled={setup.busy}>Save and sign in</button></div>
    </form>
  </section>

  <div class="else"><button type="button" class="btn quiet" onclick={() => setup.byHand()}>Set up by hand</button></div>
</Step>

<style>
  section, form { display: grid; gap: 14px; }
  section { gap: 10px; }
  section + section { padding-top: 18px; border-top: 1px solid var(--line); }
  h2 { font-size: 15px; font-weight: 650; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .else { margin-left: -14px; }
</style>
