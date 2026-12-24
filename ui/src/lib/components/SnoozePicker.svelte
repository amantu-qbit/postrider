<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { suggestions } from '$lib/util/snooze';
  import DateTimePicker from './DateTimePicker.svelte';
  import Icon from './Icon.svelte';

  /** For snoozing and for sending later. */
  let { purpose, onpick }: { purpose: 'snooze' | 'send'; onpick: (at: number) => void } = $props();
  let custom = $state(false);
  const options = suggestionsNow();
  function suggestionsNow() { return suggestions(Date.now(), purpose); }
</script>

{#if custom}
  <DateTimePicker at={options.find((o) => o.label === t('time.tomorrowMorning'))?.at ?? Math.floor(Date.now() / 1000) + 86400} confirm={purpose === 'snooze' ? t('action.snooze') : t('time.schedule')} {onpick} onback={() => (custom = false)} />
{:else}
  <div class="heading">{purpose === 'snooze' ? t('time.snoozeUntil') : t('action.sendLater')}</div>
  {#each options as o (o.label)}
    <button type="button" role="menuitem" onclick={() => onpick(o.at)} onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })}><span>{o.label}</span><small class="num">{o.hint}</small></button>
  {/each}
  <hr />
  <button type="button" role="menuitem" onclick={() => (custom = true)} onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })}><Icon name="calendar" size={17} /><span>{t('time.pickADateAndTime')}</span></button>
{/if}

<style>
  .heading { padding: 6px 12px 6px; font-size: 12px; font-weight: 600; color: var(--text-3); }
  button { display: flex; align-items: center; gap: 12px; width: 100%; min-width: 250px; min-height: 36px; padding: 0 12px; border-radius: var(--r-1); text-align: start; }
  button:focus { background: var(--hover); outline: none; }
  span { flex: 1; }
  small { font-size: 12.5px; color: var(--text-3); }
  hr { height: 1px; margin: 6px 0; border: 0; background: var(--line); }
</style>
