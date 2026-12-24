<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The registration of one's own that a provider wants: how to get one, and the fields for it. What can be
  // right in them is in `util/clients.ts`.
  import { rpc, type OAuthProvider } from '$lib/ipc/client';
  import { openLink } from '$lib/state/links';
  import { loaded } from '$lib/state/loaded.svelte';
  import { guideTo, type ClientEntry, type ClientErrors } from '$lib/util/clients';
  import { providerName, sameProvider } from '$lib/util/provider';
  import Field from '../form/Field.svelte';
  import Icon from '../Icon.svelte';

  interface Props {
    provider: OAuthProvider;
    value: ClientEntry;
    errors: ClientErrors;
    onchange: (value: ClientEntry) => void;
    /** Which service it is, is entered here, too. */
    any?: boolean;
    autofocus?: boolean;
    disabled?: boolean;
  }
  let { provider, value: v, errors, onchange, any = false, autofocus = false, disabled = false }: Props = $props();

  const providers = loaded(() => rpc('accounts.oauth_providers', {}));
  /** Nothing for a service that somebody runs for themselves, and nothing where the engine cannot say. */
  const info = $derived(providers.value?.find((p) => sameProvider(p.provider, provider)));
  const guide = $derived(guideTo(provider, info?.redirect_uri ?? null));
  const set = (change: Partial<ClientEntry>) => onchange({ ...v, ...change });
</script>

{#if guide.steps.length > 1}<ol class="selectable">{#each guide.steps as step, i (i)}<li>{step}</li>{/each}</ol>{:else}<p class="selectable">{guide.steps[0]}</p>{/if}
{#if info?.guide_url}
  {const url = $derived(info.guide_url)}
  <div><button type="button" class="btn" title={url} onclick={() => openLink(url)}><Icon name="external" size={15} />{t('connection.howToRegisterWithName', { name: providerName(provider) })}</button></div>
{/if}
{#if guide.note}<p class="note">{guide.note}</p>{/if}
{#if any}<Field label={t('connection.addressOfTheSignInService')} inputmode="url" placeholder="https://login.example.com" value={v.issuer} error={errors.issuer} {autofocus} {disabled} onchange={(issuer) => set({ issuer })} />{/if}
<Field mono label={guide.idName} value={v.id} error={errors.id} autofocus={autofocus && !any} {disabled} onchange={(id) => set({ id })} />
{#if guide.secret !== 'none'}
  <Field mono label={t('connection.clientSecret')} value={v.secret} error={errors.secret} {disabled} onchange={(secret) => set({ secret })}
    hint={guide.secret === 'needed' ? t('connection.itIsCalledASecretBut') : t('connection.onlyIfYouWereGivenOne')} />
{/if}

<style>
  ol { display: grid; gap: 6px; margin: 0; padding-inline-start: 20px; }
  ol, p { color: var(--text-2); line-height: 1.5; overflow-wrap: anywhere; }
  li { padding-inline-start: 4px; }
  .note { padding: 10px 14px; border-radius: var(--r-2); background: var(--sunken); font-size: 12.5px; }
</style>
