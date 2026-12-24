<script lang="ts">
  import type { Mailbox, ThreadRow } from '$lib/ipc/client';
  import { act, categoryName, inInbox, selectedTarget } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { drafted } from '$lib/state/filters.svelte';
  import { list, PAGE } from '$lib/state/list.svelte';
  import { empty, isEmpty, whose } from '$lib/state/mailboxes';
  import { isBin, nameOf, roleOf, unsent, viewTitle } from '$lib/state/nav';
  import { shared, type Choice } from '$lib/state/outbox';
  import { router } from '$lib/state/router.svelte';
  import { attempt, floating, selection } from '$lib/state/ui.svelte';
  import { count, plural } from '$lib/util/format';
  import { quote } from '$lib/util/query';
  import { sentence } from '$lib/util/signin';
  import { asks } from '$lib/util/syncline';
  import { untrack } from 'svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import type { MenuItem } from './Menu.svelte';

  /** `width`: how much room there is. */
  let { width }: { width: number } = $props();
  /** Not enough for all buttons. The menu has the others. */
  const tight = $derived(width < 530);

  const view = $derived(router.view);
  const box = $derived<Mailbox | undefined>(view?.type === 'mailbox' ? app.mailboxById.get(view.mailbox_id) : undefined);
  const role = $derived(roleOf(view));
  const bin = $derived(isBin(role));
  /** What the view shows: one of these for each account. */
  const bins = $derived(bin ? app.mailboxes.filter((m) => (box ? m.id === box.id : m.role === role && view?.type === 'role' && (view.account_id === null || m.account_id === view.account_id))) : []);
  const loaded = $derived([...list.loadedRows()]);
  const chosen = $derived(selection.all ? list.total : selection.ids.size);
  /** The selected ones, as far as they are known. */
  const rows = $derived.by(() => { void list.pages; return selection.all ? loaded : list.known(selection.ids); });
  /** Something can be archived, or may be: not all of them have to be here. */
  const inside = $derived(rows.length < chosen || rows.some((r) => inInbox(r, view)));
  const anyUnread = $derived(selection.all ? list.unread > 0 : rows.some((r) => r.unread_count > 0));
  const whole = $derived(loaded.length > 0 && loaded.every((r) => selection.has(list.key(r))));
  const writing = $derived(unsent(view));
  const tab = $derived(role === 'inbox' && list.view?.type === 'role' ? list.view.category : null);
  const place = $derived(tab ? categoryName(tab) : view ? viewTitle(view) : 'this view');
  const thing = $derived(writing === 'drafts' ? 'draft' : writing === 'outbox' ? 'message' : 'conversation');

  const pick = (test: (r: ThreadRow) => boolean) => () => selection.set(loaded.filter(test).map((r) => list.key(r)));
  function toggleAll(): void {
    if (selection.any) selection.clear();
    else pick(() => true)();
  }
  function choose(e: MouseEvent): void {
    floating.openMenu(e.currentTarget as Element, 'Select', [
      { label: 'All', run: pick(() => true) }, { label: 'None', run: () => selection.clear() },
      ...(writing ? [] : [
        { label: 'Read', run: pick((r) => r.unread_count === 0) }, { label: 'Unread', run: pick((r) => r.unread_count > 0) },
        { label: 'Starred', run: pick((r) => r.starred) }, { label: 'Not starred', run: pick((r) => !r.starred) },
      ]),
    ]);
  }
  const emptying = (): MenuItem[] => bins.map((b) => ({ label: `Empty ${bins.length > 1 ? whose(b) : nameOf(b)}`, icon: 'trash', danger: true, disabled: isEmpty(b), run: () => void empty(b) }));
  function emptyBin(e: MouseEvent): void {
    const full = bins.filter((b) => !isEmpty(b));
    if (full.length === 1) void empty(full[0]!);
    else floating.openMenu(e.currentTarget as Element, `Empty ${place}`, emptying());
  }
  function more(e: MouseEvent): void {
    const anchor = e.currentTarget as Element;
    const items: MenuItem[] = [];
    if (selection.any) {
      if (tight) {
        if (!bin) items.push({ label: 'Report spam', icon: 'junk', keys: '!', run: () => void act({ type: 'junk' }) });
        items.push(view?.type === 'snoozed' ? { label: 'Unsnooze', icon: 'inbox', run: () => void act({ type: 'unsnooze' }) } : { label: 'Snooze', icon: 'snooze', keys: 'B', run: picker('snooze', anchor) });
        items.push({ label: 'Move to', icon: 'move', keys: 'V', run: picker('move', anchor) }, { label: 'Labels', icon: 'label', keys: 'L', run: picker('label', anchor) }, 'separator');
      }
      // Both ways where they differ, or where some have not been read from the disk.
      const some = (test: (r: ThreadRow) => boolean) => rows.length < chosen || rows.some(test);
      if (some((r) => !r.starred)) items.push({ label: 'Add star', icon: 'star', keys: 'S', run: () => void act({ type: 'star' }) });
      if (some((r) => r.starred)) items.push({ label: 'Remove star', icon: 'star', run: () => void act({ type: 'unstar' }) });
      if (some((r) => !r.important)) items.push({ label: 'Mark as important', icon: 'important', keys: '+', run: () => void act({ type: 'important' }) });
      if (some((r) => r.important)) items.push({ label: 'Mark as not important', icon: 'important', keys: '−', run: () => void act({ type: 'not_important' }) });
      if (some((r) => !r.muted)) items.push({ label: 'Mute', icon: 'mute', keys: 'M', run: () => void act({ type: 'mute' }) });
      if (some((r) => r.muted)) items.push({ label: 'Unmute', icon: 'unmute', run: () => void act({ type: 'unmute' }) });
      const senders = [...new Set(rows.flatMap((r) => r.people).filter((p) => p.name !== 'me').map((p) => p.email))];
      if (senders.length > 0 && senders.length <= 8) {
        items.push('separator', { label: 'Filter mail like this', icon: 'filter', run: () => { drafted.query = senders.length === 1 ? `from:${quote(senders[0]!)}` : `from:(${senders.map(quote).join(' OR ')})`; router.settings('filters'); } });
      }
    } else if (view) {
      items.push({ label: 'Mark all as read', icon: 'read', disabled: list.unread === 0, run: () => void act({ type: 'mark_read' }, list.everything()) });
      if (bins.length > 0) items.push('separator', ...emptying());
      if (view.type === 'search' && view.query) items.push({ label: 'Create filter from this search', icon: 'filter', run: () => { drafted.query = view.query; router.settings('filters'); } });
    }
    floating.openMenu(anchor, 'More', items);
  }
  const picker = (kind: 'snooze' | 'move' | 'label', anchor: Element) => () => {
    const target = selectedTarget();
    if (target) floating.openPicker({ kind, anchor, target });
  };
  /** Entries of the outbox have keys below zero. */
  const entries = () => [...selection.ids].map((key) => -key);
  function settle(c: Choice): void {
    void c.run(entries());
    selection.clear();
  }
  /** Whose servers were asked for new mail, with the button or a key, until all of them have answered. */
  let asked = $state.raw<readonly number[]>([]);
  /** It takes a moment until the accounts say that they are at it. */
  let early = $state(false);
  const asking = $derived(asked.length > 0 && (list.syncing || early || asked.some((id) => asks(app.sync.get(id)))));
  let timers: ReturnType<typeof setTimeout>[] = [];
  function follow(): void {
    timers.forEach(clearTimeout);
    asked = app.active.filter((a) => list.covers(a.id)).map((a) => a.id);
    early = true;
    // Connecting is given up after 20 seconds. What takes longer is not worth watching, or never ends.
    timers = [setTimeout(() => (early = false), 500), setTimeout(() => (asked = []), 30_000)];
  }
  $effect(() => { if (list.syncing) untrack(follow); });
  // What the accounts do later was not asked for here.
  $effect(() => { if (!asking) asked = []; });
  /** What the number of conversations means while some may be missing. */
  const scope = $derived(list.coverage === 'loading' ? ' so far' : list.coverage === 'partial' ? ' on this device' : '');
