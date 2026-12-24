<script lang="ts">
  import Section from '$lib/components/form/Section.svelte';
  import { rpc } from '$lib/ipc/client';
  import { toasts } from '$lib/state/ui.svelte';
  import Clients from './security/Clients.svelte';
  import EraseDialog from './security/EraseDialog.svelte';
  import Keys from './security/Keys.svelte';
  import Passphrase from './security/Passphrase.svelte';
  import Pictures from './security/Pictures.svelte';
  import Proxy from './security/Proxy.svelte';
  import Senders from './security/Senders.svelte';

  let erasing = $state(false);

  async function forget(): Promise<void> {
    try {
      await rpc('search.forget', { query: null });
      toasts.show('Your searches are forgotten');
    } catch (e) { toasts.error(e); }
  }
</script>

<Passphrase />
<Pictures />
<Senders />
<Keys />
<Proxy />
<Clients />
<Section title="Searches" text="What you have searched for is offered again while you type. The last hundred searches are kept for this, on this device only.">
  {#snippet actions()}<button type="button" class="btn" onclick={forget}>Forget them</button>{/snippet}
</Section>
<Section title="Erase this device" text="Removes everything that Postrider has stored here, for example before you give the computer away. Nothing changes on your mail servers.">
  {#snippet actions()}<button type="button" class="btn danger" onclick={() => (erasing = true)}>Erase</button>{/snippet}
</Section>

{#if erasing}<EraseDialog onclose={() => (erasing = false)} />{/if}
