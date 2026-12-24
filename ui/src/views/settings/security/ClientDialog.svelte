<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A registration of one's own with a provider. The setup asks for the same when it turns out to be missing.
  import ClientFields from '$lib/components/account/ClientFields.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import type { OAuthClient, OAuthProvider } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { checkClient, entryOf, put, toClient } from '$lib/util/clients';
  import { providerName } from '$lib/util/provider';
  import { untrack } from 'svelte';

  interface Props {
    provider: OAuthProvider;
    /** Which service it is, is entered here, too. */
    any: boolean;
    client: OAuthClient | null;
    onclose: () => void;
    onremove: (c: OAuthClient) => void;
  }
  let { provider, any, client, onclose, onremove }: Props = $props();

  // It is gone from the settings before this window is.
  const old = untrack(() => client);
  const before = entryOf(old);
  let now = $state.raw(before);
  let tried = $state(false);
  const dirty = $derived(JSON.stringify(now) !== JSON.stringify(before));
  const wrong = $derived(checkClient(provider, now, any));

  async function save(): Promise<boolean | void> {
    tried = true;
    if (Object.keys(wrong).length > 0) return false;
    await app.save({ oauth_clients: put(app.settings.oauth_clients, old, toClient(provider, now, any)) });
  }
</script>

<FormDialog title={any && !old ? t('security.clientIdForAnotherProvider') : t('security.clientIdForName', { name: providerName(provider) })} confirm={t('common.save')} {dirty} disabled={old !== null && !dirty} onsubmit={save} {onclose}>
  <ClientFields {provider} {any} value={now} errors={tried ? wrong : {}} autofocus onchange={(e) => (now = e)} />
  {#snippet extra()}{#if old}<button type="button" class="btn quiet danger" onclick={() => { onclose(); onremove(old); }}>{t('common.remove')}</button>{/if}{/snippet}
</FormDialog>
