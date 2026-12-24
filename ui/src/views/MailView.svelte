<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { along, language, t } from '$lib/i18n/i18n.svelte';
  import type { Target, ThreadRow as Row } from '$lib/ipc/client';
  import CategoryTabs from '$lib/components/CategoryTabs.svelte';
  import EmptyView from '$lib/components/EmptyView.svelte';
  import ListToolbar from '$lib/components/ListToolbar.svelte';
  import ThreadRow from '$lib/components/ThreadRow.svelte';
  import VirtualList from '$lib/components/VirtualList.svelte';
  import Beyond from '$lib/components/search/Beyond.svelte';
  import SearchChips from '$lib/components/search/Chips.svelte';
  import { act, dragged, inInbox, selectedTarget, sizeOf } from '$lib/state/actions.svelte';
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { openRow } from '$lib/state/commands';
  import { conversation, type ConversationHandle } from '$lib/state/conversation.svelte';
  import { cursor } from '$lib/state/cursor.svelte';
  import { list } from '$lib/state/list.svelte';
  import { exists, isBin, roleOf, unsent, viewTitle } from '$lib/state/nav';
  import { shared, stop } from '$lib/state/outbox';
  import { takeBack } from '$lib/state/sending';
  import { prefs } from '$lib/state/prefs.svelte';
  import { INBOX, router, sameView } from '$lib/state/router.svelte';
  import { attempt, floating, selection } from '$lib/state/ui.svelte';
  import { quote } from '$lib/util/query';
  import { topic } from '$lib/util/subject';
  import { visible } from '$lib/util/visible';
  import { onMount, tick, untrack, type Snippet } from 'svelte';

  let { thread }: { thread: Snippet<[id: number]> } = $props();

  // The inbox opens on its first tab.
  const view = $derived.by(() => {
    const v = router.view ?? INBOX;
    return tabbed(v) && v.type === 'role' && v.category === null ? { ...v, category: 'primary' as const } : v;
  });
  function tabbed(v: typeof INBOX | NonNullable<typeof router.view>): boolean {
    return v.type === 'role' && v.role === 'inbox' && app.settings.category_tabs;
  }

  // Measured before the first picture is drawn.
  let area = $state({ width: innerWidth, height: innerHeight });
  /** Where there is not enough room for both, a conversation opens instead of the list. */
  const pane = $derived.by(() => {
    const wish = app.settings.reading_pane;
    return (wish === 'right' && area.width < 640) || (wish === 'bottom' && area.height < 420) ? 'off' : wish;
  });
  const split = $derived(pane !== 'off');
  $effect(() => { conversation.beside = split; });
  const open = $derived(router.thread);
  let width = $state(innerWidth);
  /** A row needs two lines. */
  const narrow = $derived(width < 700);
  /** Height of a row. Fixed by density and layout; the rows use the same number through CSS. */
  const rowHeight = $derived((narrow ? 62 : 40) + ({ compact: -8, default: 0, comfortable: 8 }[app.settings.density] ?? 0));
  const role = $derived(roleOf(view));
  const writing = $derived(unsent(view));
  const outgoing = $derived(role === 'sent' || writing !== null);

  let scroller = $state<ReturnType<typeof VirtualList>>();

  $effect(() => {
    const v = view;
    untrack(() => {
      if (list.view && sameView(list.view, v)) return;
      list.keep(new Set(app.active.map((a) => a.id)));
      list.open(v, scroller?.scrollPosition());
      selection.clear();
      cursor.clear();
      void tick().then(() => scroller?.scrollTo(list.startScroll));
    });
  });
  // Nobody hears of changes while the settings are open. Afterwards the list is opened again, where it was.
  onMount(() => () => list.close(scroller?.scrollPosition()));
  $effect(() => {
    list.onshift = (rows) => scroller?.shift(rows);
    cursor.reveal = (i) => scroller?.reveal(i);
    return app.on((e) => {
      if (e.type === 'coverage_changed' && list.covers(e.account_id)) {
        list.problem = e.error ? engine(e.error.message) : null;
        void list.refresh();
      } else if ((e.type === 'threads_changed' && list.concerns(e)) || e.type === 'mailboxes_changed' || (e.type === 'outbox' && writing === 'outbox')) void list.refresh();
    });
  });
  $effect(() => {
    void list.pages;
    untrack(() => cursor.settle());
  });
  // Back from a conversation: the keyboard continues in the list.
  $effect(() => { if (open === null || split) untrack(() => scroller?.focus()); });

  // Another device can delete what is open, and an address can be older than that.
  $effect(() => { if (!exists(view)) untrack(() => router.go({ page: 'mail', view: INBOX, thread: null }, true)); });

  const key = (i: number) => { const r = list.row(i); return r ? list.key(r) : `empty-${i}`; };
  const jump = (to: 'start' | 'end' | number) => { if (to === 'start') cursor.set(0); else if (to === 'end') cursor.set(list.total - 1); else cursor.move(to); };

  function toggle(e: MouseEvent, row: Row, index: number): void {
    const key = list.key(row);
    if (e.shiftKey && selection.anchor >= 0) attempt(selection.span(index, !selection.has(key)));
    else selection.toggle(key);
    selection.anchor = index;
    cursor.take(index);
  }
  function click(e: MouseEvent, row: Row, index: number): void {
    if (e.shiftKey || e.ctrlKey || e.metaKey) return toggle(e, row, index);
    cursor.take(index);
    openRow(row);
  }
  /** What is done to a selected row is done to the selection. */
  const about = (row: Row): Target => (selection.has(list.key(row)) ? selectedTarget() : null) ?? { type: 'threads', ids: [row.id], view };
  function menu(e: MouseEvent, row: Row, index: number): void {
    e.preventDefault();
    cursor.take(index);
    const at = { x: e.clientX, y: e.clientY };
    const { draft_id, outbox_id } = row;
    if (writing === 'drafts') {
      // One of another device is a message of its conversation as well.
      const theirs = draft_id === null;
      return floating.openMenu(at, t('list.draft'), [
        { label: t('list.continueWriting'), icon: 'edit', run: () => composeRequests.open(theirs ? { type: 'foreign', thread_id: row.id } : { type: 'draft', draft_id }) },
        ...(row.message_count > (theirs ? 1 : 0) ? [{ label: t('list.openTheConversation'), icon: 'read' as const, run: () => router.openThread(row.id) }] : []),
        'separator',
        { label: t('action.discardDraft'), icon: 'trash', keys: '#', danger: true, run: () => void act({ type: 'trash' }, { type: 'threads', ids: [row.id], view }) },
      ]);
    }
    if (writing === 'outbox' && outbox_id !== null) {
      const can = shared([outbox_id], app.outbox);
      return floating.openMenu(at, t('list.outgoingMessage'), [
        { label: t('common.open'), icon: 'read', run: () => openRow(row) },
        ...can.map((c) => ({ label: c.label, icon: c.icon, run: () => void c.run([outbox_id]) })),
        ...(can.includes(stop) ? [{ label: t('list.cancelAndEdit'), icon: 'edit' as const, run: () => void takeBack(outbox_id) }] : []),
      ]);
    }
    const target = about(row);
    /** The ones that are meant, as far as they are here. */
    const rows = selection.has(list.key(row)) && !selection.all ? list.known(selection.ids) : [row];
    const unread = selection.all ? list.unread > 0 : rows.some((r) => r.unread_count > 0);
    const sender = rows.length === 1 && !selection.all ? row.people.findLast((p) => p.name !== 'me' && p.email) : undefined;
    const run = (type: 'archive' | 'trash' | 'junk' | 'not_junk' | 'move_to_inbox' | 'mark_read' | 'mark_unread' | 'mute' | 'unmute' | 'delete_forever') => () => void act({ type }, target);
    const gone = isBin(role);
    const answer = (what: (c: ConversationHandle) => void) => () => { openRow(row); conversation.ask(what); };
    floating.openMenu(at, t('list.conversation'), [
      { label: t('common.open'), icon: 'read', run: () => openRow(row) },
      ...(rows.length === 1 && !selection.all && !gone && row.message_count > 0 ? [
        { label: t('action.reply'), icon: 'reply' as const, run: answer((c) => c.reply(false)) },
        { label: t('action.replyToAll'), icon: 'replyall' as const, run: answer((c) => c.reply(true)) },
        { label: t('action.forward'), icon: 'forward' as const, run: answer((c) => c.forward()) },
      ] : []),
      'separator',
      ...(gone
        ? [{ label: role === 'junk' ? t('action.notSpam') : t('action.moveToInbox'), icon: 'restore' as const, run: run(role === 'junk' ? 'not_junk' : 'move_to_inbox') }, { label: t('action.deleteForever'), icon: 'trash' as const, danger: true, run: run('delete_forever') }]
        : [
            selection.all || rows.some((r) => inInbox(r, view)) ? { label: t('action.archive'), icon: 'archive' as const, keys: 'E', run: run('archive') } : { label: t('action.moveToInbox'), icon: 'inbox' as const, run: run('move_to_inbox') },
            { label: t('common.delete'), icon: 'trash' as const, keys: '#', run: run('trash') },
            { label: t('action.reportSpam'), icon: 'junk' as const, keys: '!', run: run('junk') },
          ]),
      unread ? { label: t('action.markAsRead'), icon: 'read', keys: 'Shift+I', run: run('mark_read') } : { label: t('action.markAsUnread'), icon: 'unread', keys: 'Shift+U', run: run('mark_unread') },
      'separator',
      { label: t('action.snooze'), icon: 'snooze', keys: 'B', run: () => floating.openPicker({ kind: 'snooze', anchor: at, target }) },
      { label: t('action.moveTo'), icon: 'move', keys: 'V', run: () => floating.openPicker({ kind: 'move', anchor: at, target }) },
      { label: t('action.labels'), icon: 'label', keys: 'L', run: () => floating.openPicker({ kind: 'label', anchor: at, target }) },
      row.muted ? { label: t('action.unmute'), icon: 'unmute', run: run('unmute') } : { label: t('action.mute'), icon: 'mute', keys: 'M', run: run('mute') },
      ...(sender ? ['separator' as const, { label: t('list.findMailFromName', { name: visible(sender.name) }), icon: 'search' as const, run: () => router.openView({ type: 'search', query: `from:${quote(sender.email)}`, account_id: null }) }] : []),
    ]);
  }
  function drag(e: DragEvent, row: Row): void {
    if (!e.dataTransfer || writing !== null) return;
    const mail = about(row);
    const target = dragged.start(e.dataTransfer, mail, mail.type === 'threads' ? list.known(new Set(mail.ids)).map((r) => r.account_id) : []);
    const ghost = document.createElement('div');
    ghost.className = 'drag-ghost';
    const n = sizeOf(target);
    ghost.textContent = n === 1 ? topic(row.subject, row.encrypted) : t('list.countConversations2', { count: n });
    document.body.append(ghost);
    e.dataTransfer.setDragImage(ghost, 14, 18);
    setTimeout(() => ghost.remove());
  }

  // The line between list and reading pane.
  let grid: HTMLDivElement;
  function resize(e: PointerEvent & { currentTarget: HTMLElement }): void {
    e.currentTarget.setPointerCapture(e.pointerId);
    const move = (m: PointerEvent) => {
      const r = grid.getBoundingClientRect();
      const share = pane === 'right' ? (language.rtl ? r.right - m.clientX : m.clientX - r.left) / r.width : (m.clientY - r.top) / r.height;
      prefs.set({ split: Math.round(Math.min(0.75, Math.max(0.25, share)) * 100) });
    };
    const bar = e.currentTarget;
    bar.addEventListener('pointermove', move);
    bar.addEventListener('pointerup', () => bar.removeEventListener('pointermove', move), { once: true });
  }
