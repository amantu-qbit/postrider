<script lang="ts">
  // Next to the calendar: a small month to go somewhere, the calendars, and accounts whose calendars could be shown.
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import { rpc, RpcError, type Calendar, type CalendarSource } from '$lib/ipc/client';
  import { calendar as keys } from '$lib/state/calendar-keys.svelte';
  import { cal } from '$lib/state/calendar.svelte';
  import { router } from '$lib/state/router.svelte';
  import { attempt, dialogs, floating } from '$lib/state/ui.svelte';
  import { dateKey, dayOf, shownDays, weekdayName, weekdayOf } from '$lib/util/calendar';
  import { ago, dayNumber, fmt, longDay } from '$lib/util/format';
  import { monthGrid } from '$lib/util/time';
  import Failure from '../form/Failure.svelte';
  import Icon from '../Icon.svelte';
  import IconButton from '../IconButton.svelte';
  import type { MenuItem } from '../Menu.svelte';
  import CalendarDialog from './CalendarDialog.svelte';
  import PasswordDialog from './PasswordDialog.svelte';

  let { narrow, ongo }: { narrow: boolean; ongo: () => void } = $props();
  const route = $derived(router.route.page === 'calendar' ? router.route : null);
  const at = $derived(dayOf(route?.date ?? '') ?? new Date());
  let turned = $state(0);
  // Whoever goes elsewhere sees that month here.
  $effect(() => { if (route?.date) turned = 0; });
  const month = $derived(new Date(at.getFullYear(), at.getMonth() + turned, 1));
  const days = $derived(monthGrid(month.getFullYear(), month.getMonth(), cal.first));
  const shown = $derived(new Set(route && route.mode !== 'month' && route.mode !== 'agenda' ? shownDays(route.mode, at, cal.first).map((d) => d.toDateString()) : [at.toDateString()]));
  const today = new Date().toDateString();

  let changing = $state.raw<Calendar | null>(null);
  let signing = $state.raw<CalendarSource | null>(null);
  const of = (s: CalendarSource) => (cal.info?.calendars ?? []).filter((c) => c.source_id === s.id);
  const offers = $derived([...(cal.info?.offers ?? [])].sort((a, b) => Number(a.access.type === 'none') - Number(b.access.type === 'none')));

  function calendarMenu(c: Calendar, e: MouseEvent): void {
    e.preventDefault();
    const items: MenuItem[] = [
      { label: t('calendar.nameAndColour'), icon: 'edit', run: () => (changing = c) },
      { label: t('calendar.showOnlyThisOne'), icon: 'eye', run: () => attempt(only(c)) },
    ];
    if (c.writable && !c.is_default) items.push({ label: t('calendar.newEventsGoHere'), icon: 'calendarplus', run: () => attempt(cal.change(c, { is_default: true })) });
    floating.openMenu(e.type === 'contextmenu' ? { x: e.clientX, y: e.clientY } : (e.currentTarget as Element), c.name, items);
  }
  async function only(c: Calendar): Promise<void> {
    for (const x of cal.info?.calendars ?? []) if (x.visible !== (x.id === c.id)) await cal.change(x, { visible: x.id === c.id });
  }
  function sourceMenu(s: CalendarSource, e: MouseEvent): void {
    const items: MenuItem[] = [{ label: t('calendar.checkForChanges'), icon: 'refresh', run: () => attempt(rpc('calendars.sync_now', {})) }];
    if (s.account_id === null) items.push({ label: t('calendar.nameAndPassword'), icon: 'key', run: () => (signing = s) });
    items.push('separator', { label: t('calendar.stopShowingTheseCalendars'), icon: 'close', danger: true, run: () => attempt(disconnect(s)) });
    floating.openMenu(e.currentTarget as Element, s.name, items, 'end');
  }
  async function disconnect(s: CalendarSource): Promise<void> {
    if (!(await dialogs.confirm({ title: t('calendar.stopShowingTheCalendarsOf', { name: s.name }), text: t('calendar.theyAreTakenOffThisComputer'), confirm: t('calendar.stopShowingThem'), danger: true }))) return;
    await rpc('calendars.disconnect', { source_id: s.id });
    await Promise.all([cal.loadInfo(), cal.load()]);
  }
  function putRight(s: CalendarSource): void {
    if (s.account_id === null) signing = s;
    else if (cal.info?.offers.some((o) => o.account_id === s.account_id)) cal.connecting = { account_id: s.account_id };
    else router.putRight(s.account_id);
  }
