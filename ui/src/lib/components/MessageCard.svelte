<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import { rpc, RpcError, type Address, type Message, type MessageBody } from '$lib/ipc/client';
  import { act } from '$lib/state/actions.svelte';
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { composers } from '$lib/state/composer.svelte';
  import { drafted } from '$lib/state/filters.svelte';
  import { openLink, registerLinks } from '$lib/state/links';
  import { planned } from '$lib/state/nav';
  import { filed, leaving, trouble } from '$lib/state/outbox';
  import { addPerson, authors, isBlocked, isMe, manyToAnswer } from '$lib/state/people';
  import { router } from '$lib/state/router.svelte';
  import { dialogs, floating, toasts } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { dateAndTime, fullDate, listed, relative, rowDate } from '$lib/util/format';
  import { sameAddress } from '$lib/util/address';
  import { keepPlace, whenNear } from '$lib/util/anchor';
  import { readMailto } from '$lib/util/mailto';
  import { quote } from '$lib/util/query';
  import { badges, caution, signedElsewhen } from '$lib/util/security';
  import { reachable } from '$lib/util/syncline';
  import { briefly, called, visible } from '$lib/util/visible';
  import { onDestroy, tick, untrack } from 'svelte';
  import AttachmentList from './AttachmentList.svelte';
  import Avatar from './Avatar.svelte';
  import BodyFrame from './BodyFrame.svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import InviteCard from './InviteCard.svelte';
  import Notice from './Notice.svelte';
  import OutboxNotice from './OutboxNotice.svelte';
  import Popover from './Popover.svelte';
  import type { MenuItem } from './Menu.svelte';

  interface Props {
    message: Message;
    expanded: boolean;
    /** The keyboard is on this message. */
    current: boolean;
    /** What the conversation is called. */
    title: string;
    /** It is probably what is read next, so its text is there before anybody comes near. */
    soon: boolean;
    /** It invites to an event, and this is what the organiser has written about that since then. */
    later: Message | null;
    ontoggle: () => void;
    /** Go to another message of the conversation. */
    onshow: (message: Message) => void;
    /** The text is on the screen. */
    onread: (body: MessageBody) => void;
    onreply: (all: boolean) => void;
    onforward: (as_attachment: boolean) => void;
    onsource: () => void;
    onprint: () => void;
  }
  let { message: m, expanded, current, title, soon, later, ontoggle, onshow, onread, onreply, onforward, onsource, onprint }: Props = $props();

  let body = $state.raw<MessageBody | null>(null);
  let failure = $state.raw<RpcError | null>(null);
  let details = $state<HTMLElement | null>(null);
  let busy = $state('');
  let article: HTMLElement;
  let frame = $state<ReturnType<typeof BodyFrame>>();
  /** Pictures that could not be loaded. */
  let missing = $state(0);
  /** Number of the last question. Answers to those before it are out of date, and all of them once this is gone. */
  let asked = 0;
  onDestroy(() => asked++);

  /** `quietly`: nobody has asked for it, so nobody has to hear that it was not possible. */
  async function load(load_images = false, quietly = false): Promise<void> {
    const mine = ++asked;
    failure = null;
    try {
      const b = await rpc('messages.body', { message_id: m.id, load_images });
      if (mine !== asked) return;
      body = b;
      onread(b);
    } catch (e) {
      if (mine !== asked) return;
      if (!body) failure = RpcError.from(e);
      else if (!quietly) toasts.error(e);
    }
  }
  /** Whether the text is on this device. */
  const local = $derived(m.body_ready);
  /** On the screen, or almost. Of a hundred new messages the first would otherwise wait for all others, and a frame for each takes a lot of memory. */
  let near = $state(false);
  $effect(() => { if (soon) near = true; else if (expanded && !near) return whenNear(article, () => (near = true)); });
  // Once it is opened, and again if the text has come after it could not be loaded.
  $effect(() => {
    const arrived = local;
    if (expanded && near) untrack(() => { if (!body && (!failure || arrived)) void load(); });
  });
  const connected = $derived(reachable(app.sync.get(m.account_id)));
  /** The server did not answer. Once it does, the text comes without being asked for again. */
  const unanswered = $derived(failure?.kind === 'network' || failure?.kind === 'timeout');
  let before = untrack(() => connected);
  $effect(() => {
    const now = connected;
    untrack(() => { if (now && !before && unanswered) void load(); });
    before = now;
  });
  $effect(() => { if (body) return registerLinks(m.id, body.links); });
  // A key that has come, or was judged anew, may open what was closed and tell whose signature it is.
  $effect(() => app.on((e) => { if (e.type === 'keys_changed' && body?.security.scheme) void load(body.images_loaded, true); }));

  const security = $derived(body?.security ?? m.security);
  const elsewhen = $derived(signedElsewhen(security, m.date));
  const marks = $derived(badges(security, authors(m).map((a) => a.email)));
  const warning = $derived(m.outgoing ? null : caution(m.warnings, m.from));
  const ago = $derived(relative(m.date));
  const attachments = $derived((body?.attachments ?? m.attachments).filter((a) => !a.inline));
  /** The text of a message was read once. What has been answered since then stands in the message itself. */
  const invite = $derived(body?.invite && m.invite ? { ...body.invite, my_response: m.invite.my_response, attendees: m.invite.attendees, in_calendar: m.invite.in_calendar } : (body?.invite ?? m.invite));
  const from = $derived(authors(m));
  const names = $derived(listed(from.map(called)));
  /** The subject, where it is another one than that of the conversation. */
  const about = $derived(visible(body?.subject ?? m.subject));
  const recipients = $derived.by(() => {
    const all = [...m.to, ...m.cc, ...m.bcc];
    const open = all.length - m.bcc.length;
    // Only the sender knows them, and should not take them for people whom everybody has seen.
    const shown = all.slice(0, 4).map((a) => (isMe(a.email) ? t('message.meAsRecipient') : briefly(a)));
    if (all.length === 0) return t('message.toNobodySaid');
    const names = [shown.slice(0, open).join(', '), shown.length > open && t('message.bccNames', { names: shown.slice(open).join(', ') })].filter(Boolean).join(', ');
    if (all.length > 4) return open ? t('message.toNamesAndMore', { names, count: all.length - 4 }) : t('message.namesAndMore', { names, count: all.length - 4 });
    return open ? t('message.toNames', { names }) : names;
  });
  const several = $derived(manyToAnswer(m));
  const target = $derived({ type: 'messages' as const, ids: [m.id] });
  const unsent = $derived(leaving(m));
  /** Where it is on its way, if there is anything to say about that. */
  const way = $derived(m.outbox && (unsent || trouble(m.outbox)) ? m.outbox : null);
  const checks = $derived(([['SPF', m.auth.spf], ['DKIM', m.auth.dkim], ['DMARC', m.auth.dmarc]] as const).filter(([, ok]) => ok !== null));

  const guard = async (what: string, work: () => Promise<unknown>): Promise<void> => {
    busy = what;
    try { await work(); } catch (e) { toasts.error(e); }
    busy = '';
  };
  const pictures = () => guard('images', () => load(true));
  const trust = () => guard('images', async () => { await rpc('senders.trust', { sender: m.from.email, allow_images: true }); await load(true); });
  const block = async (sender: Address, on: boolean) => {
    const { email } = sender;
    if (on && !(await dialogs.confirm({ title: t('message.blockName', { name: called(sender) }), text: t('message.futureMailFromEmailGoesTo', { email }), confirm: t('common.block'), danger: true }))) return;
    const set = (blocked: boolean) => rpc('senders.block', { sender: email, blocked });
    const said = (blocked: boolean) => (blocked ? t('message.emailIsBlocked', { email }) : t('message.emailIsNoLongerBlocked', { email }));
    await guard('block', () => offerUndo(set(on), said(on), () => set(!on), said(!on)));
  };
  const unsubscribe = async () => {
    const { id: message_id, unsubscribe: u } = m;
    const sender = called(m.from);
    if (!u) return;
    // Whoever sent the message chose the address and the text, so both are shown before anything is sent.
    const mail = !u.one_click && u.mailto ? readMailto(u.mailto) : null;
    const text = u.one_click ? t('message.aSingleRequestIsSentNo')
      : mail ? `${t('message.thisMessageIsSentFromYour', { to: mail.to, subject: mail.subject || t('message.noneInBrackets') })}${mail.body ? `\n\n${mail.body}` : ''}`
        : t('message.thePageOfTheSenderOpens');
    if (!(await dialogs.confirm({ title: t('message.unsubscribeFromSender', { sender }), text, confirm: mail ? t('action.send') : t('message.unsubscribe') }))) return;
    await guard('unsubscribe', async () => {
      const r = await rpc('messages.unsubscribe', { message_id });
      if (r.open_url) await openLink(r.open_url);
      else toasts.show(t('message.unsubscribedFromSender', { sender }));
    });
  };
  const receipt = () => guard('receipt', async () => { await rpc('messages.send_receipt', { message_id: m.id }); toasts.show(t('message.readReceiptSent')); });
  const save = () => guard('export', async () => { const { paths } = await rpc('messages.export', { message_id: m.id, path: null }); if (paths[0]) toasts.show(t('message.savedName', { name: paths[0].split(/[\\/]/).pop() ?? '' })); });

  async function menu(anchor: Element): Promise<void> {
    // Only here it matters, and it can have been decided anywhere. Without an answer they can be blocked once more.
    const decided = m.outgoing ? [] : await rpc('senders.list').catch(() => []);
    if (!anchor.isConnected) return;
    const items: MenuItem[] = unsent ? [{ label: t('common.print'), icon: 'print', run: onprint }, { label: t('message.showOriginal'), icon: 'code', run: onsource }] : [
      { label: t('action.reply'), icon: 'reply', keys: 'R', run: () => onreply(false) },
      ...(several ? [{ label: t('action.replyToAll'), icon: 'replyall' as const, keys: 'A', run: () => onreply(true) }] : []),
      { label: t('action.forward'), icon: 'forward', keys: 'F', run: () => onforward(false) },
      { label: t('message.forwardAsAttachment'), icon: 'attach', run: () => onforward(true) },
      ...(m.outgoing ? [{ label: t('message.editAsNew'), icon: 'edit' as const, run: () => void composers.start({ type: 'edit_as_new', message_id: m.id }) }] : []),
      'separator',
      m.unread ? { label: t('action.markAsRead'), icon: 'read', run: () => void act({ type: 'mark_read' }, target, { quiet: true }) } : { label: t('action.markAsUnread'), icon: 'unread', run: () => void act({ type: 'mark_unread' }, target, { quiet: true }) },
      ...(filed(m) ? [{ label: t('message.deleteThisMessage'), icon: 'trash' as const, run: () => void act({ type: 'trash' }, target) }] : []),
      ...(m.outgoing ? [] : [
        ...from.map((a) => { const is = isBlocked(decided, a.email); return { label: `${is ? t('message.unblock') : t('common.block')} ${called(a)}`, icon: 'block' as const, run: () => void block(a, !is) }; }),
        { label: t('action.filterMailLikeThis'), icon: 'filter' as const, run: () => { drafted.query = `from:${quote(m.from.email)}`; router.settings('filters'); } },
      ]),
      'separator',
      { label: t('common.print'), icon: 'print', run: onprint },
      { label: t('common.saveAsFile'), icon: 'download', run: () => void save() },
      { label: t('message.showOriginal'), icon: 'code', run: onsource },
    ];
    floating.openMenu(anchor, t('message.message'), items, 'end');
  }
  const add = async (a: Address): Promise<void> => {
    try {
      const added = await addPerson(a);
      toasts.show(added ? t('message.nameIsInYourContacts', { name: called(a) }) : t('message.nameIsInYourContactsAlready', { name: called(a) }));
    } catch (e) { toasts.error(e); }
  };
  function person(e: MouseEvent, a: Address): void {
    e.stopPropagation();
    floating.openMenu(e.currentTarget as Element, called(a), [
      { heading: a.email },
      { label: t('message.writeToThem'), icon: 'compose', run: () => composeRequests.open({ type: 'mailto', url: `mailto:${encodeURIComponent(a.email).replace('%40', '@')}` }) },
      { label: t('message.searchTheirMail'), icon: 'search', run: () => router.openView({ type: 'search', query: `from:${quote(a.email)}`, account_id: null }) },
      { label: t('message.copyAddress'), icon: 'copy', run: () => void navigator.clipboard.writeText(a.email).then(() => toasts.show(t('common.addressCopied')), (x) => toasts.error(x)) },
      ...(isMe(a.email) ? [] : [{ label: t('message.addToContacts'), icon: 'adduser' as const, run: () => void add(a) }]),
    ]);
  }
  /** Another button takes the place of the one that was pressed, and gets the keyboard. */
  function toggle(): void {
    ontoggle();
    void tick().then(() => article?.querySelector<HTMLElement>('.closed, .time')?.focus({ preventScroll: true }));
  }
