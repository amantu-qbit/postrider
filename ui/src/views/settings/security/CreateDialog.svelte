<script lang="ts">
  import { apart, t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Identity, type Key } from '$lib/ipc/client';
  import { LASTING } from '$lib/util/keys';
  import { untrack } from 'svelte';

  interface Props {
    /** Addresses that have no key yet. */
    identities: readonly Identity[];
    onclose: () => void;
    oncreate: (k: Key) => void;
    /** For someone who has a key already. */
    onimport: () => void;
  }
  let { identities, onclose, oncreate, onimport }: Props = $props();
  let who = $state(untrack(() => identities[0]?.id ?? 0));
  let days = $state<number>(0);
</script>

<FormDialog title={t('security.createAKey')} confirm={t('security.create')} dirty={false} onsubmit={async () => oncreate(await rpc('keys.generate', { identity_id: who, expires_days: days || null }))} {onclose}>
  <p>{t('security.withAKeyYouCanSign')}</p>
  <SelectField label={t('security.for')} value={who} options={identities.map((i) => ({ value: i.id, label: apart(i.name ? `${i.name} <${i.email}>` : i.email) }))} onchange={(v) => (who = v)} />
  <SelectField label={t('security.valid')} value={days} options={LASTING}
    hint={days ? t('security.youCanExtendItBeforeIt') : t('security.rightForMostPeople')} onchange={(v) => (days = v)} />
  <p><T k="security.doYouUseAKeyWith">{#snippet link(text: string)}<button type="button" class="inline-link" onclick={onimport}>{text}</button>{/snippet}</T></p>
</FormDialog>

<style>
  p { color: var(--text-2); }
</style>
