<script lang="ts">
  // One event, wherever it is shown. Its colour is that of its calendar; how sure it is can be seen without colours, too.
  import { t } from '$lib/i18n/i18n.svelte';
  import { commas } from '$lib/util/format';
  import type { Occurrence } from '$lib/ipc/client';
  import { cal, keyOf, refOf } from '$lib/state/calendar.svelte';
  import { span, timeText, whenText } from '$lib/util/calendar';
  import { visible } from '$lib/util/visible';
  import Icon from '../Icon.svelte';

  interface Props {
    event: Occurrence;
    /** `line`: a single line with a colour before it. `bar`: a single line, filled. `block`: as high as it lasts. */
    look: 'line' | 'bar' | 'block';
    /** Less than two lines of text have room in the block. */
    low?: boolean;
    before?: boolean; after?: boolean;
    /** Its time is written with it. */
    time?: boolean;
    onpointerdown?: (e: PointerEvent) => void;
  }
  let { event: o, look, low = false, before = false, after = false, time = true, onpointerdown }: Props = $props();
  const title = $derived(visible(o.title).trim() || t('message.untitledEvent'));
  const calendar = $derived(cal.calendar(o.calendar_id));
  const over = $derived((o.all_day ? o.end + 86400 : o.end) * 1000 < Date.now());
  const open = $derived(o.my_response !== 'accepted' && o.invited && o.my_response !== 'declined');
  const gone = $derived(o.status === 'cancelled' || o.my_response === 'declined');
  const says = $derived(commas([
    title, whenText(o), visible(o.location), calendar?.name, o.status === 'cancelled' && t('calendar.cancelled'), o.my_response === 'declined' && t('calendar.youHaveDeclined'),
    open && t('calendar.youHaveNotAcceptedYet'), o.state === 'conflict' && t('calendar.itWasChangedInTwoPlaces'), o.state === 'waiting' && t('calendar.notOnTheServerYet'),
  ].filter((x) => typeof x === 'string' && x !== '') as string[]));
</script>

<button type="button" class={['event', look, { low, before, after, over, open, gone, moving: cal.moved?.key === keyOf(o) }]} style="--c:{cal.color(o)}" aria-label={says} title={says}
  data-event={keyOf(o)} aria-haspopup="dialog" {onpointerdown} onclick={(e) => { e.stopPropagation(); cal.looking = { event: refOf(o), anchor: e.currentTarget }; }}>
  {#if look === 'line'}<span class="dot"></span>{/if}
  {#if o.state === 'conflict'}<Icon name="warning" size={13} />{/if}
  {#if look !== 'block' && time && !o.all_day}<span class="time num">{timeText(o.start)}</span>{/if}
  <span class="title" dir="auto">{title}</span>
  {#if look === 'block'}<span class="time num">{low ? timeText(o.start) : span(o)}</span>{#if o.location && !low}<span class="place" dir="auto">{visible(o.location)}</span>{/if}{/if}
</button>

<style>
  .event { position: relative; min-width: 0; width: 100%; overflow: hidden; border-radius: var(--r-1); color: var(--text); font-size: 12px; line-height: 1.35; text-align: start; touch-action: manipulation; }
  .title { font-weight: 600; }
  .time, .place { color: var(--text-2); }
  .line, .bar { display: flex; align-items: center; gap: 5px; height: 21px; padding: 0 6px; }
  .line .title, .bar .title { flex: 0 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .line .time, .bar .time { flex: none; }
  .line:hover { background: var(--hover); }
  .dot { flex: none; width: 8px; height: 8px; border-radius: 50%; background: var(--c); }
  .bar, .block { border: 1px solid transparent; border-inline-start: 3px solid var(--c); background: color-mix(in srgb, var(--c) 20%, var(--surface)); }
  .bar:hover, .block:hover { background: color-mix(in srgb, var(--c) 30%, var(--surface)); }
  .block { display: flex; flex-direction: column; justify-content: flex-start; height: 100%; padding: 2px 6px; overflow-wrap: break-word; container-type: size; }
  .block > span { flex: none; max-width: 100%; }
  .block .time { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .block.low { flex-direction: row; gap: 6px; padding-block: 1px; line-height: 1.25; white-space: nowrap; }
  /* The name matters more: when it begins can be seen from where it stands. */
  .block.low .title { overflow: hidden; text-overflow: ellipsis; }
  .block.low .time { flex: 0 1 auto; min-width: 0; }
  /* Two lines have room: the name and the time. No line is cut through. */
  @container (max-height: 50px) { .block:not(.low) .title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; } .block .place { display: none; } }
  /* Where a time would be torn apart, only the name is written. */
  @container (max-width: 66px) { .block .title { font-size: 11px; hyphens: auto; } .block .time, .block .place { display: none; } }
  @container (max-width: 66px) and (max-height: 50px) { .block:not(.low) .title { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; white-space: normal; } }
  @container (max-width: 36px) { .block .title { overflow-wrap: normal; hyphens: none; } }
  .before { border-start-start-radius: 0; border-end-start-radius: 0; border-inline-start-style: dotted; }
  .after { border-start-end-radius: 0; border-end-end-radius: 0; }
  .open.bar, .open.block { border: 1px dashed var(--c); border-inline-start: 3px dashed var(--c); background: var(--surface); }
  .open .dot { background: none; box-shadow: inset 0 0 0 2px var(--c); }
  .gone .title { text-decoration: line-through; color: var(--text-2); }
  .over .title { color: var(--text-2); }
  .moving { box-shadow: var(--shadow-2); }
  .event > :global(svg) { flex: none; color: var(--warn); }
</style>
