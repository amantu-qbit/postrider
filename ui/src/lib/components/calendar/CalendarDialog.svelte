<script lang="ts">
  // The name and the colour of a calendar. Both only count on this computer.
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Calendar } from '$lib/ipc/client';
  import { cal } from '$lib/state/calendar.svelte';
  import { untrack } from 'svelte';
  import Colors from '../form/Colors.svelte';
  import Field from '../form/Field.svelte';
  import FormDialog from '../form/FormDialog.svelte';
  import Frame from '../form/Frame.svelte';
  import Toggle from '../form/Toggle.svelte';

  let { calendar, onclose }: { calendar: Calendar; onclose: () => void } = $props();
  const c = untrack(() => calendar);
  let name = $state(c.name), color = $state(c.color), standard = $state(c.is_default);
  let tried = $state(false);
  const dirty = $derived(name.trim() !== c.name || color !== c.color || standard !== c.is_default);
  async function save(): Promise<boolean | void> {
    tried = true;
    if (!name.trim()) return false;
    await cal.change(c, { ...(name.trim() !== c.name ? { name: name.trim() } : {}), ...(color !== c.color ? { color } : {}), ...(standard && !c.is_default ? { is_default: true } : {}) });
  }
</script>

<FormDialog title={t('calendar.calendar')} confirm={t('common.save')} {dirty} disabled={!dirty} onsubmit={save} {onclose}>
  <Field label={t('common.name')} bind:value={name} error={tried && !name.trim() ? t('calendar.enterAName') : null} hint={t('calendar.itKeepsItsNameOnTheServer')} />
  <Frame label={t('labels.colour')} group>{#snippet children(id)}<Colors labelledby={id} value={color} onchange={(v) => (color = v)} />{/snippet}</Frame>
  {#if c.writable}<Toggle label={t('calendar.newEventsGoHere')} checked={standard} disabled={c.is_default} onchange={(on) => (standard = on)} />
  {:else}<p>{t('calendar.canOnlyBeRead')}</p>{/if}
</FormDialog>

<style>p { color: var(--text-2); }</style>
