<script lang="ts">
  // The settings name a server that nothing vouches for. Before a password goes there, the user has to agree.
  import Icon from '$lib/components/Icon.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { domainOf } from '$lib/util/address';
  import Careful from '$lib/components/account/Careful.svelte';
  import Step from './Step.svelte';

  let { setup, hosts, onconfirm }: { setup: Setup; hosts: readonly string[]; onconfirm: () => void } = $props();

  const many = $derived(hosts.length > 1);
  const domain = $derived(setup.email ? domainOf(setup.email) : '');
  const what = $derived(setup.signIn.type === 'oauth' ? 'access to your mail' : 'your password');
</script>

<Step title={many ? 'Are these your mail servers?' : 'Is this your mail server?'} onback={() => setup.back()}
  lead="Nothing that Postrider can check confirms that {domain} uses {many ? 'these servers' : 'this server'}, and whoever runs {many ? 'them' : 'it'} gets {what}.">
  <ul class="selectable">{#each hosts as h (h)}<li><Icon name="server" size={18} /><b>{h}</b></li>{/each}</ul>
  <p>Many providers keep mail with another company, so this can be right. If you do not know the {many ? 'names' : 'name'}, look {many ? 'them' : 'it'} up at your provider first.</p>
  <div class="buttons">
    <Careful primary onclick={onconfirm}>Yes, sign in there</Careful>
    <button type="button" class="btn" onclick={() => setup.back()}>No, go back</button>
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
