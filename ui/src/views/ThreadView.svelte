<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // One conversation: its messages, the answers that were begun, and what can be done with it. Made anew for
  // each one that is opened. It hears of changes at any time, and may be closed while an answer is on its way.
  import { rpc, RpcError, type Action, type Mailbox, type Message, type ThreadDetail } from '$lib/ipc/client';
  import DraftCard from '$lib/components/DraftCard.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import LabelChip from '$lib/components/LabelChip.svelte';
  import type { MenuItem } from '$lib/components/Menu.svelte';
  import MessageCard from '$lib/components/MessageCard.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import SourceDialog from '$lib/components/SourceDialog.svelte';
  import { act, currentTarget } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { composers, loadComposer } from '$lib/state/composer.svelte';
  import { conversation, type ConversationHandle } from '$lib/state/conversation.svelte';
  import { cursor } from '$lib/state/cursor.svelte';
  import { drafted } from '$lib/state/filters.svelte';
  import { list } from '$lib/state/list.svelte';
  import { isBin, roleOf, thrown } from '$lib/state/nav';
  import { leaving } from '$lib/state/outbox';
  import { authors, manyToAnswer } from '$lib/state/people';
  import { router } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { whenSeen } from '$lib/util/anchor';
  import { laterWord } from '$lib/util/invite';
  import { printMessages } from '$lib/util/print';
  import { quote } from '$lib/util/query';
  import { realSubject, topic } from '$lib/util/subject';
  import { briefly, visible } from '$lib/util/visible';
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';

  const props: { id: number } = $props();
  const id = untrack(() => props.id);

  let detail = $state.raw<ThreadDetail | null>(null);
  let failure = $state.raw<RpcError | null>(null);
  const expanded = new SvelteSet<number>();
  /** Messages that were here before. What arrives later opens by itself. */
  const seen = new Set<number>();
  /** Subjects inside the encryption, as far as messages have been decrypted. */
  const inner = new SvelteMap<number, string | null>();
  /** What has arrived since then and was not on the screen yet: nobody has read it, and a button at that edge leads there. */
  const unseen = new SvelteMap<number, 'above' | 'below'>();
  /** Messages whose pictures from the web are shown. */
  const pictured = new Set<number>();
  /** Read messages in the middle of a long conversation stay folded away until asked for. */
  let unfolded = $state(false);
  /** The message the keyboard is on. */
  let current = $state<number | null>(null);
  /** The one that reading begins with. Until the keyboard has moved, the next and the previous one are counted from there. */
  let begin: number | null = null;
  let source = $state<number | null>(null);
  let width = $state(innerWidth);
  let scroller: HTMLDivElement;
  let heading = $state<HTMLElement>();

  const messages = $derived(detail?.messages ?? []);
  /** What an answer refers to. A message that has not left yet cannot be answered, and one that nobody has seen yet is not meant. */
  const newest = $derived(messages.findLast((m) => !leaving(m) && !unseen.has(m.id)));
  const subject = $derived(realSubject(detail?.subject ?? '', messages.map((m) => ({ subject: m.subject, inner: inner.get(m.id) }))));
  const name = $derived(topic(subject, messages.some((m) => m.security.encrypted)));
  const role = $derived(roleOf(router.view));
  const inInbox = $derived(detail?.mailbox_ids.some((b) => app.mailboxById.get(b)?.role === 'inbox') ?? false);
  /** All of it lies in Trash or in Spam. Until it is here, the list tells. */
  const gone = $derived(messages.length > 0 ? messages.every(thrown) : isBin(role));
  const spam = $derived(gone && (role === 'junk' || (messages.length > 0 && messages.every((m) => m.mailbox_ids.some((b) => app.mailboxById.get(b)?.role === 'junk')))));
  /** The list stays next to it. */
  const beside = $derived(conversation.beside);
  /** Not enough room for all buttons. The menu has the others. */
  const tight = $derived(width < (beside ? 400 : 570));
  const labels = $derived((detail?.label_ids ?? []).map((l) => app.mailboxById.get(l)).filter((l) => l !== undefined));
  /** What the x on one of them does. Where mail is in one folder at a time, it cannot be taken out of a folder, only moved. */
  function without(l: Mailbox): Action | null {
    if (l.kind !== 'label' && !app.accountById.get(l.account_id)?.caps.multi_mailbox) return null;
    return l.role === 'inbox' ? { type: 'archive' } : l.role ? null : { type: 'remove_label', mailbox_id: l.id };
  }
  const position = $derived(list.indexOf(id));
  let stood = -1;
  /** Its place in the list, or the one it had: in a list of unread mail, reading it takes it away. */
  const place = $derived.by(() => (position < 0 ? stood : (stood = position)));
  const newer = $derived(list.row(place - 1));
  const older = $derived(list.row(position < 0 ? place : place + 1));
  // A draft joins its conversation when it is first saved. Before that, the message it answers says where it belongs.
  const answers = $derived(composers.open.filter((c) => c.place === 'thread' && !c.leaving && (c.draft.thread_id === id || messages.some((m) => m.id === c.draft.related))));
  const drafts = $derived((detail?.drafts ?? []).filter((d) => !composers.has(d.id)));
  const all = $derived(messages.every((m) => expanded.has(m.id)));
  const news = $derived(messages.filter((m) => m.unread && unseen.has(m.id)));
  const above = $derived(news[0] !== undefined && unseen.get(news[0].id) === 'above');

  /** First and last index of the run that is folded into one line, if any. */
  const fold = $derived.by(() => {
    if (unfolded || messages.length < 6) return null;
    let from = -1;
    let to = -1;
    for (let i = 1; i < messages.length - 1; i++) {
      if (expanded.has(messages[i]!.id)) { if (from >= 0) break; continue; }
      if (from < 0) from = i;
      to = i;
    }
    return from >= 0 && to - from >= 2 ? { from, to } : null;
  });

  // ── Loading ──

  /** The user has left. Whatever comes now is for nobody. */
  let closed = false;
  let loading = false;
  let again = false;
  /** Asks one question at a time, and once more if something has changed since: the last answer is then the newest. */
  async function load(): Promise<void> {
    again = true;
    if (loading) return;
    loading = true;
    while (again && !closed) {
      again = false;
      try {
        const d = await rpc('threads.get', { thread_id: id });
        if (!closed) await show(d);
      } catch (e) {
        if (!closed) fail(RpcError.from(e));
      }
    }
    loading = false;
  }
  function fail(e: RpcError): void {
    failure = e;
    // Anything else keeps what is known on the screen.
    if (e.kind === 'not_found') detail = conversation.detail = null;
    conversation.arrived();
  }
  async function show(d: ThreadDetail): Promise<void> {
    // It has become part of another one.
    if (d.id !== id) {
      if (cursor.id === id) cursor.id = d.id;
      return router.openThread(d.id, true);
    }
    const first = detail === null;
    const last = d.messages.at(-1);
    const arrived = first ? [] : d.messages.filter((m) => m.unread && !m.outgoing && !seen.has(m.id));
    for (const m of d.messages) {
      if (seen.has(m.id)) continue;
      seen.add(m.id);
      if (!m.unread) settled.add(m.id);
      if (m.unread || m === last || (first && m.starred)) expanded.add(m.id);
    }
    detail = conversation.detail = d;
    failure = null;
    conversation.arrived();
    if (first) {
      await tick();
      if (closed) return;
      // The keyboard comes along, unless it is busy elsewhere. A list next to this one keeps it.
      const at = document.activeElement;
      if (!beside && (!at || at === document.body || at.closest('[inert]'))) heading?.focus({ preventScroll: true });
      // Start at the first message that is new. The ones before it are known, those with a star as well.
      const start = d.messages.find((m) => m.unread) ?? last;
      begin = start?.id ?? null;
      if (start && start !== d.messages[0]) card(start.id)?.scrollIntoView({ block: 'start' });
    } else if (arrived.length > 0) {
      await tick();
      if (closed) return;
      for (const m of arrived) announce(m.id);
    }
    read();
  }
  function announce(message: number): void {
    const el = card(message);
    if (!el) return;
    const [at, around] = [el.getBoundingClientRect(), scroller.getBoundingClientRect()];
    if (at.top < around.bottom - 60 && at.bottom > around.top + 60) return;
    unseen.set(message, at.top < around.top ? 'above' : 'below');
    watching.push(whenSeen(el, () => { unseen.delete(message); read(); }));
  }
  const watching: (() => void)[] = [];
  const card = (message: number) => scroller?.querySelector<HTMLElement>(`[data-message="${message}"]`);

  // ── Marking as read ──

  /** Messages that were read when they came here, or have been marked since. How somebody marks them after that is how they stay. */
  const settled = new Set<number>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const away = () => document.hidden || !document.hasFocus();
  /** Opened messages count as read, after the time the user has set, and as long as somebody is there to read them. */
  function read(): void {
    const wait = app.settings.mark_read_after;
    if (closed || timer !== undefined || wait < 0 || away()) return;
    const due = messages.filter((m) => m.unread && expanded.has(m.id) && !settled.has(m.id) && !unseen.has(m.id)).map((m) => m.id);
    if (due.length === 0) return;
    timer = setTimeout(() => {
      timer = undefined;
      if (away()) return;
      const ids = messages.filter((m) => m.unread && expanded.has(m.id) && due.includes(m.id)).map((m) => m.id);
      for (const m of ids) settled.add(m);
      if (ids.length > 0) void rpc('actions.apply', { target: { type: 'messages', ids }, action: { type: 'mark_read' } }).catch((e) => toasts.error(e));
      read();
    }, wait * 1000);
  }

  // ── Doing things ──

  const reply = (m: Message | undefined, everybody: boolean) => { if (m) void composers.start({ type: 'reply', message_id: m.id, all: everybody }, 'thread'); };
  const forward = (m: Message | undefined, as_attachment = false) => { if (m) void composers.start({ type: 'forward', message_id: m.id, as_attachment }, 'thread'); };
  const chosen = () => messages.find((m) => m.id === current && !leaving(m)) ?? newest;

  /** Opened by hand, a message is read once more, whatever it was marked as. */
  function open(m: Message): void {
    expanded.add(m.id);
    settled.delete(m.id);
    read();
  }
  /** Opens a message, and takes the keyboard there. */
  function goTo(m: Message, block: 'start' | 'nearest'): void {
    unfolded = true;
    current = m.id;
    open(m);
    void tick().then(() => {
      const to = card(m.id);
      to?.focus({ preventScroll: true });
      to?.scrollIntoView({ block });
    });
  }
  const handle: ConversationHandle = {
    reply: (everybody) => reply(chosen(), everybody),
    forward: () => forward(chosen()),
    step: (by) => {
      const at = messages.findIndex((m) => m.id === (current ?? begin));
      const m = messages[at < 0 ? messages.length - 1 : Math.max(0, Math.min(messages.length - 1, at + by))];
      if (m) goTo(m, 'nearest');
    },
    expand: (everything) => {
      unfolded = everything;
      for (const m of messages) if (everything || m === messages.at(-1)) expanded.add(m.id); else expanded.delete(m.id);
      read();
    },
    news: () => {
      const [m] = news;
      if (!m) return;
      current = m.id;
      const to = card(m.id);
      to?.focus({ preventScroll: true });
      to?.scrollIntoView({ block: 'start' });
    },
    go: (by) => {
      const to = by < 0 ? newer : older;
      if (!to) return;
      cursor.id = to.id;
      router.openThread(to.id, true);
    },
  };

  onMount(() => {
    conversation.handle = handle;
    conversation.unseen = unseen;
    void load();
    if (position >= 0) list.show(Math.max(0, position - 1), position + 1);
    const off = app.on((e) => {
      if (e.type === 'threads_changed' ? (e.thread_ids?.includes(id) ?? e.account_id === detail?.account_id) : e.type === 'body_ready' && messages.some((m) => m.id === e.message_id)) void load();
    });
    return () => {
      closed = true;
      off();
      clearTimeout(timer);
      for (const stop of watching) stop();
      if (conversation.handle !== handle) return;
      conversation.handle = conversation.detail = null;
      conversation.unseen = new Map();
    };
  });
  // A new inline answer should be visible at once. What is written in it later is no reason to scroll.
  const answering = $derived(answers.length);
  $effect(() => { if (answering > 0) void tick().then(() => scroller?.querySelector('.answer:last-of-type')?.scrollIntoView({ block: 'nearest' })); });

  const pick = (kind: 'snooze' | 'move' | 'label', anchor: Element) => () => {
    const target = currentTarget();
    if (target) floating.openPicker({ kind, anchor, target });
  };
  const print = (which: Message[]) => { if (detail) void printMessages(name, which, pictured).catch((e) => toasts.error(e)); };

  function more(e: MouseEvent): void {
    if (!detail) return;
    const d = detail;
    const anchor = e.currentTarget as Element;
    const items: MenuItem[] = [
      ...(tight && !gone ? [{ label: t('action.reportSpam'), icon: 'junk' as const, keys: '!', run: () => void act({ type: 'junk' }) }] : []),
      ...(tight ? [
        ...(d.snoozed_until ? [{ label: t('action.unsnooze'), icon: 'inbox' as const, run: () => void act({ type: 'unsnooze' }) }] : gone ? [] : [{ label: t('action.snooze'), icon: 'snooze' as const, keys: 'B', run: pick('snooze', anchor) }]),
        { label: t('action.moveTo'), icon: 'move' as const, keys: 'V', run: pick('move', anchor) }, { label: t('action.labels'), icon: 'label' as const, keys: 'L', run: pick('label', anchor) }, 'separator' as const,
      ] : []),
      { label: d.starred ? t('action.removeStar') : t('action.addStar'), icon: 'star', keys: 'S', run: () => void act({ type: d.starred ? 'unstar' : 'star' }, undefined, { quiet: true }) },
      { label: d.important ? t('action.markAsNotImportant') : t('action.markAsImportant'), icon: 'important', keys: d.important ? '−' : '+', run: () => void act({ type: d.important ? 'not_important' : 'important' }) },
      { label: d.muted ? t('action.unmute') : t('action.mute'), icon: d.muted ? 'unmute' : 'mute', keys: 'M', run: () => void act({ type: d.muted ? 'unmute' : 'mute' }) },
      'separator',
      ...(newest && !newest.outgoing ? [{ label: t('action.filterMailLikeThis'), icon: 'filter' as const, run: () => { drafted.query = `from:${quote(newest.from.email)}`; router.settings('filters'); } }] : []),
      { label: t('action.printAll'), icon: 'print', run: () => print(messages) },
    ];
    floating.openMenu(anchor, t('common.more'), items);
  }
