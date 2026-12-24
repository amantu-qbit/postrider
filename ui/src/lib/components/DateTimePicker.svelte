<script lang="ts">
  import { along, t } from '$lib/i18n/i18n.svelte';
  import { fmt } from '$lib/util/format';
  import { fieldTime, firstWeekday, monthGrid, parseTime } from '$lib/util/time';
  import { flushSync, onMount, untrack } from 'svelte';
  import IconButton from './IconButton.svelte';

  /** `at`: what is preselected, in seconds. Only times in the future can be chosen. */
  let { at, confirm, onpick, onback }: { at: number; confirm: string; onpick: (at: number) => void; onback: () => void } = $props();

  const start = untrack(() => new Date(at * 1000));
  let day = $state.raw(new Date(start.getFullYear(), start.getMonth(), start.getDate()));
  let month = $state.raw({ y: start.getFullYear(), m: start.getMonth() });
  let time = $state(fieldTime(start.getHours() * 60 + start.getMinutes()));

  const first = firstWeekday();
  const today = new Date(new Date().setHours(0, 0, 0, 0));
  const days = $derived(monthGrid(month.y, month.m, first));
  // The grid is a month of this calendar, also where the usual one is another.
  const calendar = 'gregory';
  const title = $derived(fmt({ month: 'long', year: 'numeric', calendar }).format(new Date(month.y, month.m, 1)));
  const whole = fmt({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric', calendar });
  const minutes = $derived(parseTime(time));
  const result = $derived(minutes === null ? null : Math.floor(new Date(day.getFullYear(), day.getMonth(), day.getDate(), Math.floor(minutes / 60), minutes % 60).getTime() / 1000));
  const valid = $derived(result !== null && result * 1000 > Date.now());
  const weekday = fmt({ weekday: 'narrow' });

  const turn = (by: number) => { const d = new Date(month.y, month.m + by, 1); month = { y: d.getFullYear(), m: d.getMonth() }; };
  let grid: HTMLDivElement;
  // The button that led here is gone; without this the keyboard would be nowhere.
  onMount(() => grid.querySelector<HTMLElement>('[aria-pressed=true]')?.focus());
  function onkeydown(e: KeyboardEvent): void {
    const by = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[along(e.key)];
    if (!by) return;
    e.preventDefault();
    e.stopPropagation();
    const next = new Date(day.getFullYear(), day.getMonth(), day.getDate() + by);
    if (next < today) return;
    day = next;
    month = { y: next.getFullYear(), m: next.getMonth() };
    // At once and not with the next frame, or a quick Tab would be undone.
    flushSync();
    grid.querySelector<HTMLElement>('[aria-pressed=true]')?.focus();
  }
</script>

<form onsubmit={(e) => { e.preventDefault(); if (valid) onpick(result!); }}>
  <div class="head">
    <IconButton small icon="left" label={t('time.previousMonth')} disabled={month.y === today.getFullYear() && month.m === today.getMonth()} onclick={() => turn(-1)} />
    <b aria-live="polite">{title}</b>
    <IconButton small icon="right" label={t('time.nextMonth')} onclick={() => turn(1)} />
  </div>
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div bind:this={grid} class="grid num" role="group" aria-label={title} {onkeydown}>
    {#each days.slice(0, 7) as d (d.getDay())}<span class="wd" aria-hidden="true">{weekday.format(d)}</span>{/each}
    {#each days as d (d.getTime())}
      {const chosen = $derived(d.getTime() === day.getTime())}
      <button type="button" disabled={d < today} class={{ out: d.getMonth() !== month.m, today: d.getTime() === today.getTime() }} aria-pressed={chosen} aria-label={whole.format(d)}
        tabindex={chosen ? 0 : -1} onclick={() => (day = d)}>{d.getDate()}</button>
    {/each}
  </div>
  <label>{t('time.time')} <input class="field" bind:value={time} aria-invalid={minutes === null} autocomplete="off" onblur={() => { if (minutes !== null) time = fieldTime(minutes); }} /></label>
  <div class="buttons">
    <button type="button" class="btn quiet" onclick={onback}>{t('common.back')}</button>
    <button type="submit" class="btn primary" disabled={!valid}>{confirm}</button>
  </div>
</form>

<style>
  form { display: grid; gap: 10px; width: 268px; padding: 8px; }
  .head { display: flex; align-items: center; justify-content: space-between; }
  .grid { display: grid; grid-template-columns: repeat(7, 1fr); justify-items: center; row-gap: 2px; }
  .wd { height: 22px; font-size: 11.5px; color: var(--text-3); }
  .grid button { width: 32px; height: 32px; border-radius: 50%; }
  .grid button:hover:not(:disabled) { background: var(--hover); }
  .grid button:disabled { opacity: 0.35; }
  .out { color: var(--text-3); }
  .today { font-weight: 700; color: var(--accent); }
  .grid button[aria-pressed='true'] { background: var(--accent); color: var(--on-accent); }
  label { display: flex; align-items: center; gap: 12px; color: var(--text-2); }
  label .field { flex: 1; }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; }
</style>
