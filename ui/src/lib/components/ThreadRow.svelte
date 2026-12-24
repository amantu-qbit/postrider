<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // One conversation in the list. Rendered dozens of times on every scroll, so it stays plain:
  // no timers, no listeners beyond its own, nothing measured.
  import type { ThreadRow } from '$lib/ipc/client';
  import { act, inInbox } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { openAttachment } from '$lib/state/attachments';
  import { list } from '$lib/state/list.svelte';
  import { nameOf } from '$lib/state/nav';
  import { choices } from '$lib/state/outbox';
  import { once } from '$lib/util/events';
  import { fileIcon } from '$lib/util/files';
  import { dateAndTime, fullDate, rowDate, relative } from '$lib/util/format';
  import { topic } from '$lib/util/subject';
  import { visible } from '$lib/util/visible';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import LabelChip from './LabelChip.svelte';

  interface Props {
    row: ThreadRow;
    index: number;
    top: number;
    /** Two lines, where one would not have enough room. */
    narrow: boolean;
    selected: boolean;
    /** The conversation the keyboard is on. */
    current: boolean;
    open: boolean;
    outgoing: boolean;
    /** The list shows mail that was thrown away, or that nobody wants. */
    bin: 'trash' | 'junk' | null;
    /** The list shows mail that has not been sent. */
    unsent: 'drafts' | 'outbox' | null;
    /** Show attachments by name, for the comfortable layout. */
    chips: boolean;
    onopen: (e: MouseEvent) => void;
    onselect: (e: MouseEvent) => void;
    onmenu: (e: MouseEvent) => void;
    onsnooze: (anchor: Element) => void;
    ondrag: (e: DragEvent) => void;
  }
  let { row, index, top, narrow, selected, current, open, outgoing, bin, unsent, chips, onopen, onselect, onmenu, onsnooze, ondrag }: Props = $props();

  const unread = $derived(row.unread_count > 0);
  const labels = $derived(row.label_ids.map((id) => app.mailboxById.get(id)).filter((m) => m !== undefined));
  const account = $derived(app.multi ? app.accountById.get(row.account_id) : undefined);
  /** Of many, the first and the last two matter most. `null` stands for those between them. */
  const people = $derived(row.people.length <= 3 ? row.people : [row.people[0]!, null, ...row.people.slice(-2)]);
  const target = $derived({ type: 'threads' as const, ids: [row.id], view: list.view });
  const entry = $derived(row.outbox_id === null ? undefined : app.outbox.find((o) => o.id === row.outbox_id));
  /** Outgoing mail that is not simply waiting for its time. */
  const leaving = $derived(!entry || entry.state === 'cancelled' || row.scheduled_at !== null ? null
    : { scheduled: t('list.sending'), sending: t('list.sending'), waiting: t('list.notSentYet'), failed: t('list.notSent'), uncertain: t('list.perhapsNotSent'), sent: t('list.notDeliveredToAll') }[entry.state]);
</script>

