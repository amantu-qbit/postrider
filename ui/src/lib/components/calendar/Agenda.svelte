<script lang="ts">
  // What comes next, day by day. Days without anything are left out.
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Occurrence } from '$lib/ipc/client';
  import { cal, keyOf, refOf } from '$lib/state/calendar.svelte';
  import { daysBetween, daysOf, span, timeText } from '$lib/util/calendar';
  import { dayNumber, fmt, longDay } from '$lib/util/format';
  import { visible } from '$lib/util/visible';
  import Empty from '../form/Empty.svelte';
  import Icon from '../Icon.svelte';

  let { days, now }: { days: Date[]; now: Date } = $props();
  const lists = $derived(days.map((day) => ({
    day, today: day.toDateString() === now.toDateString(),
    events: cal.events.filter((o) => { const [a, b] = daysOf(o); return daysBetween(a, day) >= 0 && daysBetween(day, b) >= 0; }),
  })).filter((d) => d.events.length > 0));
  /** On this day. What goes on over midnight has another one on each day. */
  function time(o: Occurrence, day: Date): string {
    if (o.all_day) return t('calendar.allDay');
    const [first, last] = daysOf(o);
    const [begins, ends] = [daysBetween(first, day) === 0, daysBetween(day, last) === 0];
    if (begins && ends) return span(o);
    return begins ? t('calendar.fromTime', { time: timeText(o.start) }) : ends ? t('calendar.untilTime', { time: timeText(o.end) }) : t('calendar.allDay');
  }
</script>

<div class="scroll agenda">
  {#each lists as { day, today, events } (day.getTime())}
    <section class={{ today }} aria-label={longDay(day)}>
      <h2><b class="num">{dayNumber(day)}</b><span>{fmt({ weekday: 'long' }).format(day)}<small>{fmt({ month: 'long', year: 'numeric' }).format(day)}</small></span></h2>
      <ul>
        {#each events as o (keyOf(o))}
          <li>
            <button type="button" class={{ gone: o.status === 'cancelled' || o.my_response === 'declined' }} data-event={keyOf(o)} aria-haspopup="dialog" onclick={(e) => (cal.looking = { event: refOf(o), anchor: e.currentTarget })}>
              <span class="dot" style="background:{cal.color(o)}"></span><span class="time num">{time(o, day)}</span>
              <span class="what"><b dir="auto">{visible(o.title).trim() || t('message.untitledEvent')}</b>{#if o.location}<small dir="auto">{visible(o.location)}</small>{/if}</span>
              {#if o.state === 'conflict'}<Icon name="warning" size={16} />{/if}
            </button>
          </li>
        {/each}
      </ul>
    </section>
  {:else}
    {#if !cal.loading}<Empty icon="calendar"><p>{cal.search.trim() ? t('calendar.noEventHasTheseWords') : t('calendar.noEventsInTheseDays')}</p></Empty>{/if}
  {/each}
</div>

<style>
  .agenda { height: 100%; padding: 4px 16px 24px; }
  section { display: grid; grid-template-columns: 170px minmax(0, 1fr); gap: 12px; padding: 12px 0; border-bottom: 1px solid var(--line); }
  h2 { display: flex; align-items: center; gap: 10px; height: 44px; font-size: 13px; font-weight: 600; }
  h2 b { display: grid; place-items: center; flex: none; width: 38px; height: 38px; border-radius: 50%; font-size: 19px; font-weight: 550; }
  .today h2 b { background: var(--accent); color: var(--on-accent); }
  small { display: block; color: var(--text-3); font-size: 12px; font-weight: 400; }
  ul { margin: 0; padding: 0; list-style: none; }
  li button { display: flex; align-items: center; gap: 12px; width: 100%; min-height: 44px; padding: 6px 10px; border-radius: var(--r-2); text-align: start; }
  li button:hover { background: var(--hover); }
  .dot { flex: none; width: 10px; height: 10px; border-radius: 50%; }
  .time { flex: 0 0 132px; color: var(--text-2); }
  .what { min-width: 0; overflow-wrap: anywhere; }
  .what b { font-weight: 600; }
  .gone b { text-decoration: line-through; color: var(--text-2); }
  li :global(svg) { margin-inline-start: auto; color: var(--warn); }
  @media (max-width: 760px) { section { grid-template-columns: minmax(0, 1fr); gap: 0; } .time { flex-basis: 104px; } }
</style>
