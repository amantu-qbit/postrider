<script lang="ts">
  // A name for the time that was pointed at, and that is an event. Everything else is one step further.
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Slot } from '$lib/state/calendar.svelte';
  import { cal } from '$lib/state/calendar.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { whenText } from '$lib/util/calendar';
  import Select from '../form/Select.svelte';
  import Icon from '../Icon.svelte';

  let { time }: { time: Slot } = $props();
  let title = $state('');
  let calendar_id = $state(cal.standard?.id ?? 0);
  let busy = $state(false);

  async function save(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await cal.save({ event: null, calendar_id, fields: cal.fields(time, title.trim()) }, 'all');
      cal.creating = null;
    } catch (e) {
      toasts.error(e);
    }
    busy = false;
  }
</script>

<form onsubmit={(e) => { e.preventDefault(); void save(); }}>
  <!-- svelte-ignore a11y_autofocus -->
  <input class="field" aria-label={t('calendar.title')} placeholder={t('calendar.addATitle')} bind:value={title} autofocus data-autofocus autocomplete="off" />
  <p><Icon name="snooze" size={16} />{whenText(time)}</p>
  {#if cal.writable.length > 1}
    <p><span class="color" style="background:{cal.color({ calendar_id })}"></span><Select wide label={t('calendar.calendar')} value={calendar_id} options={cal.writable.map((c) => ({ value: c.id, label: c.name }))} onchange={(id) => (calendar_id = id)} /></p>
  {/if}
  <div>
    <button type="button" class="btn quiet" onclick={() => cal.create(time, title.trim(), calendar_id)}>{t('compose.moreOptions')}</button>
    <button type="submit" class="btn primary" disabled={busy}>{t('common.save')}</button>
  </div>
</form>

<style>
  form { display: grid; gap: 12px; width: min(330px, calc(100vw - 40px)); padding: 12px; }
  .field { min-height: 40px; font-size: 16px; }
  p { display: flex; align-items: center; gap: 10px; color: var(--text-2); }
  p > :global(svg) { flex: none; }
  .color { flex: none; width: 12px; height: 12px; margin: 0 2px; border-radius: 4px; }
  div { display: flex; justify-content: flex-end; gap: 8px; }
</style>
