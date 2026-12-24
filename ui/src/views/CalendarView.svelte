<script lang="ts">
  // The calendar. It keeps what it has shown, so that coming back to it takes no time.
  import { t } from '$lib/i18n/i18n.svelte';
  import Agenda from '$lib/components/calendar/Agenda.svelte';
  import ConnectDialog from '$lib/components/calendar/ConnectDialog.svelte';
  import EventDetails from '$lib/components/calendar/EventDetails.svelte';
  import EventEditor from '$lib/components/calendar/EventEditor.svelte';
  import MonthGrid from '$lib/components/calendar/MonthGrid.svelte';
  import QuickCreate from '$lib/components/calendar/QuickCreate.svelte';
  import ScopeDialog from '$lib/components/calendar/ScopeDialog.svelte';
  import TimeGrid from '$lib/components/calendar/TimeGrid.svelte';
  import Choices from '$lib/components/form/Choices.svelte';
  import Failure from '$lib/components/form/Failure.svelte';
  import SearchField from '$lib/components/form/SearchField.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import { rpc, RpcError } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { calendar as keys } from '$lib/state/calendar-keys.svelte';
  import { cal, keyOf } from '$lib/state/calendar.svelte';
  import { backToMail } from '$lib/state/nav';
  import { prefs } from '$lib/state/prefs.svelte';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { dateKey, dayOf, fromWholeDay, pageTitle, shownDays, turn, type Mode } from '$lib/util/calendar';
  import { tick, untrack } from 'svelte';

  let { mode, date }: { mode: Mode; date: string } = $props();
  const at = $derived(dayOf(date) ?? new Date());
  const days = $derived(shownDays(mode, at, cal.first));
  const title = $derived(pageTitle(mode, days, at));

  let now = $state.raw(new Date());
  $effect(() => {
    const every = setInterval(() => (now = new Date()), 30_000);
    return () => clearInterval(every);
  });
  $effect(() => { const [m, d] = [mode, at]; void cal.first; untrack(() => cal.show(m, d)); });
  $effect(() => {
    void cal.loadInfo();
    return app.on((e) => {
      if (e.type === 'calendars_changed' || e.type === 'accounts_changed') void cal.loadInfo();
      else if (e.type === 'events_changed') void cal.load();
      else if (e.type === 'locked') cal.forget();
    });
  });
  // Typing is quicker than searching.
  let searching = $state(false);
  let searched = '';
  $effect(() => {
    const words = cal.search;
    if (words === searched) return;
    const soon = setTimeout(() => { searched = words; void cal.load(); }, 200);
    return () => clearTimeout(soon);
  });
  function endSearch(): void {
    cal.search = '';
    searching = false;
  }

  const go = (d: Date, m: Mode = mode) => router.go({ page: 'calendar', mode: m, date: dateKey(d) });
  function show(m: Mode): void {
    prefs.set({ calendar: m });
    go(at, m);
  }
  $effect(() => {
    keys.handle = {
      create: () => cal.create(cal.slotOn(at)),
      today: () => go(new Date()),
      turn: (by) => go(turn(mode, at, by)),
      show,
      search: () => { searching = true; if (mode !== 'agenda') show('agenda'); void tick().then(() => page.querySelector<HTMLElement>('[type=search]')?.focus()); },
      escape: () => { if (searching) endSearch(); else backToMail(); },
    };
    return () => (keys.handle = null);
  });

  // Asked for elsewhere: go to its day, and open it there.
  let page: HTMLElement;
  $effect(() => {
    const event = keys.wanted;
    if (!event) return;
    keys.wanted = null;
    untrack(() => void open(event));
  });
  async function open(event: NonNullable<typeof keys.wanted>): Promise<void> {
    try {
      const { fields } = await rpc('events.get', event);
      endSearch();
      const day = fields.all_day ? fromWholeDay(fields.start) : new Date(fields.start * 1000);
      go(day);
      cal.show(mode, day);
      await Promise.all([cal.load(), cal.loadInfo()]);
      await tick();
      const button = page.querySelector(`[data-event="${CSS.escape(keyOf(event))}"]`);
      button?.scrollIntoView({ block: 'nearest' });
      const r = page.getBoundingClientRect();
      cal.looking = { event, anchor: button ?? { x: r.left + r.width / 3, y: r.top + 80 } };
    } catch (e) {
      const x = RpcError.from(e);
      toasts.error(x.kind === 'not_found' ? { ...x, message: t('calendar.doesNotExistAnyMore') } : x);
    }
  }
  const nothing = $derived(cal.info !== null && cal.info.sources.length === 0);