</script>

<div bind:this={grid} bind:clientWidth={area.width} bind:clientHeight={area.height} class={['mail', pane]} style="--split:{prefs.value.split}%;--row:{rowHeight}px">
  <section bind:clientWidth={width} class={['side', { behind: !split && open !== null }]} inert={!split && open !== null} aria-label={viewTitle(view)}>
    <ListToolbar {width} />
    {#if tabbed(view) && view.type === 'role'}<CategoryTabs account={view.account_id} current={view.category ?? 'primary'} />{/if}
    {#if view.type === 'search'}<SearchChips {view} />{/if}
    <div class="rows">
      {#if (list.loaded && list.total === 0) || (list.error && !list.loaded)}
        <EmptyView {view} error={list.error} queryError={list.queryError} coverage={list.coverage} problem={list.problem} onretry={() => (list.error ? void list.refresh() : attempt(list.sync()))} />
      {:else}
        <VirtualList bind:this={scroller} count={list.loaded ? list.total : 12} {rowHeight} label={viewTitle(view)} multiselectable active={cursor.index < 0 ? undefined : `thread-${cursor.key}`} at={cursor.index} {key} onrange={(a, b) => list.show(a, b)} onjump={jump}>
          {#snippet row(i, top)}
            {const r = $derived(list.row(i))}
            {#if r}
              <ThreadRow row={r} index={i} {top} {narrow} {outgoing} unsent={writing} bin={isBin(role) ? role : null} selected={selection.has(list.key(r))} current={cursor.key === list.key(r)} open={open === r.id}
                chips={app.settings.density === 'comfortable' && !narrow}
                onopen={(e) => click(e, r, i)} onselect={(e) => toggle(e, r, i)} onmenu={(e) => menu(e, r, i)} ondrag={(e) => drag(e, r)}
                onsnooze={(anchor) => floating.openPicker({ kind: 'snooze', anchor, target: { type: 'threads', ids: [r.id], view } })} />
            {:else}
              <div class={['waiting', { narrow }]} style="transform:translateY({top}px)" aria-hidden="true"><i style="width:{90 + ((i * 37) % 60)}px"></i><i style="width:{30 + ((i * 53) % 45)}%"></i></div>
            {/if}
          {/snippet}
        </VirtualList>
      {/if}
    </div>
    {#if view.type === 'search'}<Beyond />{/if}
  </section>
  {#if split}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div class="splitter" role="separator" aria-orientation={pane === 'right' ? 'vertical' : 'horizontal'} aria-label={t('list.resizeTheList')} aria-valuenow={prefs.value.split} aria-valuemin={25} aria-valuemax={75} tabindex="0" onpointerdown={resize}
      onkeydown={(e) => { const by = { ArrowLeft: -2, ArrowUp: -2, ArrowRight: 2, ArrowDown: 2 }[along(e.key)]; if (by) { e.preventDefault(); e.stopPropagation(); prefs.set({ split: Math.min(75, Math.max(25, prefs.value.split + by)) }); } }}></div>
  {/if}
  {#if open !== null}
    <section class="pane" aria-label={t('list.conversation')}>{#key open}{@render thread(open)}{/key}</section>
  {:else if split}
    <section class="pane none"><p>{list.total > 0 ? t('list.selectAConversationToReadIt') : ''}</p></section>
  {/if}
</div>

<style>
  .mail { position: relative; display: grid; height: 100%; min-height: 0; }
  .mail > * { min-width: 0; min-height: 0; }
  .off > * { grid-area: 1 / 1; }
  /* However the line is moved, or the window changed, both parts can be used. */
  .right { grid-template-columns: clamp(286px, var(--split), calc(100% - 341px)) 1px minmax(0, 1fr); }
  .bottom { grid-template-rows: clamp(180px, var(--split), calc(100% - 221px)) 1px minmax(0, 1fr); }
  /* What is in it goes by its width, and not by that of the window. */
  .side { display: flex; flex-direction: column; container: list / inline-size; }
  /* Kept alive while a conversation is open, so that going back costs nothing. */
  .behind { visibility: hidden; }
  .rows { flex: 1; min-height: 0; }
  .pane { position: relative; background: var(--surface); }
  .none { display: grid; place-items: center; color: var(--text-3); }
  .splitter { position: relative; background: var(--line); touch-action: none; }
  .splitter::after { content: ''; position: absolute; z-index: 2; inset: 0 -4px; }
  .bottom .splitter::after { inset: -4px 0; }
  .right .splitter { cursor: col-resize; }
  .bottom .splitter { cursor: row-resize; }
  .splitter:hover, .splitter:focus-visible { background: var(--accent); outline: 1px solid var(--accent); outline-offset: 0; }
  /* In the columns that people and subject will have. */
  .waiting { position: absolute; inset: 0 0 auto; height: var(--row); display: grid; grid-template-columns: minmax(110px, 190px) minmax(0, 1fr); column-gap: 8px; align-items: center; padding: 0 76px; border-bottom: 1px solid var(--line); }
  .waiting i { height: 9px; border-radius: 4px; background: var(--sunken); }
  .waiting.narrow { grid-template-columns: 1fr; align-content: center; row-gap: 11px; padding: 0 42px; }
  :global(.drag-ghost) { position: fixed; top: -100px; left: 0; max-width: 260px; padding: 8px 14px; border-radius: var(--r-2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; background: var(--fill); color: var(--on-fill); font-weight: 600; }
</style>