</script>

<div class="bar" role="toolbar" aria-label="Conversations">
  <div class="select">
    <button type="button" class="check" role="checkbox" aria-checked={whole ? true : selection.any ? 'mixed' : false} aria-label="Select all" title="Select all" disabled={loaded.length === 0} onclick={toggleAll}>
      <span class={['tick', { on: selection.any }]}>{#if whole}<Icon name="check" size={13} />{:else if selection.any}<Icon name="minus" size={13} />{/if}</span>
    </button>
    <button type="button" class="arrow" aria-label="Select…" aria-haspopup="menu" onclick={choose}><Icon name="down" size={14} /></button>
  </div>

  {#if selection.any && writing === 'drafts'}
    <IconButton icon="trash" label={chosen === 1 ? 'Discard draft' : 'Discard drafts'} keys="#" onclick={() => act({ type: 'trash' })} />
  {:else if selection.any && writing === 'outbox'}
    {#each shared(entries(), app.outbox) as c (c.label)}<IconButton icon={c.icon} label={c.label} onclick={() => settle(c)} />{/each}
  {:else if selection.any}
    {#if bin}
      <IconButton icon="restore" label={role === 'junk' ? 'Not spam' : 'Move to Inbox'} onclick={() => act({ type: role === 'junk' ? 'not_junk' : 'move_to_inbox' })} />
      <IconButton icon="trash" label="Delete forever" keys="#" onclick={() => act({ type: 'delete_forever' })} />
    {:else}
      {#if inside && role !== 'archive'}<IconButton icon="archive" label="Archive" keys="E" onclick={() => act({ type: 'archive' })} />{:else}<IconButton icon="inbox" label="Move to Inbox" onclick={() => act({ type: 'move_to_inbox' })} />{/if}
      {#if !tight}<IconButton icon="junk" label="Report spam" keys="!" onclick={() => act({ type: 'junk' })} />{/if}
      <IconButton icon="trash" label="Delete" keys="#" onclick={() => act({ type: 'trash' })} />
    {/if}
    {#if !tight}<span class="sep"></span>{/if}
    <IconButton icon={anyUnread ? 'read' : 'unread'} label={anyUnread ? 'Mark as read' : 'Mark as unread'} keys={anyUnread ? 'Shift+I' : 'Shift+U'} onclick={() => act({ type: anyUnread ? 'mark_read' : 'mark_unread' }, undefined, { quiet: true })} />
    {#if !tight}
      {#if view?.type === 'snoozed'}<IconButton icon="inbox" label="Unsnooze" onclick={() => act({ type: 'unsnooze' })} />{:else if !bin}<span data-picker-anchor="snooze"><IconButton icon="snooze" label="Snooze" keys="B" onclick={(e) => picker('snooze', e.currentTarget)()} /></span>{/if}
      <span class="sep"></span>
      <span data-picker-anchor="move"><IconButton icon="move" label="Move to" keys="V" onclick={(e) => picker('move', e.currentTarget)()} /></span>
      <span data-picker-anchor="label"><IconButton icon="label" label="Labels" keys="L" onclick={(e) => picker('label', e.currentTarget)()} /></span>
      <IconButton icon="more" label="More" onclick={more} />
    {:else}
      <span data-picker-anchor><IconButton icon="more" label="More" onclick={more} /></span>
    {/if}
  {:else}
    <IconButton icon="refresh" label="Refresh" onclick={() => attempt(list.sync())} spin={asking} />
    {#if !writing}<IconButton icon="more" label="More" onclick={more} />{/if}
  {/if}

  <span class="end num">
    {#if selection.any}<span class="ellipsis">{count(chosen)}<span class="selected">{' '}selected</span></span>
    {:else if list.loaded && list.total > 0}
      {#if view?.type !== 'role'}<b class="ellipsis" dir="auto">{place}</b>{/if}
      <span class="ellipsis" title={list.coverage === 'partial' ? (list.problem ?? 'The server may have more') : undefined}>{count(list.total)}<span class="word">{' '}{thing}{list.total === 1 ? '' : 's'}</span>{scope}</span>
    {/if}
  </span>
</div>

{#if list.error && list.loaded}
  <div class="banner" role="status">This list may be out of date. {list.error} <button type="button" onclick={() => list.refresh()}>Try again</button></div>
{:else if !writing && list.total > chosen && selection.ids.size >= PAGE}
  <div class="banner" role="status">{plural(chosen, 'conversation')} selected. <button type="button" onclick={() => (selection.everything = list.everything())}>Select all {count(list.total)} in {place}</button></div>
{:else if selection.all}
  <div class="banner" role="status">All {count(list.total)} conversations in {place} are selected. <button type="button" onclick={() => selection.clear()}>Clear selection</button></div>
{:else if list.queryError && list.total > 0}
  <div class="banner" role="status">{sentence(list.queryError)} This is what was found with the rest.</div>
{:else if bins.length > 0 && list.total > 0}
  <div class="banner">Mail stays here until you empty {place}. Many servers do that after 30 days. <button type="button" onclick={emptyBin}>Empty {place} now</button></div>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: 2px; height: 48px; padding: 0 16px 0 8px; border-bottom: 1px solid var(--line); flex: none; }
  .select { display: flex; align-items: center; margin-right: 6px; border-radius: 8px; color: var(--text-2); }
  .select:hover { background: var(--hover); }
  /* In one line with those of the rows. */
  .check { display: grid; place-items: center; width: 30px; height: 36px; }
  .check:disabled { opacity: 0.38; }
  .tick { display: grid; place-items: center; width: 17px; height: 17px; border: 1.75px solid var(--text-3); border-radius: 4px; }
  .on { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
  .arrow { display: grid; place-items: center; width: 24px; height: 36px; border-radius: 6px; }
  .sep { width: 1px; height: 20px; margin: 0 6px; background: var(--line); }
  .end { display: flex; justify-content: flex-end; gap: 10px; flex: 1; min-width: 0; padding-left: 6px; font-size: 12.5px; color: var(--text-3); }
  .end > span { flex: none; max-width: 100%; }
  .end b { min-width: 0; font-weight: 600; color: var(--text-2); }
  .banner { padding: 9px 16px; text-align: center; background: var(--sunken); border-bottom: 1px solid var(--line); flex: none; }
  .banner button { color: var(--accent); font-weight: 600; }
  .banner button:hover { text-decoration: underline; }
  @container list (max-width: 700px) { .bar { padding: 0 10px 0 5px; } .check { width: 32px; } }
  /* The number is enough where there is no room for more. It is still read aloud with the word. */
  @container list (max-width: 440px) { .word, .end b { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); } }
  @container list (max-width: 310px) { .selected { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); } }
</style>
