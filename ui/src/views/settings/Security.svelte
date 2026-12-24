<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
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
      toasts.show(t('security.yourSearchesAreForgotten'));
    } catch (e) { toasts.error(e); }
  }
</script>

<Passphrase />
<Pictures />
<Senders />
<Keys />
<Proxy />
<Clients />
<Section title={t('security.searches')} text={t('security.whatYouHaveSearchedForIs')}>
  {#snippet actions()}<button type="button" class="btn" onclick={forget}>{t('security.forgetThem')}</button>{/snippet}
</Section>
<Section title={t('security.eraseThisDevice')} text={t('security.removesEverythingThatPostriderHas')}>
  {#snippet actions()}<button type="button" class="btn danger" onclick={() => (erasing = true)}>{t('security.erase')}</button>{/snippet}
</Section>

{#if erasing}<EraseDialog onclose={() => (erasing = false)} />{/if}