</script>

<div class={['side', { narrow }]}>
  <button type="button" class="create" title={narrow ? t('calendar.newEventC') : 'C'} onclick={() => { ongo(); keys.handle?.create(); }}>
    <Icon name="calendarplus" size={20} />{#if narrow}<span class="visually-hidden">{t('calendar.newEvent')}</span>{:else}{t('calendar.newEvent')}{/if}
  </button>
  {#if !narrow}
    <div class="scroll rest">
      <section class="month" aria-label={t('calendar.goToADay')}>
        <header><h2>{fmt({ month: 'long', year: 'numeric' }).format(month)}</h2>
          <IconButton small icon="left" label={t('time.previousMonth')} onclick={() => turned--} /><IconButton small icon="right" label={t('time.nextMonth')} onclick={() => turned++} /></header>
        <div class="days">
          {#each days.slice(0, 7) as d (d.getTime())}<span aria-hidden="true">{weekdayName(weekdayOf(d), 'narrow')}</span>{/each}
          {#each days as d (d.getTime())}
            <button type="button" class={['num', { other: d.getMonth() !== month.getMonth(), today: d.toDateString() === today, shown: shown.has(d.toDateString()) }]} aria-label={longDay(d)} aria-current={d.toDateString() === today ? 'date' : undefined}
              onclick={() => { ongo(); router.go({ page: 'calendar', mode: route?.mode ?? 'day', date: dateKey(d) }); }}>{dayNumber(d)}</button>
          {/each}
        </div>
      </section>

      {#if cal.infoError}<Failure error={cal.infoError} what={t('calendar.calendarsCouldNotBeLoaded')}><button type="button" onclick={cal.loadInfo}>{t('common.tryAgain')}</button></Failure>{/if}
      {#each cal.info?.sources ?? [] as s (s.id)}
        <section aria-label={s.name}>
          <header><h2 class="ellipsis" title={s.last_sync ? `${s.name} · ${s.host} · ${ago(s.last_sync)}` : `${s.name} · ${s.host}`}>{s.name}</h2>
            <span class={['state', { spin: s.syncing }]}><IconButton small icon={s.syncing ? 'refresh' : 'dots'} label={t('calendar.optionsFor', { name: s.name })} onclick={(e) => sourceMenu(s, e)} /></span></header>
          {#if s.error}
            {const error = $derived(RpcError.from(s.error))}
            <p class="error"><Icon name="warning" size={15} /><span>{engine(error.message)}
              {#if error.kind === 'auth'}<button type="button" class="inline-link" onclick={() => putRight(s)}>{t('accounts.signInAgain')}</button>{:else if error.detail}<button type="button" class="inline-link" onclick={() => dialogs.details(error)}>{t('common.details')}</button>{/if}</span></p>
          {/if}
          <ul>
            {#each of(s) as c (c.id)}
              <li>
                <label oncontextmenu={(e) => calendarMenu(c, e)} style="--c:{c.color}">
                  <input type="checkbox" checked={c.visible} onchange={(e) => attempt(cal.change(c, { visible: e.currentTarget.checked }))} />
                  <span class="ellipsis" title={c.name}>{c.name}</span>{#if !c.writable}<Icon name="lock" size={13} />{/if}
                </label>
                <IconButton small icon="dots" label={t('calendar.optionsFor', { name: c.name })} onclick={(e) => calendarMenu(c, e)} />
              </li>
            {/each}
          </ul>
        </section>
      {/each}
      {#if cal.info}
        <section aria-label={t('calendar.moreCalendars')}>
          {#each offers as o (o.account_id)}
            {const none = $derived(o.access.type === 'none')}
            <button type="button" class={['offer', { none }]} onclick={() => (cal.connecting = { account_id: o.account_id })}><Icon name={none ? 'info' : 'plus'} size={16} /><span>{none ? t('calendar.thisAccountHasNoCalendars') : t('calendar.showTheCalendarsOfThisAccount')}<small class="ellipsis">{o.name}</small></span></button>
          {/each}
          <button type="button" class="offer" onclick={() => (cal.connecting = { account_id: null })}><Icon name="server" size={16} /><span>{t('calendar.addACalendarServer')}</span></button>
        </section>
      {/if}
    </div>
  {:else}<div class="rest"></div>{/if}
</div>

{#if changing}{#key changing}<CalendarDialog calendar={changing} onclose={() => (changing = null)} />{/key}{/if}
{#if signing}{#key signing}<PasswordDialog source={signing} onclose={() => (signing = null)} />{/key}{/if}

<style>
  .side { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .create {
    display: inline-flex; align-items: center; gap: 12px; align-self: flex-start; flex: none; height: 48px; margin: 8px 0 14px 12px; padding: 0 22px 0 16px;
    border-radius: 16px; background: var(--accent); color: var(--on-accent); font-weight: 620; font-size: 14.5px; box-shadow: var(--shadow-1); transition: background-color 0.12s var(--ease);
  }
  .create:hover { background: var(--accent-hover); box-shadow: var(--shadow-2); }
  .narrow .create { align-self: center; width: 48px; margin-inline: 0; padding: 0; justify-content: center; }
  .rest { flex: 1; min-height: 0; padding: 0 10px 14px 16px; }
  section { margin-bottom: 16px; }
  header { display: flex; align-items: center; height: 32px; }
  h2 { flex: 1; min-width: 0; padding-inline-start: 8px; font-size: 12.5px; font-weight: 650; color: var(--text-2); }
  .days { display: grid; grid-template-columns: repeat(7, 1fr); justify-items: center; row-gap: 1px; font-size: 11.5px; }
  .days span { height: 22px; color: var(--text-3); line-height: 22px; }
  .days button { width: 27px; height: 27px; border-radius: 50%; }
  .days button:hover { background: var(--press); }
  .days .other { color: var(--text-3); }
  .days .shown { background: var(--selected); }
  .days .today { background: var(--accent); color: var(--on-accent); font-weight: 650; }
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; border-radius: 8px; }
  li:hover { background: var(--hover); }
  li > :global(button) { opacity: 0; }
  li:hover > :global(button), li > :global(button:focus-visible) { opacity: 1; }
  label { flex: 1; display: flex; align-items: center; gap: 10px; min-width: 0; min-height: 32px; padding-inline-start: 8px; }
  label > :global(svg) { flex: none; color: var(--text-3); }
  input { appearance: none; flex: none; display: grid; place-items: center; width: 17px; height: 17px; margin: 0; border: 2px solid var(--c); border-radius: 5px; }
  input:checked { background: var(--c); }
  input:checked::after { content: ''; width: 9px; height: 5px; margin-top: -2px; border: solid #fff; border-width: 0 0 2px 2px; rotate: -45deg; }
  .error { display: flex; gap: 8px; padding: 2px 8px 6px; color: var(--danger); font-size: 12.5px; line-height: 1.4; overflow-wrap: anywhere; }
  .error > :global(svg) { flex: none; margin-top: 2px; }
  .offer { display: flex; align-items: flex-start; gap: 10px; width: 100%; padding: 8px; border-radius: 8px; color: var(--accent); font-weight: 600; text-align: start; }
  .offer:hover { background: var(--hover); }
  .offer span { min-width: 0; }
  .offer.none { color: var(--text-2); font-weight: 400; }
  .offer small { display: block; color: var(--text-3); font-weight: 400; }
  .spin :global(svg) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (forced-colors: active) { input { forced-color-adjust: none; } }
  @media (hover: none) { li > :global(button) { opacity: 1; } }
</style>