</script>

<!-- Somebody is there again, and has the messages that came meanwhile before them. -->
<svelte:window onfocus={read} />
<svelte:document onvisibilitychange={read} />

{#snippet tools()}
  <span class="sep"></span>
  {#if gone}
    <IconButton icon="restore" label={spam ? t('action.notSpam') : t('action.moveToInbox')} onclick={() => act({ type: spam ? 'not_junk' : 'move_to_inbox' })} />
    <IconButton icon="trash" label={t('action.deleteForever')} keys="#" onclick={() => act({ type: 'delete_forever' })} />
  {:else}
    {#if inInbox || detail === null}<IconButton icon="archive" label={t('action.archive')} keys="E" onclick={() => act({ type: 'archive' })} />{:else}<IconButton icon="inbox" label={t('action.moveToInbox')} onclick={() => act({ type: 'move_to_inbox' })} />{/if}
    {#if !tight}<IconButton icon="junk" label={t('action.reportSpam')} keys="!" onclick={() => act({ type: 'junk' })} />{/if}
    <IconButton icon="trash" label={t('common.delete')} keys="#" onclick={() => act({ type: 'trash' })} />
  {/if}
  {#if !tight}<span class="sep"></span>{/if}
  <IconButton icon="unread" label={t('action.markAsUnread')} keys="Shift+U" onclick={() => act({ type: 'mark_unread' }, undefined, { quiet: true })} />
  {#if !tight}
    {#if detail?.snoozed_until}<IconButton icon="inbox" label={t('action.unsnooze')} onclick={() => act({ type: 'unsnooze' })} />{:else if !gone}<span data-picker-anchor="snooze"><IconButton icon="snooze" label={t('action.snooze')} keys="B" onclick={(e) => pick('snooze', e.currentTarget)()} /></span>{/if}
    <span data-picker-anchor="move"><IconButton icon="move" label={t('action.moveTo')} keys="V" onclick={(e) => pick('move', e.currentTarget)()} /></span>
    <span data-picker-anchor="label"><IconButton icon="label" label={t('action.labels')} keys="L" onclick={(e) => pick('label', e.currentTarget)()} /></span>
    <IconButton icon="more" label={t('common.more')} onclick={more} />
  {:else}
    <span data-picker-anchor><IconButton icon="more" label={t('common.more')} onclick={more} /></span>
  {/if}
{/snippet}

<div class="thread" bind:clientWidth={width}>
  <div class="bar" role="toolbar" aria-label={t('message.conversation')}>
    <IconButton icon={beside ? 'close' : 'back'} label={beside ? t('common.close') : t('message.backToTheList')} keys="U" onclick={() => router.openThread(null)} />
    {#if detail === null ? !failure : newest}{@render tools()}{/if}
    {#if place >= 0 && !beside}
      <span class="end num">{#if position >= 0 && !tight}{t('message.positionInList', { position: position + 1, total: list.total })}{/if}</span>
      <span data-steps>
        <IconButton icon="left" label={t('message.newer')} keys="K" disabled={!newer} onclick={() => handle.go(-1)} />
        <IconButton icon="right" label={t('message.older')} keys="J" disabled={!older} onclick={() => handle.go(1)} />
      </span>
    {/if}
  </div>

  <div bind:this={scroller} class="scroll body">
    {#if detail}
      {#if failure}<div class="stale"><Notice icon="offline" tone="warn"><b>{t('message.thisMayBeOutOfDate')}</b> {engine(failure.message)}{#snippet actions()}<button type="button" onclick={load}>{t('common.tryAgain')}</button>{/snippet}</Notice></div>{/if}
      <div class="title">
        <h1 bind:this={heading} tabindex="-1" class="selectable" dir="auto">{visible(name)}</h1>
        {#each labels as l (l.id)}
          {const remove = $derived(without(l))}
          <LabelChip mailbox={l} onremove={remove ? () => act(remove) : undefined} />
        {/each}
        {#if detail.muted}<span class="state"><Icon name="mute" size={13} />{t('message.muted')}</span>{/if}
        <span class="tools">
          {#if messages.length > 1}<IconButton small icon={all ? 'up' : 'down'} label={all ? t('message.collapseAll') : t('message.expandAll')} onclick={() => handle.expand(!all)} />{/if}
          <IconButton small icon="print" label={t('action.printAll')} onclick={() => print(messages)} />
        </span>
      </div>

      {#each messages as m, i (m.id)}
        {#if fold && i === fold.from}
          <button type="button" class="fold" onclick={() => (unfolded = true)}><T k="message.countOlderMessages" values={{ count: fold.to - fold.from + 1 }}>{#snippet num(text: string)}<span class="num">{text}</span>{/snippet}</T></button>
        {:else if !fold || i < fold.from || i > fold.to}
          <MessageCard message={m} expanded={expanded.has(m.id)} current={current === m.id} title={subject} soon={unseen.has(m.id)} later={laterWord(m, messages)} onshow={(to) => goTo(to, 'start')} ontoggle={() => { if (!expanded.delete(m.id)) open(m); }} onread={(b) => { inner.set(m.id, b.subject); if (b.images_loaded) pictured.add(m.id); else pictured.delete(m.id); }}
            onreply={(everybody) => reply(m, everybody)} onforward={(as_attachment) => forward(m, as_attachment)} onsource={() => (source = m.id)} onprint={() => print([m])} />
        {/if}
      {/each}

      {#each drafts as d (d.id)}<DraftCard draft={d} onopen={() => void composers.start({ type: 'draft', draft_id: d.id }, 'thread')} />{/each}

      {#each answers as c (c.key)}
        <div class="answer">{#await loadComposer() then { default: Composer }}<Composer entry={c} />{/await}</div>
      {:else}
        {#if newest}
          <div class="next">
            <button type="button" class="btn" onclick={() => reply(newest, false)}><Icon name="reply" size={17} />{t('action.reply')}</button>
            {#if manyToAnswer(newest)}<button type="button" class="btn" onclick={() => reply(newest, true)}><Icon name="replyall" size={17} />{t('action.replyToAll')}</button>{/if}
            <button type="button" class="btn" onclick={() => forward(newest)}><Icon name="forward" size={17} />{t('action.forward')}</button>
          </div>
        {/if}
      {/each}
    {:else if failure}
      <div class="lost"><h2>{failure.kind === 'not_found' ? t('message.thisConversationIsGone') : t('message.thisConversationCouldNotBeOpened')}</h2><p>{failure.kind === 'not_found' ? t('message.itWasDeletedOrMovedOn') : failure.message}</p>
        <button type="button" class="btn" onclick={() => (failure?.kind === 'not_found' ? router.openThread(null) : load())}>{failure.kind === 'not_found' ? t('message.backToTheList') : t('common.tryAgain')}</button></div>
    {:else}
      <div class="waiting" role="status"><span class="visually-hidden">{t('message.loadingTheConversation')}</span><i style="width:46%"></i><i style="width:88%"></i><i style="width:72%"></i></div>
    {/if}
  </div>
  <div class={['news', { above }]} role="status">
    {#if news[0]}<button type="button" onclick={handle.news}><Icon name={above ? 'up' : 'down'} size={16} /><span>{news.length > 1 ? t('message.countNewMessages', { count: news.length }) : t('message.newMessageFromName', { name: briefly(news[0].from) })}</span></button>{/if}
  </div>
</div>
{#if source !== null}<SourceDialog message_id={source} onclose={() => (source = null)} />{/if}

<style>
  /* What is in it goes by its width, and not by that of the window. */
  .thread { container: conversation / inline-size; position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--surface); }
  .bar { display: flex; align-items: center; gap: 2px; flex: none; height: 48px; padding-block: 0; padding-inline: 10px 12px; border-bottom: 1px solid var(--line); }
  .sep { width: 1px; height: 20px; margin: 0 6px; background: var(--line); }
  .end { margin-inline-start: auto; padding-inline-end: 8px; font-size: 12.5px; color: var(--text-3); white-space: nowrap; }
  .body { --space-below: 48px; flex: 1; min-height: 0; padding: 0 24px var(--space-below); scrollbar-gutter: stable; }
  /* The buttons of an answer stay at the bottom, so whatever is scrolled to has to stop above them. */
  .body:has(.answer) { scroll-padding-bottom: 112px; }
  .stale { padding-block: 12px 0; padding-inline: 54px 0; margin-bottom: -12px; }
  .title { display: flex; align-items: center; flex-wrap: wrap; gap: 6px 8px; padding-block: 18px 10px; padding-inline: 54px 0; }
  h1 { min-width: 0; font-size: 21px; font-weight: 550; line-height: 1.3; letter-spacing: -0.012em; overflow-wrap: anywhere; }
  h1:focus { outline: none; }
  .state { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; color: var(--text-3); }
  .tools { display: flex; margin-inline-start: auto; }
  .fold { display: flex; align-items: center; gap: 10px; width: 100%; height: 44px; border-bottom: 1px solid var(--line); color: var(--text-2); }
  .fold:hover { background: var(--hover); }
  .fold span { display: grid; place-items: center; width: 34px; height: 34px; margin-inline-start: 3px; margin-inline-end: 2px; border-radius: 50%; background: var(--sunken); font-weight: 600; }
  .next { display: flex; flex-wrap: wrap; gap: 10px; padding-block: 20px 0; padding-inline: 54px 0; }
  .answer { padding-block: 18px 0; padding-inline: 54px 0; }
  .news { position: absolute; z-index: 4; inset: auto 16px 16px; display: grid; justify-items: center; pointer-events: none; }
  .news.above { inset: 58px 16px auto; }
  .news button {
    display: flex; align-items: center; gap: 6px; max-width: 100%; height: 34px; padding-block: 0; padding-inline: 10px 16px; border-radius: 17px; background: var(--accent); color: var(--on-accent);
    font-size: 13px; font-weight: 550; box-shadow: var(--shadow-2); pointer-events: auto; animation: appear 0.16s 0.12s both;
  }
  .news button:hover { background: var(--accent-hover, var(--accent)); }
  .news span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .lost { display: grid; justify-items: center; gap: 8px; padding: 90px 24px; text-align: center; }
  .lost h2 { font-size: 17px; font-weight: 600; }
  .lost p { margin-bottom: 8px; color: var(--text-2); }
  /* Most answers come before anyone could see this. */
  .waiting { display: grid; gap: 14px; padding-block: 28px 0; padding-inline: 54px 0; animation: appear 0.2s 0.25s both; }
  .waiting i { height: 11px; border-radius: 6px; background: var(--sunken); }
  @keyframes appear { from { opacity: 0; } }
  @container conversation (max-width: 600px) {
    .bar { padding: 0 4px; }
    .body { --space-below: 32px; padding-inline: 14px; }
    .title, .next, .answer, .stale, .waiting { padding-inline-start: 0; }
    .title { padding: 14px 0 6px; }
    h1 { flex: 1 1 100%; font-size: 19px; }
  }
  @container conversation (max-width: 340px) {
    .bar { gap: 0; }
    .sep { display: none; }
    .end { padding: 0; }
  }
</style>
