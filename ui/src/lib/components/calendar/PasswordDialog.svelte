<script lang="ts">
  // The name of a server that was added by itself, and its password, which may have been changed there.
  import { t } from '$lib/i18n/i18n.svelte';
  import { rpc, type CalendarSource } from '$lib/ipc/client';
  import { cal } from '$lib/state/calendar.svelte';
  import { untrack } from 'svelte';
  import Field from '../form/Field.svelte';
  import FormDialog from '../form/FormDialog.svelte';
  import SecretField from '../SecretField.svelte';

  let { source, onclose }: { source: CalendarSource; onclose: () => void } = $props();
  const s = untrack(() => source);
  let name = $state(s.name), password = $state('');
  const dirty = $derived(password !== '' || (name.trim() !== '' && name.trim() !== s.name));
  async function save(): Promise<void> {
    await rpc('calendars.update_source', { source_id: s.id, name: name.trim() || null, password: password || null });
    await cal.loadInfo();
  }
</script>

<FormDialog title={t('calendar.calendarsAt', { host: s.host })} confirm={t('common.save')} {dirty} disabled={!dirty} onsubmit={save} {onclose}>
  <Field label={t('common.name')} bind:value={name} />
  <SecretField label={t('common.password')} bind:value={password} hint={t('connection.leaveItEmptyToKeepThe')} autofocus={s.error?.kind === 'auth'} />
</FormDialog>
