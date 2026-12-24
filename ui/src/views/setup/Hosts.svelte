<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The settings name a server that nothing vouches for. Before a password goes there, the user has to agree.
  import Icon from '$lib/components/Icon.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { domainOf } from '$lib/util/address';
  import Careful from '$lib/components/account/Careful.svelte';
  import Step from './Step.svelte';

  let { setup, hosts, onconfirm }: { setup: Setup; hosts: readonly string[]; onconfirm: () => void } = $props();

  const domain = $derived(setup.email ? domainOf(setup.email) : '');
  const lead = $derived(setup.signIn.type === 'oauth'
    ? t('setup.nothingThatPostriderCanCheckConfirms', { count: hosts.length, domain })
    : t('setup.nothingThatPostriderCanCheckConfirms2', { count: hosts.length, domain }));
</script>

<Step title={t('setup.areTheseYourMailServers', { count: hosts.length })} onback={() => setup.back()} {lead}>
  <ul class="selectable">{#each hosts as h (h)}<li><Icon name="server" size={18} /><b>{h}</b></li>{/each}</ul>
  <p>{t('setup.manyProvidersKeepMailWithAnother', { count: hosts.length })}</p>
  <div class="buttons">
    <Careful primary onclick={onconfirm}>{t('setup.yesSignInThere')}</Careful>
    <button type="button" class="btn" onclick={() => setup.back()}>{t('setup.noGoBack')}</button>
  </div>
</Step>

<style>
  ul { display: grid; gap: 8px; margin: 0; padding: 12px 14px; border: 1px solid var(--line-2); border-radius: var(--r-2); list-style: none; }
  li { display: flex; align-items: center; gap: 12px; overflow-wrap: anywhere; }
  li :global(svg) { color: var(--text-3); }
  b { font-weight: 600; font-size: 15px; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
