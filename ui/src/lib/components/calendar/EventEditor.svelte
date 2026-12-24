<script lang="ts">
  // Everything that can be entered about an event.
  import { engine } from '$lib/i18n/engine';
  import { language, t } from '$lib/i18n/i18n.svelte';
  import type { EventScope } from '$lib/ipc/client';
  import { cal, type Editing } from '$lib/state/calendar.svelte';
  import { dayOf, here, isZone, reminderText, weekdayName, weekdayOf, whichDay } from '$lib/util/calendar';
  import { fromForm, moveStart, sameRepeat, toForm, type EventForm } from '$lib/util/event-form';
  import { visible } from '$lib/util/visible';
  import { untrack } from 'svelte';
  import Field from '../form/Field.svelte';
  import FormDialog from '../form/FormDialog.svelte';
  import Frame from '../form/Frame.svelte';
  import SelectField from '../form/SelectField.svelte';
  import Toggle from '../form/Toggle.svelte';
  import Icon from '../Icon.svelte';
  import IconButton from '../IconButton.svelte';

  let { of }: { of: Editing } = $props();
  const was = untrack(() => of);
  const before = toForm(was.fields);
  let f = $state.raw<EventForm>(before);
  let calendar_id = $state(was.calendar_id);
  let tried = $state(false);
  const set = (change: Partial<EventForm>) => (f = { ...f, ...change });
  const result = $derived(fromForm(f, was.fields.repeat));
  const errors = $derived(tried ? result.errors : {});
  const dirty = $derived(calendar_id !== was.calendar_id || JSON.stringify(f) !== JSON.stringify(before));

  const start = $derived(dayOf(f.from) ?? new Date());
  const own = $derived(weekdayOf(start));
  const week = $derived(Array.from({ length: 7 }, (_, i) => ((cal.first + i + 6) % 7) + 1));
  /** The one it had can be one that this computer does not list. */
  const zones = $derived([...new Set([here(), ...(before.zone ? [before.zone] : []), ...Intl.supportedValuesOf('timeZone')])].filter(isZone));
  const capital = (text: string) => text.charAt(0).toLocaleUpperCase(language.locale) + text.slice(1);
  const REMINDERS = [0, 5, 10, 15, 30, 60, 120, 1440, 2880, 10080];
  const calendars = $derived(cal.writable.some((c) => c.id === was.calendar_id) ? cal.writable : [...cal.writable, ...(cal.calendar(was.calendar_id) ? [cal.calendar(was.calendar_id)!] : [])]);

  async function save(): Promise<boolean | void> {
    tried = true;
    const { fields } = result;
    if (!fields) return false;
    let scope: EventScope | null = 'all';
    // Another rule, or another calendar, is for all of them.
    if (was.series && calendar_id === was.calendar_id && sameRepeat(fields.repeat, was.fields.repeat, own)) scope = await cal.askScope(t('calendar.changeARepeatingEvent'), t('common.save'));
    if (!scope) return false;
    await cal.save({ event: was.event, calendar_id, fields, ...(was.event && { was: was.fields }) }, scope);
  }
</script>

