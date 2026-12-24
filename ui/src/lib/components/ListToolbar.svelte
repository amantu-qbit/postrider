<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import type { Mailbox, ThreadRow } from '$lib/ipc/client';
  import { act, inInbox, selectedTarget } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { drafted } from '$lib/state/filters.svelte';
  import { list, PAGE } from '$lib/state/list.svelte';
  import { empty, isEmpty, whose } from '$lib/state/mailboxes';
  import { categoryName, isBin, nameOf, roleOf, unsent, viewTitle } from '$lib/state/nav';
  import { shared, type Choice } from '$lib/state/outbox';
  import { router } from '$lib/state/router.svelte';
  import { attempt, floating, selection } from '$lib/state/ui.svelte';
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
  const place = $derived(tab ? categoryName(tab) : view ? viewTitle(view) : t('list.thisView'));

  const pick = (test: (r: ThreadRow) => boolean) => () => selection.set(loaded.filter(test).map((r) => list.key(r)));
  function toggleAll(): void {
    if (selection.any) selection.clear();
    else pick(() => true)();
  }
  function choose(e: MouseEvent): void {
    floating.openMenu(e.currentTarget as Element, t('list.select'), [
      { label: t('list.selectAllOfThem'), run: pick(() => true) }, { label: t('list.selectNoneOfThem'), run: () => selection.clear() },
      ...(writing ? [] : [
        { label: t('list.selectRead'), run: pick((r) => r.unread_count === 0) }, { label: t('list.selectUnread'), run: pick((r) => r.unread_count > 0) },
        { label: t('list.selectStarred'), run: pick((r) => r.starred) }, { label: t('list.selectNotStarred'), run: pick((r) => !r.starred) },
      ]),
    ]);
  }
  const emptying = (): MenuItem[] => bins.map((b) => ({ label: t('labels.emptyMailbox', { mailbox: bins.length > 1 ? whose(b) : nameOf(b) }), icon: 'trash', danger: true, disabled: isEmpty(b), run: () => void empty(b) }));
  function emptyBin(e: MouseEvent): void {
    const full = bins.filter((b) => !isEmpty(b));
    if (full.length === 1) void empty(full[0]!);
    else floating.openMenu(e.currentTarget as Element, t('labels.emptyMailbox', { mailbox: place }), emptying());
  }
  function more(e: MouseEvent): void {
    const anchor = e.currentTarget as Element;
    const items: MenuItem[] = [];
    if (selection.any) {
      if (tight) {
        if (!bin) items.push({ label: t('action.reportSpam'), icon: 'junk', keys: '!', run: () => void act({ type: 'junk' }) });
        items.push(view?.type === 'snoozed' ? { label: t('action.unsnooze'), icon: 'inbox', run: () => void act({ type: 'unsnooze' }) } : { label: t('action.snooze'), icon: 'snooze', keys: 'B', run: picker('snooze', anchor) });
        items.push({ label: t('action.moveTo'), icon: 'move', keys: 'V', run: picker('move', anchor) }, { label: t('action.labels'), icon: 'label', keys: 'L', run: picker('label', anchor) }, 'separator');
      }
      // Both ways where they differ, or where some have not been read from the disk.
      const some = (test: (r: ThreadRow) => boolean) => rows.length < chosen || rows.some(test);
      if (some((r) => !r.starred)) items.push({ label: t('action.addStar'), icon: 'star', keys: 'S', run: () => void act({ type: 'star' }) });
      if (some((r) => r.starred)) items.push({ label: t('action.removeStar'), icon: 'star', run: () => void act({ type: 'unstar' }) });
      if (some((r) => !r.important)) items.push({ label: t('action.markAsImportant'), icon: 'important', keys: '+', run: () => void act({ type: 'important' }) });
      if (some((r) => r.important)) items.push({ label: t('action.markAsNotImportant'), icon: 'important', keys: '−', run: () => void act({ type: 'not_important' }) });
      if (some((r) => !r.muted)) items.push({ label: t('action.mute'), icon: 'mute', keys: 'M', run: () => void act({ type: 'mute' }) });
      if (some((r) => r.muted)) items.push({ label: t('action.unmute'), icon: 'unmute', run: () => void act({ type: 'unmute' }) });
      const senders = [...new Set(rows.flatMap((r) => r.people).filter((p) => p.name !== 'me').map((p) => p.email))];
      if (senders.length > 0 && senders.length <= 8) {
        items.push('separator', { label: t('action.filterMailLikeThis'), icon: 'filter', run: () => { drafted.query = senders.length === 1 ? `from:${quote(senders[0]!)}` : `from:(${senders.map(quote).join(' OR ')})`; router.settings('filters'); } });
      }
    } else if (view) {
      items.push({ label: t('action.markAllAsRead'), icon: 'read', disabled: list.unread === 0, run: () => void act({ type: 'mark_read' }, list.everything()) });
      if (bins.length > 0) items.push('separator', ...emptying());
      if (view.type === 'search' && view.query) items.push({ label: t('list.createFilterFromThisSearch'), icon: 'filter', run: () => { drafted.query = view.query; router.settings('filters'); } });
    }
    floating.openMenu(anchor, t('common.more'), items);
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
  const scope = $derived(list.coverage === 'loading' ? t('list.soFar') : list.coverage === 'partial' ? t('list.onThisDevice') : '');
</script>

<div class="bar" role="toolbar" aria-label={t('list.conversations')}>
  <div class="select">
    <button type="button" class="check" role="checkbox" aria-checked={whole ? true : selection.any ? 'mixed' : false} aria-label={t('list.selectAll')} title={t('list.selectAll')} disabled={loaded.length === 0} onclick={toggleAll}>
      <span class={['tick', { on: selection.any }]}>{#if whole}<Icon name="check" size={13} />{:else if selection.any}<Icon name="minus" size={13} />{/if}</span>
    </button>
    <button type="button" class="arrow" aria-label={t('list.select2')} aria-haspopup="menu" onclick={choose}><Icon name="down" size={14} /></button>
  </div>

  {#if selection.any && writing === 'drafts'}
    <IconButton icon="trash" label={t('list.discardDrafts', { count: chosen })} keys="#" onclick={() => act({ type: 'trash' })} />
  {:else if selection.any && writing === 'outbox'}
    {#each shared(entries(), app.outbox) as c (c.label)}<IconButton icon={c.icon} label={c.label} onclick={() => settle(c)} />{/each}
  {:else if selection.any}
    {#if bin}
      <IconButton icon="restore" label={role === 'junk' ? t('action.notSpam') : t('action.moveToInbox')} onclick={() => act({ type: role === 'junk' ? 'not_junk' : 'move_to_inbox' })} />
      <IconButton icon="trash" label={t('action.deleteForever')} keys="#" onclick={() => act({ type: 'delete_forever' })} />
    {:else}
      {#if inside && role !== 'archive'}<IconButton icon="archive" label={t('action.archive')} keys="E" onclick={() => act({ type: 'archive' })} />{:else}<IconButton icon="inbox" label={t('action.moveToInbox')} onclick={() => act({ type: 'move_to_inbox' })} />{/if}
      {#if !tight}<IconButton icon="junk" label={t('action.reportSpam')} keys="!" onclick={() => act({ type: 'junk' })} />{/if}
      <IconButton icon="trash" label={t('common.delete')} keys="#" onclick={() => act({ type: 'trash' })} />
    {/if}
    {#if !tight}<span class="sep"></span>{/if}
    <IconButton icon={anyUnread ? 'read' : 'unread'} label={anyUnread ? t('action.markAsRead') : t('action.markAsUnread')} keys={anyUnread ? 'Shift+I' : 'Shift+U'} onclick={() => act({ type: anyUnread ? 'mark_read' : 'mark_unread' }, undefined, { quiet: true })} />
    {#if !tight}
      {#if view?.type === 'snoozed'}<IconButton icon="inbox" label={t('action.unsnooze')} onclick={() => act({ type: 'unsnooze' })} />{:else if !bin}<span data-picker-anchor="snooze"><IconButton icon="snooze" label={t('action.snooze')} keys="B" onclick={(e) => picker('snooze', e.currentTarget)()} /></span>{/if}
      <span class="sep"></span>
      <span data-picker-anchor="move"><IconButton icon="move" label={t('action.moveTo')} keys="V" onclick={(e) => picker('move', e.currentTarget)()} /></span>
      <span data-picker-anchor="label"><IconButton icon="label" label={t('action.labels')} keys="L" onclick={(e) => picker('label', e.currentTarget)()} /></span>
      <IconButton icon="more" label={t('common.more')} onclick={more} />
    {:else}
      <span data-picker-anchor><IconButton icon="more" label={t('common.more')} onclick={more} /></span>
    {/if}
  {:else}
    <IconButton icon="refresh" label={t('list.refresh')} onclick={() => attempt(list.sync())} spin={asking} />
    {#if !writing}<IconButton icon="more" label={t('common.more')} onclick={more} />{/if}
  {/if}

  <span class="end num">
    {#if selection.any}<span class="ellipsis"><T k="list.selected" values={{ count: chosen }}>{#snippet word(text: string)}<span class="selected">{text}</span>{/snippet}</T></span>
    {:else if list.loaded && list.total > 0}
      {#if view?.type !== 'role'}<b class="ellipsis" dir="auto">{place}</b>{/if}
      <span class="ellipsis" title={list.coverage === 'partial' ? (list.problem ?? t('list.theServerMayHaveMore')) : undefined}>{#snippet word(text: string)}<span class="word">{text}</span>{/snippet}{#if writing === 'drafts'}<T k="list.countDrafts" values={{ count: list.total }} {word} />{:else if writing === 'outbox'}<T k="list.countMessages" values={{ count: list.total }} {word} />{:else}<T k="list.countConversations" values={{ count: list.total }} {word} />{/if}{scope && ` ${scope}`}</span>
    {/if}
  </span>
</div>

{#if list.error && list.loaded}
  <div class="banner" role="status">{t('list.thisListMayBeOutOf', { why: list.error })} <button type="button" onclick={() => list.refresh()}>{t('common.tryAgain')}</button></div>
{:else if !writing && list.total > chosen && selection.ids.size >= PAGE}
  <div class="banner" role="status">{t('list.countConversationsSelected', { count: chosen })} <button type="button" onclick={() => (selection.everything = list.everything())}>{t('list.selectAllCountInPlace', { count: list.total, place })}</button></div>
{:else if selection.all}
  <div class="banner" role="status">{t('list.allCountConversationsInPlaceAre', { count: list.total, place })} <button type="button" onclick={() => selection.clear()}>{t('list.clearSelection')}</button></div>
{:else if list.queryError && list.total > 0}
  <div class="banner" role="status">{t('list.whyThisIsWhatWasFound', { why: sentence(list.queryError) })}</div>
{:else if bins.length > 0 && list.total > 0}
  <div class="banner">{t('list.mailStaysHereUntilYouEmpty', { place })} <button type="button" onclick={emptyBin}>{t('list.emptyPlaceNow', { place })}</button></div>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: 2px; height: 48px; padding-block: 0; padding-inline: 8px 16px; border-bottom: 1px solid var(--line); flex: none; }
  .select { display: flex; align-items: center; margin-inline-end: 6px; border-radius: var(--r-1); color: var(--text-2); }
  .select:hover { background: var(--hover); }
  /* In one line with those of the rows. */
  .check { display: grid; place-items: center; width: 30px; height: 36px; }
  .check:disabled { opacity: 0.38; }
  .tick { display: grid; place-items: center; width: 17px; height: 17px; border: 1.75px solid var(--text-3); border-radius: 4px; }
  .on { background: var(--fill); border-color: var(--fill); color: var(--on-fill); }
  .arrow { display: grid; place-items: center; width: 24px; height: 36px; border-radius: var(--r-1); }
  .sep { width: 1px; height: 20px; margin: 0 6px; background: var(--line); }
  .end { display: flex; justify-content: flex-end; gap: 10px; flex: 1; min-width: 0; padding-inline-start: 6px; font-size: 12.5px; color: var(--text-3); }
  .end > span { flex: none; max-width: 100%; }
  .end b { min-width: 0; font-weight: 600; color: var(--text-2); }
  .banner { padding: 9px 16px; text-align: center; background: var(--sunken); border-bottom: 1px solid var(--line); flex: none; }
  .banner button { color: var(--accent); font-weight: 600; }
  .banner button:hover { text-decoration: underline; }
  @container list (max-width: 700px) { .bar { padding-block: 0; padding-inline: 5px 10px; } .check { width: 32px; } }
  /* The number is enough where there is no room for more. It is still read aloud with the word. */
  @container list (max-width: 440px) { .word, .end b { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); } }
  @container list (max-width: 310px) { .selected { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); } }
</style>
