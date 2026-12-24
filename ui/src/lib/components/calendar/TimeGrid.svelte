<script lang="ts">
  // One day or several with their hours. A click makes an event, dragging one for as long; events are dragged to
  // another time, or longer at their lower edge. Everything of that can be done with the keyboard in the form as well.
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Occurrence } from '$lib/ipc/client';
  import { cal, keyOf, movable, shift, type Slot } from '$lib/state/calendar.svelte';
  import { router } from '$lib/state/router.svelte';
  import { arrange, dateKey, daysBetween, daysOf, fromWholeDay, isLong, lanes, minutesOn, seconds, span, timeOn, timeText, toWholeDay } from '$lib/util/calendar';
  import { columnAt, far, follow, swallowClick } from '$lib/util/drag';
  import { dayNumber, fmt, longDay } from '$lib/util/format';
  import { onMount, untrack } from 'svelte';
  import EventButton from './EventButton.svelte';

  let { days, now }: { days: Date[]; now: Date } = $props();
  const HOUR = 48, STEP = 15, DAY_MINUTES = 24 * 60;

  const long = $derived(lanes(days, cal.events.filter(isLong)));
  const rows = $derived(Math.max(0, ...long.map((b) => b.lane + 1)));
  const short = $derived(cal.events.filter((o) => !isLong(o)));
  const columns = $derived(days.map((day) => ({
    day, today: day.toDateString() === now.toDateString(),
    events: arrange(day, short.filter((o) => { const [a, b] = daysOf(o); return daysBetween(a, day) >= 0 && daysBetween(day, b) >= 0; })),
  })));

  let grid: HTMLElement, body: HTMLElement;
  let above = $state<HTMLElement>();
  /** A time that is being chosen, or was chosen and is being given a name. */
  let choosing = $state.raw<Slot | null>(null);
  const chosen = $derived(choosing ?? cal.creating?.slot ?? null);

  // The working day is in sight, or the present hour, or what begins before that.
  onMount(() => untrack(() => {
    const first = Math.min(...short.map((o) => minutesOn(days.find((d) => d.toDateString() === daysOf(o)[0].toDateString()) ?? days[0]!, o.start)), 8 * 60);
    const present = now.getHours() * 60;
    const from = columns.some((c) => c.today) ? Math.max(0, Math.min(present - 90, 17 * 60, Math.max(first, present - 240))) : first;
    body.scrollTop = ((from - 20) / 60) * HOUR;
  }));

  const minutesAt = (e: PointerEvent): number => {
    const y = ((e.clientY - grid.getBoundingClientRect().top) / HOUR) * 60;
    return Math.max(0, Math.min(DAY_MINUTES, y));
  };
  const down = (n: number) => Math.floor(n / STEP) * STEP;
  const dayAt = (e: PointerEvent, of: Element = grid) => days[columnAt(of, e.clientX, days.length)]!;
  /** What is out of sight comes into it while something is dragged there. */
  function roll(e: PointerEvent): void {
    const r = body.getBoundingClientRect();
    if (e.clientY < r.top + 24) body.scrollTop -= 12;
    else if (e.clientY > r.bottom - 24) body.scrollTop += 12;
  }

  function begin(e: PointerEvent): void {
    // Fingers scroll here. For them there is the click below.
    if (e.button !== 0 || e.pointerType === 'touch' || cal.justClosed() || (e.target as Element).closest('[data-event]')) return;
    const day = dayAt(e), at = down(minutesAt(e));
    let last = e, slot: Slot | null = null;
    follow(e, {
      move: (m) => {
        last = m;
        if (!slot && !far(e, m)) return;
        roll(m);
        const to = down(minutesAt(m));
        slot = choosing = { start: timeOn(day, Math.min(at, to)), end: timeOn(day, Math.max(at, to) + STEP), all_day: false };
      },
      done: () => { swallowClick(); choosing = null; name(slot ?? hourAt(day, at), last); },
      cancel: () => (choosing = null),
    });
  }
  const hourAt = (day: Date, at: number): Slot => { const from = Math.min(Math.floor(at / 30) * 30, DAY_MINUTES - 30); return { start: timeOn(day, from), end: timeOn(day, Math.min(from + 60, DAY_MINUTES)), all_day: false }; };
  const name = (slot: Slot, e: MouseEvent) => { if (cal.canCreate()) cal.creating = { slot, anchor: { x: e.clientX, y: e.clientY } }; };
  /** With a finger. */
  function tap(e: MouseEvent): void {
    if (cal.justClosed(400) || (e.target as Element).closest('[data-event]')) return;
    const p = e as PointerEvent;
    name(hourAt(dayAt(p), minutesAt(p)), e);
  }

  /** `edge`: only its end moves. */
  function drag(o: Occurrence, e: PointerEvent, edge: boolean): void {
    if (e.button !== 0 || e.pointerType === 'touch' || !movable(o)) return;
    e.stopPropagation();
    const from = dayAt(e), at = minutesAt(e);
    const begins = new Date(o.start * 1000);
    let slot: Slot | null = null;
    follow(e, {
      move: (m) => {
        if (!slot && !far(e, m)) return;
        roll(m);
        const by = Math.round((minutesAt(m) - at) / STEP) * STEP;
        if (edge) {
          const day = new Date(begins.getFullYear(), begins.getMonth(), begins.getDate());
          const least = o.start + STEP * 60;
          const end = new Date(o.end * 1000);
          slot = { ...pick(o), end: Math.max(least, timeOn(day, daysBetween(day, end) * DAY_MINUTES + end.getHours() * 60 + end.getMinutes() + by)) };
        } else {
          const moved = shift(o, daysBetween(from, dayAt(m)));
          slot = { start: moved.start + by * 60, end: moved.end + by * 60, all_day: false };
        }
        cal.moved = { key: keyOf(o), slot };
      },
      done: () => { if (slot) { swallowClick(); cal.start(cal.move(o, slot)); } },
      cancel: () => (cal.moved = null),
    });
  }
  const pick = (o: Slot): Slot => ({ start: o.start, end: o.end, all_day: o.all_day });

  // ── Whole days, above the hours ──

  function beginAbove(e: PointerEvent): void {
    if (e.button !== 0 || !above || cal.justClosed() || (e.target as Element).closest('[data-event]')) return;
    const from = columnAt(above, e.clientX, days.length);
    let to = from, last = e;
    const slot = (): Slot => ({ start: toWholeDay(days[Math.min(from, to)]!), end: toWholeDay(days[Math.max(from, to)]!), all_day: true });
    follow(e, {
      move: (m) => { last = m; to = columnAt(above!, m.clientX, days.length); choosing = slot(); },
      done: () => { swallowClick(); choosing = null; name(slot(), last); },
      cancel: () => (choosing = null),
    });
  }
  function dragAbove(o: Occurrence, e: PointerEvent): void {
    if (e.button !== 0 || e.pointerType === 'touch' || !above || !movable(o)) return;
    e.stopPropagation();
    const from = columnAt(above, e.clientX, days.length);
    let slot: Slot | null = null;
    follow(e, {
      move: (m) => { if (slot || far(e, m)) cal.moved = { key: keyOf(o), slot: (slot = pick(shift(o, columnAt(above!, m.clientX, days.length) - from))) }; },
      done: () => { if (slot) { swallowClick(); cal.start(cal.move(o, slot)); } },
      cancel: () => (cal.moved = null),
    });
  }
  const allDay = $derived(chosen?.all_day ? [daysBetween(days[0]!, fromWholeDay(chosen.start)), daysBetween(days[0]!, fromWholeDay(chosen.end))] as const : null);