</script>

<section class="calendar" aria-label={t('calendar.calendar')} bind:this={page}>
  <header>
    <button type="button" class="btn" title={t('calendar.todayT')} onclick={() => go(new Date())}>{t('calendar.today')}</button>
    <IconButton icon="left" label={t('calendar.back')} keys="P" onclick={() => go(turn(mode, at, -1))} /><IconButton icon="right" label={t('calendar.forward')} keys="N" onclick={() => go(turn(mode, at, 1))} />
    <h1 aria-live="polite">{title}</h1>
    {#if searching}
      <div class="find"><SearchField label={t('calendar.searchInTheCalendar')} placeholder={t('common.search')} bind:value={cal.search} autofocus onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); endSearch(); } }} /></div>
      <IconButton icon="close" label={t('calendar.endTheSearch')} onclick={endSearch} />
    {:else}<IconButton icon="search" label={t('calendar.searchInTheCalendar')} keys="S" onclick={() => keys.handle?.search()} />{/if}
    <span class="modes"><Choices label={t('calendar.view')} value={mode} options={[{ value: 'day', label: t('calendar.day') }, { value: 'week', label: t('calendar.week') }, { value: 'month', label: t('calendar.month') }, { value: 'agenda', label: t('calendar.agenda') }]} onchange={show} /></span>
    <span class="mode"><Select label={t('calendar.view')} value={mode} options={[{ value: 'day', label: t('calendar.day') }, { value: 'week', label: t('calendar.week') }, { value: 'month', label: t('calendar.month') }, { value: 'agenda', label: t('calendar.agenda') }]} onchange={show} /></span>
  </header>
  {#if cal.error}<div class="note"><Failure error={cal.error} what={t('calendar.eventsCouldNotBeLoaded')}><button type="button" onclick={cal.load}>{t('common.tryAgain')}</button></Failure></div>{/if}
  {#if cal.page.truncated}<p class="note">{t('calendar.moreEventsThanCanBeShown')}</p>{/if}
  {#if nothing}
    <div class="note first"><Icon name="calendar" size={20} /><p>{t('calendar.noCalendarIsShownYet')}</p>
      <button type="button" class="btn primary" onclick={() => (cal.connecting = { account_id: cal.info?.offers.find((o) => o.access.type !== 'none')?.account_id ?? null })}>{t('calendar.showMyCalendars')}</button></div>
  {/if}
  <div class={['view', { loading: cal.loading }]} aria-busy={cal.loading}>
    {#if mode === 'month'}<MonthGrid {days} month={at.getMonth()} {now} />
    {:else if mode === 'agenda'}<Agenda {days} {now} />
    {:else}{#key mode}<TimeGrid {days} {now} />{/key}{/if}
  </div>
</section>

{#if cal.creating}
  {#key cal.creating}{const { anchor, slot: time } = cal.creating}<Popover {anchor} label={t('calendar.newEvent')} onclose={() => cal.close()}><QuickCreate {time} /></Popover>{/key}
{/if}
{#if cal.looking}
  {#key cal.looking}{const { anchor, event } = cal.looking}<Popover {anchor} label={t('calendar.event')} onclose={() => cal.close()}><EventDetails {event} /></Popover>{/key}
{/if}
{#if cal.editing}{#key cal.editing}<EventEditor of={cal.editing} />{/key}{/if}
{#if cal.connecting}{#key cal.connecting}<ConnectDialog account_id={cal.connecting.account_id} />{/key}{/if}
{#if cal.asking}{#key cal.asking}<ScopeDialog ask={cal.asking} />{/key}{/if}

<style>
  .calendar { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  header { display: flex; align-items: center; gap: 4px; flex: none; min-height: 56px; padding: 8px 14px; }
  h1 { flex: 1; min-width: 0; margin: 0; padding-inline-start: 8px; overflow: hidden; font-size: 18px; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
  .find { width: min(240px, 40vw); }
  .modes { margin-inline-start: 6px; }
  .mode { display: none; }
  .note { flex: none; margin: 0 14px 10px; color: var(--text-2); }
  .first { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 12px 16px; border-radius: var(--r-2); background: var(--soft); color: var(--on-soft); }
  .first p { flex: 1 1 240px; }
  .view { flex: 1; min-height: 0; }
  @media (max-width: 980px) { .modes { display: none; } .mode { display: block; } }
  @media (max-width: 620px) { header { padding-inline: 8px; } h1 { font-size: 15px; } }
</style>
