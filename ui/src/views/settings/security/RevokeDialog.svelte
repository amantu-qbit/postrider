<script lang="ts">
  import { listed } from '$lib/util/format';
  import { t } from '$lib/i18n/i18n.svelte';
  // The end of one of the user's own keys. Unlike a deleted one it still opens older mail, and others can be told.
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Key, type RevokeReason } from '$lib/ipc/client';

  /** `signs`: the addresses that sign with it. */
  let { key: k, signs, onclose, onrevoke }: { key: Key; signs: readonly string[]; onclose: () => void; onrevoke: (k: Key) => Promise<void> } = $props();
  let reason = $state<RevokeReason>('compromised');
  const reasons: { value: RevokeReason; label: string }[] = [
    { value: 'compromised', get label() { return t('security.somebodyElseMayHaveIt'); } },
    { value: 'replaced', get label() { return t('security.iUseAnotherKeyInstead'); } },
    { value: 'retired', get label() { return t('security.iDoNotNeedItAny'); } },
  ];
</script>

<FormDialog title={t('security.revokeThisKey')} confirm={t('security.revokeForGood')} danger dirty={reason !== 'compromised'} {onclose}
  onsubmit={async () => onrevoke(await rpc('keys.revoke', { fingerprint: k.fingerprint, reason }))}>
  <p>{t('security.nobodyWhoHearsOfItEncrypts')}</p>
  {#if signs.length}<p>{t('security.mailFromNamesIsNoLonger2', { names: listed(signs) })}</p>{/if}
  <SelectField label={t('security.why')} value={reason} options={reasons} onchange={(v) => (reason = v)}
    hint={reason === 'compromised' ? t('security.othersSeeThisWhatWasSigned') : t('security.othersSeeThisWhatYouHave')} />
</FormDialog>

<style>
  p { color: var(--text-2); overflow-wrap: anywhere; }
</style>