</script>

<div class="times" style="--n:{days.length}">
  <div class="head">
    <span class="corner"></span>
    {#each columns as { day, today } (day.getTime())}
      <h2 class={{ today }}>
        <button type="button" aria-label={longDay(day)} aria-current={today ? 'date' : undefined} onclick={() => router.go({ page: 'calendar', mode: 'day', date: dateKey(day) })}>
          <span class="name">{fmt({ weekday: 'short' }).format(day)}</span><b class="num">{dayNumber(day)}</b>
        </button>
      </h2>
    {/each}
  </div>
  <div class="all">
    <span class="corner">{t('calendar.allDay')}</span>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="above" bind:this={above} style="height:{Math.min(Math.max(rows, 1), 6) * 23 + 6}px" onpointerdown={beginAbove}>
      {#if allDay}<span class="slot flat" style="inset-inline-start:calc({allDay[0]} * 100% / var(--n));width:calc({allDay[1] - allDay[0] + 1} * 100% / var(--n))"></span>{/if}
      {#each long as b (keyOf(b.event))}
        <div class="bar" style="top:{b.lane * 23 + 2}px;inset-inline-start:calc({b.from} * 100% / var(--n));width:calc({b.days} * 100% / var(--n) - 3px)">
          <EventButton event={b.event} look="bar" before={b.before} after={b.after} time={!b.before} onpointerdown={(e) => dragAbove(b.event, e)} />
        </div>
      {/each}
    </div>
  </div>
  <div class="scroll body" bind:this={body}>
    <div class="hours" aria-hidden="true">{#each { length: 23 } as _, h (h)}<span class="num" style="top:{(h + 1) * HOUR}px">{fmt({ hour: 'numeric' }).format(new Date(2024, 0, 1, h + 1))}</span>{/each}</div>
    <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
    <div class="grid" bind:this={grid} style="height:{24 * HOUR}px;--hour:{HOUR}px" onpointerdown={begin} onclick={tap}>
      {#each columns as { day, today, events } (day.getTime())}
        <div class={['day', { today }]} role="group" aria-label={longDay(day)}>
          {#if chosen && !chosen.all_day && new Date(chosen.start * 1000).toDateString() === day.toDateString()}
            {const [from, to] = $derived([minutesOn(day, chosen.start), minutesOn(day, chosen.end)])}
            <span class="slot" style="top:{(from / 60) * HOUR}px;height:{((to - from) / 60) * HOUR - 2}px">{span(chosen)}</span>
          {/if}
          {#each events as p (keyOf(p.event))}
            {const height = $derived(((p.to - p.from) / 60) * HOUR - 2)}
            <div class="place" style="top:{(p.from / 60) * HOUR}px;height:{height}px;inset-inline-start:calc({p.column} * 100% / {p.columns});width:calc({p.span} * 100% / {p.columns} - 3px)">
              <EventButton event={p.event} look="block" low={height < 34} onpointerdown={(e) => drag(p.event, e, false)} />
              {#if movable(p.event)}<span class="edge" onpointerdown={(e) => drag(p.event, e, true)}></span>{/if}
            </div>
          {/each}
          {#if today}<span class="now" style="top:{((now.getHours() * 60 + now.getMinutes()) / 60) * HOUR}px" title={timeText(seconds(now))}></span>{/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .times { --gutter: 58px; display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .head, .all { display: grid; flex: none; grid-template-columns: var(--gutter) minmax(0, 1fr); padding-inline-end: 10px; }
  .head { grid-template-columns: var(--gutter) repeat(var(--n), minmax(0, 1fr)); }
  h2 { font-size: 12px; font-weight: 600; text-align: center; }
  h2 button { display: inline-grid; justify-items: center; gap: 1px; padding: 4px 8px; border-radius: var(--r-2); color: var(--text-2); }
  h2 button:hover { background: var(--hover); }
  h2 b { display: grid; place-items: center; min-width: 32px; height: 32px; border-radius: 50%; color: var(--text); font-size: 18px; font-weight: 500; }
  .today .name { color: var(--accent); }
  .today b { background: var(--accent); color: var(--on-accent); font-weight: 650; }
  .corner { align-self: center; padding-inline-end: 8px; color: var(--text-3); font-size: 11px; text-align: end; }
  .all { border-bottom: 1px solid var(--line-2); }
  .above { position: relative; overflow: hidden auto; scrollbar-width: none; }
  .bar { position: absolute; }
  .body { flex: 1; min-height: 0; display: grid; grid-template-columns: var(--gutter) minmax(0, 1fr); overflow-y: scroll; }
  .hours { position: relative; }
  .hours span { position: absolute; inset-inline-end: 8px; transform: translateY(-50%); color: var(--text-3); font-size: 11px; white-space: nowrap; }
  .grid { position: relative; display: grid; grid-template-columns: repeat(var(--n), minmax(0, 1fr)); background: repeating-linear-gradient(var(--line) 0 1px, transparent 1px var(--hour)); cursor: default; }
  .day { position: relative; border-inline-start: 1px solid var(--line); }
  .day.today { background: color-mix(in srgb, var(--accent) 4%, transparent); }
  .place { position: absolute; }
  .edge { position: absolute; inset: auto 0 0; height: 6px; cursor: ns-resize; }
  .slot { position: absolute; z-index: 1; inset-inline: 0 3px; padding: 2px 8px; border: 1px solid var(--accent); border-radius: var(--r-1); background: var(--soft); color: var(--on-soft); font-size: 12px; font-weight: 600; pointer-events: none; overflow: hidden; }
  .flat { inset-block: 2px 3px; }
  .now { position: absolute; z-index: 2; inset-inline: -1px 0; height: 2px; background: var(--danger); pointer-events: none; }
  .now::before { content: ''; position: absolute; inset-inline-start: -4px; top: -4px; width: 10px; height: 10px; border-radius: 50%; background: var(--danger); }
  @media (max-width: 620px) { .times { --gutter: 44px; } h2 button { padding-inline: 2px; } .corner { font-size: 10px; } }
</style>
