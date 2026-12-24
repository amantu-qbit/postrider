<script lang="ts">
  // Something is to be done with an event that repeats: with this one, or with all of them?
  import { t } from '$lib/i18n/i18n.svelte';
  import type { EventScope } from '$lib/ipc/client';
  import { cal } from '$lib/state/calendar.svelte';
  import FormDialog from '../form/FormDialog.svelte';
  import Radios from '../form/Radios.svelte';

  let { ask }: { ask: NonNullable<typeof cal.asking> } = $props();
  let scope = $state<EventScope>('this');
</script>

<FormDialog title={ask.title} confirm={ask.confirm} danger={ask.danger} dirty={false} onsubmit={async () => ask.resolve(scope)} onclose={() => ask.resolve(null)}>
  <Radios label={t('calendar.whichOnes')} value={scope} onchange={(s) => (scope = s)} options={[{ value: 'this', label: t('calendar.onlyThisEvent') }, { value: 'all', label: t('calendar.allEventsOfTheSeries') }]} />
</FormDialog>