<FormDialog wide title={was.event ? t('calendar.editEvent') : t('calendar.newEvent')} confirm={t('common.save')} {dirty} disabled={was.event !== null && !dirty} onsubmit={save} onclose={() => (cal.editing = null)}>
  <Field label={t('calendar.title')} value={f.title} autofocus onchange={(title) => set({ title })} />
  <Toggle label={t('calendar.allDay')} checked={f.all_day} onchange={(all_day) => set({ all_day, busy: was.event ? f.busy : !all_day })} />
  <div class="when">
    <div class={['pair', { single: f.all_day }]}>
      <Field label={t('calendar.begins')} type="date" value={f.from} error={errors.from} onchange={(from) => (f = moveStart(f, { from }))} />
      {#if !f.all_day}<Field label={t('calendar.at')} type="time" value={f.from_time} error={errors.from_time} onchange={(from_time) => (f = moveStart(f, { from_time }))} />{/if}
    </div>
    <div class={['pair', { single: f.all_day }]}>
      <Field label={f.all_day ? t('calendar.lastDay') : t('calendar.ends')} type="date" value={f.to} error={errors.to} onchange={(to) => set({ to })} />
      {#if !f.all_day}<Field label={t('calendar.at')} type="time" value={f.to_time} error={errors.to_time} onchange={(to_time) => set({ to_time })} />{/if}
    </div>
  </div>
  <SelectField label={t('calendar.repeats')} value={f.repeat} onchange={(repeat) => set({ repeat })} options={[
    { value: 'never', label: t('common.never') }, { value: 'day', label: t('calendar.byDays') }, { value: 'week', label: t('calendar.byWeeks') }, { value: 'month', label: t('calendar.byMonths') }, { value: 'year', label: t('calendar.byYears') },
    ...(was.fields.repeat.type === 'other' ? [{ value: 'other' as const, label: visible(engine(was.fields.repeat.text)) }] : []),
  ]} />
  {#if f.repeat !== 'never' && f.repeat !== 'other'}
    <div class="rule">
      <Field label={{ day: t('calendar.everyDaysLabel'), week: t('calendar.everyWeeksLabel'), month: t('calendar.everyMonthsLabel'), year: t('calendar.everyYearsLabel') }[f.repeat]} inputmode="numeric" value={f.interval} error={errors.interval} onchange={(interval) => set({ interval })} />
      {#if f.repeat === 'week'}
        <Frame label={t('calendar.onTheseDays')} group>
          {#snippet children(id)}
            <div class="days" role="group" aria-labelledby={id}>
              {#each week as d (d)}
                {const on = $derived(d === own || f.weekdays.includes(d))}
                <button type="button" class={{ on }} aria-label={weekdayName(d)} title={weekdayName(d)} aria-pressed={on} disabled={d === own} onclick={() => set({ weekdays: on ? f.weekdays.filter((x) => x !== d) : [...f.weekdays, d] })}>{weekdayName(d, 'short')}</button>
              {/each}
            </div>
          {/snippet}
        </Frame>
      {:else if f.repeat === 'month'}
        <SelectField label={t('calendar.on')} value={f.same_weekday ? 1 : 0} onchange={(v) => set({ same_weekday: v === 1 })}
          options={[{ value: 0, label: t('calendar.dayOfTheMonth', { day: start.getDate() }) }, { value: 1, label: capital(t('calendar.whichOfTheMonth', { which: whichDay(start) })) }]} />
      {/if}
      <SelectField label={t('calendar.until')} value={f.ends} onchange={(ends) => set({ ends })} options={[{ value: 'never', label: t('calendar.itGoesOn') }, { value: 'until', label: t('calendar.untilADay') }, { value: 'count', label: t('calendar.afterANumberOfTimes') }]} />
      {#if f.ends === 'until'}<Field label={t('calendar.lastPossibleDay')} type="date" value={f.until} error={errors.until} onchange={(until) => set({ until })} />
      {:else if f.ends === 'count'}<Field label={t('calendar.howManyTimes')} inputmode="numeric" value={f.count} error={errors.count} onchange={(count) => set({ count })} />{/if}
    </div>
  {/if}
  <Field label={t('calendar.place')} value={f.location} onchange={(location) => set({ location })} />
  {#if calendars.length > 1}<SelectField label={t('calendar.calendar')} value={calendar_id} options={calendars.map((c) => ({ value: c.id, label: c.name }))} onchange={(id) => (calendar_id = id)} />{/if}
  <Frame label={t('calendar.reminders')} group>
    {#snippet children(id)}
      <div class="reminders" role="group" aria-labelledby={id}>
        {#each f.reminders as r (r)}<span>{reminderText(r)}<IconButton small icon="close" label={t('calendar.removeTheReminder', { reminder: reminderText(r) })} onclick={() => set({ reminders: f.reminders.filter((x) => x !== r) })} /></span>{/each}
        {#if f.reminders.length < 10}
          <label class="add"><Icon name="plus" size={15} />{t('common.add')}
            <select aria-label={t('calendar.addAReminder')} value="" onchange={(e) => { const n = Number(e.currentTarget.value); e.currentTarget.value = ''; set({ reminders: [...new Set([...f.reminders, n])].sort((a, b) => a - b) }); }}>
              <option value="" disabled></option>
              {#each REMINDERS.filter((r) => !f.reminders.includes(r)) as r (r)}<option value={r}>{reminderText(r)}</option>{/each}
            </select>
          </label>
        {/if}
      </div>
    {/snippet}
  </Frame>
  <Field label={t('calendar.description')} rows={4} value={f.description} onchange={(description) => set({ description })} />
  <details open={before.url !== '' || (!f.all_day && before.zone !== here()) || before.private || errors.url !== undefined}>
    <summary>{t('common.more')}</summary>
    <div class="more">
      <!-- i18n: the beginning of an address. -->
      <Field label={t('calendar.webPage')} inputmode="url" placeholder="https://" value={f.url} error={errors.url} onchange={(url) => set({ url })} />
      {#if !f.all_day}<SelectField label={t('calendar.timeZone')} value={f.zone} onchange={(zone) => set({ zone })} options={[...zones.map((z) => ({ value: z, label: z.replaceAll('_', ' ') })), { value: '', label: t('calendar.whereverIAm') }]} />{/if}
      <Toggle label={t('calendar.showMeAsBusy')} checked={f.busy} onchange={(busy) => set({ busy })} />
      <Toggle label={t('calendar.private')} hint={t('calendar.othersAreNotShownWhat')} checked={f.private} onchange={(p) => set({ private: p })} />
    </div>
  </details>
</FormDialog>

<style>
  .when { display: grid; grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 14px 20px; }
  .pair { display: grid; grid-template-columns: minmax(0, 1fr) 124px; gap: 10px; }
  .single { grid-template-columns: minmax(0, 1fr); }
  .rule { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 14px 20px; padding: 14px 16px; border-radius: var(--r-2); background: var(--sunken); }
  .days { display: flex; flex-wrap: wrap; gap: 4px; }
  .days button { min-width: 38px; height: 34px; padding: 0 6px; border-radius: var(--r-2); background: var(--surface); color: var(--text-2); font-size: 12px; font-weight: 600; }
  .days .on { background: var(--fill); color: var(--on-fill); }
  .reminders { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .reminders span { display: inline-flex; align-items: center; gap: 2px; min-height: 32px; padding-inline-start: 12px; border-radius: var(--r-2); background: var(--sunken); }
  .add { position: relative; display: inline-flex; align-items: center; gap: 6px; height: 32px; padding: 0 12px; border-radius: var(--r-2); color: var(--accent); font-weight: 600; }
  .add:hover { background: var(--hover); }
  .add:focus-within { outline: 2px solid var(--accent); }
  .add select { position: absolute; inset: 0; width: 100%; opacity: 0; }
  .add option { color: var(--text); background: var(--raised); }
  summary { width: fit-content; padding: 4px 0; color: var(--accent); font-weight: 600; cursor: default; }
  .more { display: grid; gap: 14px; padding-top: 10px; }
</style>
