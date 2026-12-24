<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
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
  <Step title={t('setup.youAreSignedIn')} onback={() => setup.back()}>
    <Waiting text={t('setup.connectingToYourMailAtName', { name: setup.provider || name })} slow={t('setup.thisTakesLongerThanUsualThe')} />
    <div><button type="button" class="btn" onclick={() => setup.cancel()}>{t('common.cancel')}</button></div>
  </Step>
{:else}
  <Step title={t('setup.goOnInYourBrowser')} lead={t('setup.signInThereAsEmailAnd', { email: setup.email })} onback={() => setup.back()}>
    <InBrowser {name} {url}>
      {#snippet actions()}
        {#if provider && url && setup.client(provider)}<button type="button" class="btn quiet" onclick={() => setup.editClient(provider)}>{t('setup.changeTheClientId')}</button>{/if}
        <button type="button" class="btn quiet" onclick={() => setup.back()}>{t('common.cancel')}</button>
      {/snippet}
    </InBrowser>
  </Step>
{/if}