</script>

{#snippet b(text: string)}<b>{text}</b>{/snippet}

<!-- If it takes two lines, the domain stays in one piece. -->
{#snippet whole(email: string)}{const at = $derived(email.lastIndexOf('@'))}{email.slice(0, at)}<wbr />{email.slice(at)}{/snippet}
{#snippet address(a: Address)}<bdi class="mail">{#if called(a) === visible(a.email)}{@render whole(called(a))}{:else}&lt;{@render whole(visible(a.email))}&gt;{/if}</bdi>{/snippet}
{#snippet people(label: string, list: Address[])}
  <!-- By place: nothing keeps a sender from writing the same address twice. -->
  {#if list.length}<dt>{label}</dt><dd>{#each list as a, i (i)}<div>{#if called(a) !== visible(a.email)}<bdi>{called(a)}</bdi>{' '}{/if}{#if a.email}{@render address(a)}{/if}</div>{/each}</dd>{/if}
{/snippet}

<article bind:this={article} {@attach keepPlace} class={{ expanded, unread: m.unread, current }} data-message={m.id} tabindex="-1" aria-label="{names}, {fullDate(m.date)}">
  {#if !expanded}
    <button type="button" class="closed" aria-expanded="false" onclick={toggle}>
      <Avatar name={m.from.name ?? ''} email={m.from.email} size={34} />
      <bdi class="who ellipsis">{m.outgoing ? t('message.meAsSender') : names}</bdi>
      <span class="snippet ellipsis" dir="auto">{m.snippet}</span>
      {#if way}<span class="mark warn">{trouble(way)?.title ?? (planned(way) ? t('mailbox.scheduled') : t('message.sending'))}</span>{/if}
      {#if attachments.length}<Icon name="attach" size={15} />{/if}
      <time class="num" title={fullDate(m.date)}>{rowDate(m.date)}</time>
    </button>
  {:else}
    <header>
      <button type="button" class="face" aria-label={t('message.aboutName', { name: called(m.from) })} onclick={(e) => person(e, m.from)}><Avatar name={m.from.name ?? ''} email={m.from.email} size={40} /></button>
      <!-- A click anywhere on the header folds the message. The button for it is the time on the right. -->
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <div class="from" onclick={(e) => { if (e.target === e.currentTarget || (e.target as Element).classList.contains('line')) ontoggle(); }}>
        <div class="line">
          <!-- Whoever stands here as well may be the one who really sent it. A name can be cut, but never an address: its end says where it is from. -->
          {#each from as a, i (i)}
            <span class="author selectable">{#if called(a) === visible(a.email)}<b class="mail">{@render whole(called(a))}</b>{:else}<b class="ellipsis" dir="auto" title={called(a)}>{called(a)}</b>{#if a.email}<span class="mail">&lt;{@render whole(visible(a.email))}&gt;</span>{/if}{/if}</span>
          {/each}
          {#if m.sender}<span class="mail"><T k="message.via" values={{ email: visible(m.sender.email) }} mail={whole} /></span>{/if}
          {#if m.unsubscribe}<button type="button" class="text" disabled={busy === 'unsubscribe'} onclick={unsubscribe}>{t('message.unsubscribe')}</button>{/if}
          {#each marks as b (b.text)}<span class={['mark', b.tone]} title={b.detail}><Icon name={b.icon} size={13} />{b.text}</span>{/each}
        </div>
        <button type="button" class="to" aria-expanded={details !== null} onclick={(e) => (details = details ? null : e.currentTarget)}><span class="ellipsis">{recipients}</span><Icon name="down" size={13} /></button>
      </div>
      <button type="button" class="time num" aria-expanded="true" title={fullDate(m.date)} onclick={toggle}><span class="long">{dateAndTime(m.date)}{#if ago}{' '}({ago}){/if}</span><span class="short">{rowDate(m.date)}</span></button>
      <div class="side">
        {#if !unsent}
          <IconButton small icon="star" label={m.starred ? t('action.removeStar') : t('action.addStar')} fill={m.starred} onclick={() => act({ type: m.starred ? 'unstar' : 'star' }, target, { quiet: true })} />
          <IconButton small icon={app.settings.default_reply_all && several ? 'replyall' : 'reply'} label={app.settings.default_reply_all && several ? t('action.replyToAll') : t('action.reply')} onclick={() => onreply(app.settings.default_reply_all && several)} />
        {/if}
        <IconButton small icon="more" label={t('common.more')} onclick={(e) => { if (e.detail < 2) void menu(e.currentTarget); }} />
      </div>
    </header>

    {#if details}
      <Popover anchor={details} onclose={() => (details = null)} label={t('common.details')}>
        <dl class="selectable">
          {@render people(t('message.from'), from)}{#if m.sender}{@render people(t('message.sentBy'), [m.sender])}{/if}{@render people(t('message.replyTo'), m.reply_to)}{@render people(t('message.to'), m.to)}{@render people(t('message.cc'), m.cc)}{@render people(t('message.bcc'), m.bcc)}
          {#if about && !about.endsWith(visible(title))}<dt>{t('common.subject')}</dt><dd dir="auto">{about}</dd>{/if}
          <dt>{t('message.date')}</dt><dd>{fullDate(m.date)}</dd>
          {#if security.signed_at !== null && security.signature !== 'none'}<dt>{t('message.signed')}</dt><dd>{fullDate(security.signed_at)}</dd>{/if}
          {#if m.auth.mailed_by}<dt>{t('message.sentFrom')}</dt><dd>{m.auth.mailed_by}</dd>{/if}
          {#if m.auth.signed_by}<dt>{t('message.confirmedBy')}</dt><dd>{m.auth.signed_by}</dd>{/if}
          {#if !m.outgoing}
            <dt>{t('message.checks')}</dt><dd class="checks">{#each checks as [label, ok] (label)}<span class={{ good: ok, bad: !ok }}><Icon name={ok ? 'check' : 'close'} size={13} />{label}</span>{:else}{t('message.yourMailServerDidNotSay')}{/each}</dd>
          {/if}
          {#each marks as b (b.text)}<dt>{b.text}</dt><dd>{b.detail}{#if b.icon !== 'lock' && security.fingerprint}<div class="print">{security.fingerprint}</div>{/if}</dd>{/each}
        </dl>
      </Popover>
    {/if}

    <div class="content">
      {#if way}<OutboxNotice item={way} message={m.id} />{/if}
      {#if warning}
        <Notice icon="warning" tone={warning.tone}><T k="message.text" values={{ title: warning.title, text: warning.text }} {b} />
          {#snippet actions()}{#if warning.tone === 'danger'}<button type="button" onclick={() => act({ type: 'junk' }, target)}>{t('action.reportSpam')}</button>{/if}{/snippet}
        </Notice>
      {/if}
      {#if security.encrypted && !security.decrypted && body}
        <Notice icon="lock" tone="warn"><T k="message.thisMessageCannotBeDecrypted" values={{ why: security.problem ? engine(security.problem) : t('message.theKeyForItIsNot') }} {b} />
          {#snippet actions()}<button type="button" onclick={() => router.settings('security')}>{t('message.manageKeys')}</button>{/snippet}
        </Notice>
      {/if}
      {#if elsewhen !== null}
        <Notice icon="shield" tone="warn"><T k="message.theSignatureIsFromThatIs" values={{ date: fullDate(elsewhen) }} {b} /></Notice>
      {/if}
      {#if m.receipt_to !== null}
        <Notice icon="read">{#if sameAddress(m.receipt_to, m.from.email)}{t('message.nameWouldLikeToKnowThat', { name: called(m.from) })}{:else}{t('message.thisMessageAsksYouToTell', { name: visible(m.receipt_to) })}{/if}
          {#snippet actions()}<button type="button" disabled={busy === 'receipt'} onclick={receipt}>{t('message.sendReceipt')}</button>{/snippet}
        </Notice>
      {/if}
      {#if body && (body.blocked_images > 0 || body.blocked_trackers > 0 || missing > 0)}
        <Notice icon="fileimage">
          {#if body.blocked_images > 0 && security.encrypted}{t('message.picturesFromTheWebAreNever')}
          {:else if body.blocked_images > 0}{t('message.picturesFromTheWebAreNot')}
          {:else if missing > 0}{t('message.countPicturesCouldNotBeLoaded', { count: missing })}
          {:else}{t('message.countTrackersWereRemoved', { count: body.blocked_trackers })}{/if}
          {#snippet actions()}{#if body && body.blocked_images > 0 && !security.encrypted}<button type="button" disabled={busy === 'images'} onclick={pictures}>{t('message.showPictures')}</button><button type="button" disabled={busy === 'images'} onclick={trust}>{t('message.alwaysFromThisSender')}</button>
            {:else if missing > 0}<button type="button" disabled={busy === 'images'} onclick={() => guard('images', async () => frame?.again())}>{t('common.tryAgain')}</button>{/if}{/snippet}
        </Notice>
      {/if}
      {#if invite}<InviteCard message_id={m.id} {invite} {from} later={later && { cancelled: later.invite?.method.toUpperCase() === 'CANCEL', show: () => onshow(later) }} />{/if}

      {#if body}
        <BodyFrame bind:this={frame} html={body.html} plain={body.plain} title={t('message.messageFromNames', { names })} onmissing={(n) => (missing = n)} />
        {#if body.truncated}<Notice icon="info">{t('message.thisMessageIsVeryLongIts2')}{#snippet actions()}<button type="button" onclick={onsource}>{t('message.showAllOfIt')}</button>{/snippet}</Notice>{/if}
      {:else if failure}
        <Notice icon={unanswered ? 'offline' : 'warning'} tone="warn">
          {#if unanswered && !connected}<T k="message.theTextIsNotOnThis" {b} />{:else}<T k="message.theTextCouldNotBeLoaded" values={{ why: engine(failure.message) }} {b} />{/if}
          {#snippet actions()}<button type="button" onclick={() => load()}>{t('common.tryAgain')}</button>{/snippet}
        </Notice>
      {:else}
        <div class="waiting" role="status"><span class="visually-hidden">{t('message.loadingTheMessage')}</span><i style="width:72%"></i><i style="width:88%"></i><i style="width:54%"></i></div>
      {/if}
      {#if attachments.length}<AttachmentList message_id={m.id} items={attachments} />{/if}
    </div>
  {/if}
</article>

<style>
  article { position: relative; border-bottom: 1px solid var(--line); }
  article:focus { outline: none; }
  .current::before { content: ''; position: absolute; inset-inline-start: -24px; top: 0; bottom: 0; width: 3px; background: var(--accent); }
  .closed { display: flex; align-items: center; gap: 12px; width: 100%; height: 54px; padding-block: 0; padding-inline: 3px 4px; text-align: start; }
  .closed:hover { background: var(--hover); }
  .closed:focus-visible, .face:focus-visible { outline-offset: -2px; }
  .who { flex: 0 0 150px; font-weight: 550; }
  .unread .who { font-weight: 700; }
  .snippet { flex: 1; min-width: 0; text-align: left; color: var(--text-3); }
  time, .time { font-size: 12.5px; color: var(--text-3); white-space: nowrap; }
  .closed > :global(svg) { flex: none; color: var(--text-3); }

  header { display: flex; align-items: flex-start; gap: 0 2px; padding: 14px 0 12px; }
  .face { flex: none; margin-inline-end: 12px; border-radius: 50%; }
  .from { flex: 1; min-width: 0; padding-top: 1px; }
  .line { display: flex; align-items: center; flex-wrap: wrap; gap: 1px 8px; min-width: 0; }
  .author { display: flex; align-items: baseline; flex-wrap: wrap; gap: 0 8px; min-width: 0; max-width: 100%; }
  .author > * { max-width: 100%; }
  b { font-weight: 650; text-align: left; }
  .mail { min-width: 0; overflow-wrap: anywhere; }
  span.mail { font-size: 12.5px; color: var(--text-3); }
  .text { font-size: 12.5px; color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
  .to { display: flex; align-items: center; gap: 3px; max-width: 100%; margin-inline-start: -4px; padding: 0 4px; border-radius: 4px; font-size: 12.5px; color: var(--text-3); }
  .to:hover, .time:hover { background: var(--hover); }
  .time { flex: none; height: 30px; margin-top: -2px; padding: 0 6px; border-radius: var(--r-1); }
  .short { display: none; }
  .side { display: flex; align-items: center; flex: none; margin-block: -2px 0; margin-inline: 0 -4px; }
  .side :global(button:has(svg[fill='currentColor'])) { color: var(--star-fill); }
  .mark { display: inline-flex; align-items: center; gap: 4px; height: 19px; padding: 0 7px; border-radius: var(--r-1); font-size: 11.5px; font-weight: 600; white-space: nowrap; background: var(--sunken); color: var(--text-2); }
  .good.mark { background: var(--ok-soft); color: var(--ok); }
  .warn.mark { background: var(--warn-soft); color: var(--warn); }
  .danger.mark { background: var(--danger-soft); color: var(--danger); }

  .content { padding-block: 2px 22px; padding-inline: 54px 0; }
  .waiting { display: grid; gap: 11px; padding: 6px 0 16px; }
  .waiting i { height: 10px; border-radius: 4px; background: var(--sunken); }

  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 5px 14px; margin: 0; padding: 8px 10px; max-width: 400px; font-size: 12.5px; }
  dt { text-align: end; color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .checks { display: flex; flex-wrap: wrap; gap: 0 12px; }
  .checks span { display: inline-flex; align-items: center; gap: 3px; }
  .good { color: var(--ok); }
  .bad { color: var(--danger); }
  .print { margin-top: 3px; font: 11px/1.5 var(--mono); color: var(--text-3); }

  /* Two lines also where it is folded, and the short date below the buttons. */
  @container conversation (max-width: 600px) {
    .current::before { inset-inline-start: -14px; }
    .closed { display: grid; grid-template: auto auto / auto minmax(0, 1fr) auto auto; gap: 0 10px; height: 60px; align-content: center; }
    .closed > :global(.avatar) { grid-row: 1 / 3; }
    .closed > :global(svg) { grid-area: 1 / 3; }
    .closed > .mark { grid-area: 2 / 3 / 3 / 5; }
    .closed > time { grid-area: 1 / 4; }
    .closed > .snippet { grid-area: 2 / 2; }
    header { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 0 10px; }
    .face { grid-row: 1 / 3; margin: 0; }
    .from { display: contents; }
    /* Only the first name has to leave room for the buttons. */
    .line { grid-area: 1 / 2 / 2 / 4; }
    .author, .author > span.mail { flex: 0 0 100%; }
    .author:first-child > b { max-width: calc(100% - 100px); }
    .to { grid-area: 2 / 2; justify-self: start; min-height: 24px; }
    .side { grid-area: 1 / 3; align-self: start; }
    .time { grid-area: 2 / 3; justify-self: end; height: 24px; margin: 0; padding-inline: 4px; }
    .long { display: none; }
    .short { display: inline; }
    .content { padding-inline-start: 0; }
  }
  :global([dir='rtl']) :is(b, .snippet) { text-align: right; }
</style>