<!-- Keyboard use goes through the list, which owns the focus. That is why nothing in here is a stop for Tab. -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<div role="row" id="thread-{list.key(row)}" tabindex="-1" aria-rowindex={index + 1} aria-selected={selected} class={['row', { unread, narrow, selected, current, open }]} style="transform:translateY({top}px)"
  onclick={onopen} oncontextmenu={onmenu} draggable={unsent === null}
  ondragstart={ondrag}>
  {#if account}<span class="account" style="background:{account.color}" title={account.name}></span>{/if}

  <div class="lead" role="gridcell">
    <button type="button" tabindex="-1" class="check" role="checkbox" aria-checked={selected} aria-label={t('list.select')} onclick={(e) => { e.stopPropagation(); onselect(e); }}>
      <span class="tick">{#if selected}<Icon name="check" size={13} />{/if}</span>
    </button>
    {#if unsent === null}
      <button type="button" tabindex="-1" class={['star', { on: row.starred }]} aria-pressed={row.starred} aria-label={row.starred ? t('action.removeStar') : t('action.addStar')}
        onclick={(e) => { e.stopPropagation(); void act({ type: row.starred ? 'unstar' : 'star' }, target, { quiet: true }); }}>
        <Icon name="star" size={18} fill={row.starred} />
      </button>
    {/if}
  </div>

  <div class="people" role="gridcell" title={row.people.map((p) => p.email).join(', ')}>
    <span class="names ellipsis">
      {#if unread}<span class="visually-hidden">{t('list.unreadBefore')} </span>{/if}
      {#if outgoing && row.people.length}<span class="to">{t('list.toBefore')}{' '}</span>{/if}
      {#each people as p, i (i)}{#if p === null}<span class="to">{' … '}</span>{:else}{#if i > 0 && people[i - 1]}{', '}{/if}<bdi class={{ strong: p.unread }}>{p.name === 'me' ? (outgoing ? t('message.meAsRecipient') : t('message.meAsSender')) : visible(p.name)}</bdi>{/if}{:else}<span class="to">{outgoing || row.message_count === 0 ? t('list.noRecipients') : t('common.unknownSender')}</span>{/each}
    </span>
    {#if unsent === null}
      {#if row.message_count > 1}<span class="n num"><span class="visually-hidden">, {t('list.messages')} </span>{row.message_count}</span>{/if}
      {#if row.draft_id !== null && row.message_count > 0}<span class="draft">{t('list.draft')}</span>{/if}
    {/if}
  </div>

  <div class="text" role="gridcell">
    {#if leaving}<span class={['leaving', { stuck: entry?.state !== 'scheduled' && entry?.state !== 'sending' }]}>{leaving}</span>{/if}
    {#if labels.length > 0}<span class="labels" title={labels.map(nameOf).join(', ')}>{#each labels as m (m.id)}<LabelChip mailbox={m} />{/each}</span>{/if}
    <span class="subject" dir="auto">{topic(row.subject, row.encrypted)}</span>
    {#if row.snippet}<span class="rest"><span class="say"><span>–</span><span class="snippet" dir="auto">{row.snippet}</span></span></span>{/if}
  </div>

  {#if chips && row.attachments.length > 0}
    <div class="files" role="gridcell">
      {#each row.attachments.slice(0, 2) as a (`${a.message_id}/${a.part}`)}
        <button type="button" tabindex="-1" title={t('list.openName', { name: a.name })} onclick={(e) => { e.stopPropagation(); once(() => openAttachment(a))(e); }}><Icon name={a.dangerous ? 'warning' : fileIcon(a.mime, a.name)} size={14} /><span class="ellipsis" dir="auto">{a.name}</span></button>
      {/each}
      {#if row.attachment_count > 2}<span class="n num">+{row.attachment_count - 2}</span>{/if}
    </div>
  {/if}

  <div class="marks" role="gridcell">
    {#if row.encrypted}<span title={t('list.encrypted')}><Icon name="lock" size={15} /></span>{/if}
    {#if row.invite}<span title={t('list.invitation')}><Icon name="calendar" size={15} /></span>{/if}
    {#if row.muted}<span title={t('list.muted')}><Icon name="mute" size={15} /></span>{/if}
    {#if row.attachment_count > 0 && !chips}<span title={t('list.countAttached', { count: row.attachment_count })}><Icon name="attach" size={15} /></span>{/if}
  </div>

  {#if row.scheduled_at !== null && unsent === 'outbox'}
    <div class="date num when" role="gridcell" title={t('list.willBeSentOnDate', { date: fullDate(row.scheduled_at) })}>{dateAndTime(row.scheduled_at)}</div>
  {:else if row.snoozed_until !== null}
    <div class="date num when" role="gridcell" title={t('list.comesBackOnDate', { date: fullDate(row.snoozed_until) })}>{relative(row.snoozed_until) || rowDate(row.snoozed_until)}</div>
  {:else if row.returned_at !== null}
    <div class="date num when" role="gridcell" title={t('list.snoozedUntilDateTheMessageIs', { date: fullDate(row.returned_at), date2: fullDate(row.date) })}><Icon name="snooze" size={13} />{rowDate(row.returned_at)}</div>
  {:else}
    <div class="date num" role="gridcell" title={fullDate(row.date)}>{rowDate(row.date)}</div>
  {/if}

  {#if unsent !== null || row.message_count > (row.outbox_id === null ? 0 : 1)}
    <!-- The second half of a double click can come before the list shows what the first one did. Whoever goes on clicking means it. -->
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
    <div class="quick" role="gridcell" onclick={(e) => e.stopPropagation()} onclickcapture={(e) => { if (e.detail > 0 && e.detail % 2 === 0) e.stopPropagation(); }}>
      {#if unsent === 'drafts'}
        <IconButton small tabindex={-1} icon="trash" label={t('action.discardDraft')} keys="#" onclick={() => act({ type: 'trash' }, target)} />
      {:else if unsent === 'outbox'}
        {#each entry ? choices(entry) : [] as c (c.label)}<IconButton small tabindex={-1} icon={c.icon} label={c.label} onclick={() => c.run([entry!.id])} />{/each}
      {:else}
        {#if bin}
          <IconButton small tabindex={-1} icon="restore" label={bin === 'junk' ? t('action.notSpam') : t('action.moveToInbox')} onclick={() => act({ type: bin === 'junk' ? 'not_junk' : 'move_to_inbox' }, target)} />
        {:else}
          {#if inInbox(row, list.view)}<IconButton small tabindex={-1} icon="archive" label={t('action.archive')} keys="E" onclick={() => act({ type: 'archive' }, target)} />
          {:else}<IconButton small tabindex={-1} icon="inbox" label={t('action.moveToInbox')} onclick={() => act({ type: 'move_to_inbox' }, target)} />{/if}
          <IconButton small tabindex={-1} icon="trash" label={t('common.delete')} keys="#" onclick={() => act({ type: 'trash' }, target)} />
        {/if}
        <IconButton small tabindex={-1} icon={unread ? 'read' : 'unread'} label={unread ? t('action.markAsRead') : t('action.markAsUnread')} onclick={() => act({ type: unread ? 'mark_read' : 'mark_unread' }, target, { quiet: true })} />
        {#if !bin}<IconButton small tabindex={-1} icon="snooze" label={t('action.snooze')} keys="B" onclick={(e) => onsnooze(e.currentTarget)} />{/if}
      {/if}
    </div>
  {/if}
</div>

<style>
  .row {
    position: absolute; inset: 0 0 auto 0; height: var(--row); display: grid; align-items: center; column-gap: 8px; padding-block: 0; padding-inline: 8px 16px;
    grid-template-columns: auto minmax(110px, 190px) minmax(0, 1fr) auto auto auto; background: var(--read); color: var(--text-2);
    border-bottom: 1px solid var(--line); contain: strict;
  }
  .row.unread { background: var(--surface); color: var(--text); }
  .row.selected { background: var(--selected); }
  .row.open { background: var(--soft); }
  .row:hover { z-index: 1; box-shadow: inset 0 0 0 1px var(--line-2), var(--shadow-1); }
  .row.current::before { content: ''; position: absolute; inset: 0 auto 0 0; width: 3px; background: var(--accent); }
  .row:focus-visible { outline: none; }

  .account { position: absolute; inset-inline-start: 4px; top: 50%; width: 3px; height: 16px; margin-top: -8px; border-radius: 2px; }
  /* As high as the row, so that they are hard to miss. */
  .lead { display: flex; align-self: stretch; }
  .check, .star { display: grid; place-items: center; width: 30px; height: 100%; color: var(--text-3); }
  .tick { display: grid; place-items: center; width: 17px; height: 17px; border: 1.75px solid currentColor; border-radius: 4px; }
  .check:hover .tick, .star:hover :global(svg) { background: var(--press); box-shadow: 0 0 0 5px var(--press); }
  .star:hover :global(svg) { border-radius: 50%; }
  .selected .tick, .selected .check:hover .tick { background: var(--fill); border-color: var(--fill); color: var(--on-fill); }
  .star.on { color: var(--star-fill); }

  .people { display: flex; align-items: baseline; min-width: 0; color: var(--text); }
  .strong { font-weight: 650; }
  .to { color: var(--text-3); }
  .n { flex: none; margin-inline-start: 5px; font-size: 12px; color: var(--text-3); }
  .draft { flex: none; margin-inline-start: 5px; color: var(--danger); }
  .leaving { flex: none; padding: 0 7px; border-radius: 4px; font-size: 11.5px; font-weight: 600; line-height: 18px; background: var(--sunken); color: var(--text-2); }
  .stuck { background: var(--danger-soft); color: var(--danger); }

  .text { display: flex; align-items: center; gap: 6px; min-width: 0; overflow: hidden; white-space: nowrap; }
  /* However many labels there are, the subject has more than half of the line. */
  .labels { display: flex; gap: 4px; flex: none; max-width: 45%; overflow: hidden; }
  .labels :global(.chip) { flex: 0 1 auto; min-width: 44px; }
  .subject { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; text-align: left; color: var(--text); }
  .unread .subject { font-weight: 650; }
  /* With room for a few letters only, it goes to a line below, which cannot be seen. */
  .rest { display: flex; flex-wrap: wrap; flex: 1 1 0; min-width: 0; height: 1lh; overflow: hidden; color: var(--text-3); }
  .rest::before { content: ''; height: 100%; }
  .say { display: flex; gap: 5px; flex: 1 1 64px; min-width: 0; }
  .snippet { min-width: 0; overflow: hidden; text-overflow: ellipsis; text-align: left; }
  .files { grid-column: 4; display: flex; align-items: center; gap: 6px; }
  .files button { display: flex; align-items: center; gap: 6px; max-width: 170px; height: 24px; padding: 0 9px; border: 1px solid var(--line-2); border-radius: var(--r-1); font-size: 12px; color: var(--text-2); }
  .files button:hover { background: var(--hover); color: var(--text); }
  .marks { grid-column: 5; display: flex; gap: 6px; color: var(--text-3); }
  .date { grid-column: 6; min-width: 58px; text-align: end; font-size: 12.5px; white-space: nowrap; }
  .unread .date { color: var(--text); font-weight: 650; }
  .date.when { display: flex; align-items: center; justify-content: flex-end; gap: 4px; color: var(--warn); }

  /* Wide enough to hide any date below it. */
  .quick { position: absolute; inset-inline-end: 10px; top: 50%; transform: translateY(-50%); display: none; justify-content: flex-end; min-width: 104px; padding-inline-start: 16px; border-radius: var(--r-2); background: inherit; }
  /* A finger does not hover, and would find buttons where it has just touched the row. */
  @media (hover: hover) { .row:hover .quick { display: flex; } }

  /* Two lines: people and date above, subject and snippet below, with the box on the left and the star on the right. */
  .narrow { grid-template: 1fr 1fr / 40px minmax(0, 1fr) auto auto; column-gap: 0; padding: 0; }
  .narrow .lead { display: contents; }
  .narrow .check { grid-area: 1 / 1 / 3 / 2; width: 100%; }
  .narrow .star { grid-area: 2 / 4; justify-self: end; place-items: start center; width: 42px; padding-top: 1px; }
  .narrow .people { grid-area: 1 / 2; align-self: end; }
  .narrow .marks { grid-area: 1 / 3; align-self: end; padding-block: 0 2px; padding-inline: 6px 0; }
  .narrow .date { grid-area: 1 / 4; align-self: end; min-width: 0; padding-block: 0; padding-inline: 8px 13px; }
  .narrow .text { grid-area: 2 / 2 / 3 / 4; align-self: start; height: 21px; }
  /* Those that fit. The others are on a line below, which cannot be seen. */
  .narrow .labels { order: 1; flex-wrap: wrap; justify-content: flex-end; height: 18px; max-width: 45%; margin-inline-start: auto; }
  .narrow .labels :global(.chip) { flex: none; max-width: 100%; }
  .narrow .quick { top: 3px; inset-inline-end: 6px; transform: none; }
  /* The side of a subject depends on the program, not on what it is written in. */
  :global([dir='rtl']) :is(.subject, .snippet) { text-align: right; }
</style>
