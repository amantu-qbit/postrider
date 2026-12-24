<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The ids with which Postrider introduces itself to a provider that lets people sign in with the browser.
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import { rpc, type OAuthClient, type OAuthProvider } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { put } from '$lib/util/clients';
  import { providerName, sameProvider } from '$lib/util/provider';
  import ClientDialog from './ClientDialog.svelte';

  const known = loaded(() => rpc('accounts.oauth_providers', {}), 'settings_changed');
  const clients = $derived(app.settings.oauth_clients);
  const rows = $derived.by(() => {
    // Where there is nothing to register, there is nothing to enter.
    const guided = (known.value ?? []).filter((p) => p.guide_url !== null);
    const others = clients.filter((c, i) => !guided.some((p) => sameProvider(p.provider, c.provider)) && clients.findIndex((x) => sameProvider(x.provider, c.provider)) === i);
    return [
      ...guided.map(({ provider, available }) => ({ provider, available, client: clients.find((c) => sameProvider(c.provider, provider)) ?? null })),
      ...others.map((client) => ({ provider: client.provider, available: true, client })),
    ];
  });
  let open = $state.raw<{ provider: OAuthProvider; any: boolean; client: OAuthClient | null } | null>(null);

  const remove = (c: OAuthClient) => offerUndo(
    app.save({ oauth_clients: put(app.settings.oauth_clients, c, null) }), t('security.theClientIdForNameIs', { name: providerName(c.provider) }),
    () => app.save({ oauth_clients: put(app.settings.oauth_clients, null, c) }), t('security.theClientIdForNameIs2', { name: providerName(c.provider) }),
  );
</script>

<Section title={t('security.clientIdsForSigningIn')} text={t('security.googleMicrosoftAndSomeOthersLet')}>
  <LoadError what={t('security.whatPostriderKnowsAboutTheProviders')} of={known} />
  <ul>
    {#each rows as r (JSON.stringify(r.provider))}
      {const name = $derived(providerName(r.provider))}
      <li>
        <span class="name">{name}</span>
        <span class="id ellipsis" title={r.client?.client_id}>{r.client?.client_id ?? (r.available ? t('security.thisBuildOfPostriderHasOne') : t('common.none'))}</span>
        <button type="button" class="btn" aria-label={r.client ? t('security.changeTheClientIdForName', { name }) : t('security.enterTheClientIdForName', { name })} onclick={() => (open = { provider: r.provider, any: r.provider.type === 'custom', client: r.client })}>{r.client ? t('common.change') : r.available ? t('security.useAnother') : t('security.enter')}</button>
      </li>
    {/each}
    <li><span class="name">{t('security.anotherProvider')}</span><span class="id">{t('security.withTheAddressOfItsSign')}</span><button type="button" class="btn" aria-label={t('security.enterTheClientIdForAnother')} onclick={() => (open = { provider: { type: 'custom', issuer: '' }, any: true, client: null })}>{t('security.enter')}</button></li>
  </ul>
</Section>

{#if open}<ClientDialog {...open} onclose={() => (open = null)} onremove={(c) => attempt(remove(c))} />{/if}

<style>
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 14px; min-height: 50px; }
  li + li { border-top: 1px solid var(--line); }
  .name { flex: none; width: 190px; font-weight: 550; overflow-wrap: anywhere; }
  .id { flex: 1; min-width: 0; font-size: 12.5px; color: var(--text-3); }
</style>
