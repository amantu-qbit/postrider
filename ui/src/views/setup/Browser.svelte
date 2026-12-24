<script lang="ts">
  // The user is signing in with the browser, or has just done so.
  import InBrowser from '$lib/components/account/InBrowser.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { providerName } from '$lib/util/provider';
  import Step from './Step.svelte';

  let { setup }: { setup: Setup } = $props();
  const url = $derived(setup.browser.url);
  const provider = $derived(setup.signIn.type === 'oauth' ? setup.signIn.provider : null);
  const name = $derived(provider ? providerName(provider) : '');
</script>

{#if setup.busy}
  <Step title="You are signed in" onback={() => setup.back()}>
    <Waiting text="Connecting to your mail at {setup.provider || name}." slow="This takes longer than usual. The server may be slow to answer." />
    <div><button type="button" class="btn" onclick={() => setup.cancel()}>Cancel</button></div>
  </Step>
{:else}
  <Step title="Go on in your browser" lead="Sign in there as {setup.email}, and allow Postrider to read and send your mail. It then goes on here by itself." onback={() => setup.back()}>
    <InBrowser {name} {url}>
      {#snippet actions()}
        {#if provider && url && setup.client(provider)}<button type="button" class="btn quiet" onclick={() => setup.editClient(provider)}>Change the client ID</button>{/if}
        <button type="button" class="btn quiet" onclick={() => setup.back()}>Cancel</button>
      {/snippet}
    </InBrowser>
  </Step>
{/if}
