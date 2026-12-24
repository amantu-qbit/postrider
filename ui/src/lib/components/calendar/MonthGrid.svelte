<script lang="ts">
  // Weeks below each other. What has no room in a day is counted, and the count leads to the day.
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import type { Occurrence } from '$lib/ipc/client';
  import { cal, keyOf, movable, shift, type Slot } from '$lib/state/calendar.svelte';
  import { router } from '$lib/state/router.svelte';
  import { dateKey, daysBetween, fromWholeDay, hidden, isLong, lanes, toWholeDay } from '$lib/util/calendar';
  import { columnAt, far, follow, swallowClick } from '$lib/util/drag';
  import { dayNumber, fmt, longDay } from '$lib/util/format';
  import EventButton from './EventButton.svelte';

  let { days, month, now }: { days: Date[]; month: number; now: Date } = $props();
  const LINE = 23, HEAD = 28;
  let height = $state(600);
  const weeks = $derived(Array.from({ length: days.length / 7 }, (_, i) => days.slice(i * 7, i * 7 + 7)));
  const room = $derived(Math.max(1, Math.floor((height / weeks.length - HEAD - 2) / LINE)));
  const laid = $derived(weeks.map((week) => {
    const bars = lanes(week, cal.events);
    const more = hidden(bars, 7, room);
    // The last line of a day with more than that is for the count.
    return { week, more, bars: bars.filter((b) => b.lane < room - 1 || (b.lane === room - 1 && !more.slice(b.from, b.from + b.days).some(Boolean))) };
  }));

  let grid: HTMLElement;
  let choosing = $state.raw<Slot | null>(null);
  const chosen = $derived(choosing ?? cal.creating?.slot ?? null);
  const inSlot = (d: Date): boolean => !!chosen?.all_day && daysBetween(fromWholeDay(chosen.start), d) >= 0 && daysBetween(d, fromWholeDay(chosen.end)) >= 0;
  function at(e: PointerEvent): number {
    const r = grid.getBoundingClientRect();
    const row = Math.min(weeks.length - 1, Math.max(0, Math.floor(((e.clientY - r.top) / r.height) * weeks.length)));
    return row * 7 + columnAt(grid, e.clientX, 7);
  }

  function begin(e: PointerEvent): void {
    if (e.button !== 0 || e.pointerType === 'touch' || cal.justClosed() || (e.target as Element).closest('button')) return;
    const from = at(e);
    let to = from, last = e;
    const slot = (): Slot => ({ start: toWholeDay(days[Math.min(from, to)]!), end: toWholeDay(days[Math.max(from, to)]!), all_day: true });
    follow(e, {
      move: (m) => { last = m; to = at(m); choosing = slot(); },
      done: () => { swallowClick(); choosing = null; name(slot(), last); },
      cancel: () => (choosing = null),
    });
  }
  const name = (slot: Slot, e: MouseEvent) => { if (cal.canCreate()) cal.creating = { slot, anchor: { x: e.clientX, y: e.clientY } }; };
  /** With a finger. */
  function tap(e: MouseEvent): void {
    if (cal.justClosed(400) || (e.target as Element).closest('button')) return;
    const day = toWholeDay(days[at(e as PointerEvent)]!);
    name({ start: day, end: day, all_day: true }, e);
  }
  function drag(o: Occurrence, e: PointerEvent): void {
    if (e.button !== 0 || e.pointerType === 'touch' || !movable(o)) return;
    e.stopPropagation();
    const from = at(e);
    let slot: Slot | null = null;
    follow(e, {
      move: (m) => {
        if (!slot && !far(e, m)) return;
        const { start, end, all_day } = shift(o, at(m) - from);
        slot = { start, end, all_day };
        cal.moved = { key: keyOf(o), slot };
      },
      done: () => { if (slot) { swallowClick(); cal.start(cal.move(o, slot)); } },
      cancel: () => (cal.moved = null),
    });
  }
  const show = (d: Date) => router.go({ page: 'calendar', mode: 'day', date: dateKey(d) });
</script>

{#snippet word(text: string)}<span>{text}</span>{/snippet}

<div class="month">
  <div class="names" aria-hidden="true">{#each days.slice(0, 7) as d (d.getTime())}<span>{fmt({ weekday: 'short' }).format(d)}</span>{/each}</div>
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div class="grid" bind:this={grid} bind:clientHeight={height} style="--rows:{weeks.length}" onpointerdown={begin} onclick={tap}>
    {#each laid as { week, bars, more } (week[0]!.getTime())}
      <div class="week">
        {#each week as d, i (d.getTime())}
          {const today = $derived(d.toDateString() === now.toDateString())}
          <div class={['day', { other: d.getMonth() !== month, today, chosen: inSlot(d) }]} style="grid-column:{i + 1}">
            <h2><button type="button" class="num" aria-label={longDay(d)} aria-current={today ? 'date' : undefined} onclick={() => show(d)}>{d.getDate() === 1 && !today ? fmt({ day: 'numeric', month: 'short' }).format(d) : dayNumber(d)}</button></h2>
            {#if more[i]}<button type="button" class="more" style="top:{HEAD + (room - 1) * LINE}px" aria-label={t('calendar.showMoreEvents', { count: more[i], day: longDay(d, false) })} onclick={() => show(d)}><T k="calendar.countMore" values={{ n: more[i] }} more={word} /></button>{/if}
          </div>
        {/each}
        {#each bars as b (keyOf(b.event))}
          <div class="event" style="top:{HEAD + b.lane * LINE}px;inset-inline-start:calc({b.from} * 100% / 7 + 3px);width:calc({b.days} * 100% / 7 - 6px)">
            <EventButton event={b.event} look={isLong(b.event) || b.days > 1 ? 'bar' : 'line'} before={b.before} after={b.after} time={!b.before} onpointerdown={(e) => drag(b.event, e)} />
          </div>
        {/each}
      </div>
    {/each}
  </div>
</div>

<style>
  .month { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .names { display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); flex: none; padding: 2px 0 6px; border-bottom: 1px solid var(--line-2); color: var(--text-2); font-size: 12px; font-weight: 600; text-align: center; }
  .grid { flex: 1; min-height: 0; display: grid; grid-template-rows: repeat(var(--rows), minmax(0, 1fr)); cursor: default; }
  .week { position: relative; display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); min-height: 0; overflow: hidden; border-bottom: 1px solid var(--line); }
  .week:last-child { border-bottom: 0; }
  .day { position: relative; grid-row: 1; min-width: 0; border-inline-start: 1px solid var(--line); }
  .day:first-child { border-inline-start: 0; }
  .day.other { background: var(--read); }
  .day.chosen { background: var(--soft); }
  h2 { display: grid; justify-items: center; font-size: 12px; }
  h2 button { min-width: 24px; height: 24px; margin-top: 2px; padding: 0 5px; border-radius: 12px; font-weight: 550; white-space: nowrap; }
  h2 button:hover { background: var(--hover); }
  .other h2 button { color: var(--text-3); }
  .today h2 button { background: var(--accent); color: var(--on-accent); font-weight: 650; }
  .more { position: absolute; inset-inline: 3px; height: 21px; padding: 0 6px; border-radius: var(--r-1); color: var(--text-2); font-size: 12px; font-weight: 600; text-align: start; white-space: nowrap; overflow: hidden; }
  .more:hover { background: var(--hover); color: var(--text); }
  .event { position: absolute; }
  @media (max-width: 620px) { .more span { display: none; } }
</style>
