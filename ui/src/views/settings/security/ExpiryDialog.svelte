<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // How long one of the user's own keys is good. It can be extended at any time, also when it is over already.
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Key } from '$lib/ipc/client';
  import { day } from '$lib/util/format';
  import { LASTING } from '$lib/util/keys';
  import { untrack } from 'svelte';

  let { key: k, onclose, onchange }: { key: Key; onclose: () => void; onchange: (k: Key) => Promise<void> } = $props();
  const first = untrack(() => (k.expires === null ? 0 : 730));
  let days = $state<number>(first);
  const until = $derived(days ? Math.floor(Date.now() / 1000) + days * 86_400 : null);
</script>

<FormDialog title={t('security.howLongIsThisKeyGood')} confirm={t('common.save')} dirty={days !== first} disabled={until === null && k.expires === null} {onclose}
  onsubmit={async () => onchange(await rpc('keys.set_expiry', { fingerprint: k.fingerprint, expires: until }))}>
  <p>{k.expires === null ? t('security.soFarItHasNoEnd') : k.expires * 1000 < Date.now() ? t('security.itWasGoodUntilDate', { date: day(k.expires) }) : t('security.soFarItIsGoodUntil', { date: day(k.expires) })}</p>
  <SelectField label={t('security.fromTodayOn')} value={days} options={LASTING} hint={until === null ? null : t('security.untilDateAfterThatNobodyCan', { date: day(until) })} onchange={(v) => (days = v)} />
  <p>{t('security.othersLearnOfItWithThe')}</p>
</FormDialog>

<style>
  p { color: var(--text-2); }
</style>
