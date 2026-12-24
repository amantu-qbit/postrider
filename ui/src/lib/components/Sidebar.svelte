<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Account, Action, Mailbox, MailboxKind, Target, View } from '$lib/ipc/client';
  import { act, everythingIn } from '$lib/state/actions.svelte';
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { createMailbox, leaving, mailboxMenu } from '$lib/state/mailboxes';
  import { places, tree, type Branch, type Place } from '$lib/state/nav';
  import { prefs } from '$lib/state/prefs.svelte';
  import { router, sameView, viewPath } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { once } from '$lib/util/events';
  import Icon from './Icon.svelte';
  import NavItem from './NavItem.svelte';

  /** `narrow`: icons only. `ongo`: something was opened, e.g. to close the drawer on small windows. */
  let { narrow, ongo = () => {} }: { narrow: boolean; ongo?: () => void } = $props();

  const main = $derived(places(null));
  const more = $derived(prefs.value.more);
  const isCurrent = (v: View) => router.view !== null && sameView(v.type === 'role' ? { ...v, category: null } : v, router.view.type === 'role' ? { ...router.view, category: null } : router.view);
  const show = (p: Place) => !p.minor || more || isCurrent(p.view);
  const go = (v: View) => { router.openView(v); ongo(); };
  const href = (v: View) => `#${viewPath(v)}`;

  function dropAction(p: Place): Action | null {
    switch (p.role) {
      case 'inbox': return { type: 'move_to_inbox' };
      case 'archive': return { type: 'archive' };
      case 'trash': return { type: 'trash' };
      case 'junk': return { type: 'junk' };
      case 'important': return { type: 'important' };
      default: return p.key === 'starred' ? { type: 'star' } : null;
    }
  }
  const drop = (action: Action | null) => action ? (mail: Target) => void act(action, mail) : undefined;
  /** As in many web mailers, mail that is dragged to a label leaves the inbox. The list of labels puts one on and leaves the mail where it is. */
  const dropOn = (b: Mailbox) => b.selectable ? drop({ type: 'move', mailbox_id: b.id }) : undefined;

  function placeMenu(p: Place, e: MouseEvent): void {
    const v = p.view;
    if (v.type !== 'role') return;
    const boxes = app.mailboxes.filter((m) => m.role === v.role && (v.account_id === null || m.account_id === v.account_id));
    const at = { x: e.clientX, y: e.clientY };
    if (boxes.length === 1) floating.openMenu(at, p.label, mailboxMenu(boxes[0]!, at));
    else floating.openMenu(at, p.label, [{ label: t('action.markAllAsRead'), icon: 'read', run: () => void act({ type: 'mark_read' }, everythingIn(v)) }]);
  }
  function boxMenu(b: Mailbox, e: MouseEvent): void {
    const at = { x: e.clientX, y: e.clientY };
    floating.openMenu(at, b.name, mailboxMenu(b, at));
  }
  /** What an account can have. Where a message can be in several mailboxes, each of them is a label. */
  const kinds = (a: Account): MailboxKind[] => [
    ...(a.caps.multi_mailbox || a.caps.keywords ? ['label' as const] : []),
    ...(a.caps.create_mailboxes && !a.caps.multi_mailbox ? ['folder' as const] : []),
  ];
  const fresh = (a: Account): string => (kinds(a).length > 1 ? t('nav.newLabelOrFolder') : kinds(a)[0] === 'label' ? t('nav.newLabel') : t('nav.newFolder'));
  function addMenu(a: Account, e: MouseEvent): void {
    const [first, ...more] = kinds(a);
    if (!first) return void toasts.show(t('nav.theServerOfThisAccountDoes'));
    if (!more.length) return void createMailbox(a.id, first);
    floating.openMenu(e.currentTarget as Element, t('labels.new'), kinds(a).map((kind) => ({ label: kind === 'label' ? t('nav.newLabel') : t('nav.newFolder'), icon: kind, run: () => void createMailbox(a.id, kind) })));
  }
</script>

{#snippet place(p: Place, color: string | null = null)}
  <NavItem label={p.label} icon={p.icon} {color} fill={false} href={href(p.view)} current={isCurrent(p.view)} count={p.count} strong={p.strong} {narrow}
    onopen={() => go(p.view)} onmenu={(e) => placeMenu(p, e)} ondropmail={drop(dropAction(p))} account={'account_id' in p.view ? p.view.account_id : null} />
{/snippet}

{#snippet branch(b: Branch, depth: number)}
  {const key = $derived(`box:${b.box.id}`)}
  {const folded = $derived(prefs.isFolded(key))}
  <NavItem label={leaving.has(b.box.id) ? t('nav.deletingName', { name: b.box.name }) : b.box.name} icon={b.box.kind === 'label' ? 'label' : 'folder'} color={b.box.color} href={href({ type: 'mailbox', mailbox_id: b.box.id })}
    current={isCurrent({ type: 'mailbox', mailbox_id: b.box.id })} count={b.box.unread} strong {narrow} depth={depth + b.depth}
    folded={b.children.length ? folded : undefined} onfold={() => prefs.fold(key)}
    onopen={() => { if (b.box.selectable) go({ type: 'mailbox', mailbox_id: b.box.id }); else prefs.fold(key); }} onmenu={(e) => boxMenu(b.box, e)} ondropmail={dropOn(b.box)} account={b.box.account_id} />
  {#if !folded}{#each b.children as c (c.box.id)}{@render branch(c, depth)}{/each}{/if}
{/snippet}

{#snippet branches(a: Account, depth: number)}
  {#each tree(a.id, 'label') as b (b.box.id)}{@render branch(b, depth)}{/each}
  {#each tree(a.id, 'folder') as b (b.box.id)}{@render branch(b, depth)}{/each}
{/snippet}

<nav aria-label={t('nav.mailboxes')} class={{ narrow }}>
  <button type="button" class="compose" title={narrow ? t('nav.composeC') : 'C'} onclick={once(() => { composeRequests.open({ type: 'blank', account_id: null }); ongo(); })}>
    <Icon name="compose" size={20} />{#if narrow}<span class="visually-hidden">{t('action.compose')}</span>{:else}{t('action.compose')}{/if}
  </button>

  <div class="scroll places">
    {#each main.filter(show) as p (p.key)}{@render place(p)}{/each}
    {#if !narrow}
      <button type="button" class="more" aria-expanded={more} onclick={() => prefs.set({ more: !more })}><Icon name={more ? 'up' : 'down'} size={18} />{more ? t('nav.less') : t('common.more')}</button>
    {/if}

    {#if app.multi}
      {#each app.active as a (a.id)}
        {const key = $derived(`account:${a.id}`)}
        {const folded = $derived(prefs.isFolded(key))}
        {#if narrow}
          <hr />
          {@render place({ ...places(a.id)[0]!, label: `${a.name}: Inbox` }, a.color)}
        {:else}
          <div class="heading">
            <button type="button" class="name" aria-expanded={!folded} onclick={() => prefs.fold(key)} title={a.email}>
              <span class="color" style="background:{a.color}"></span><span class="ellipsis">{a.name}</span><Icon name={folded ? 'right' : 'down'} size={14} />
            </button>
            <button type="button" class="add" aria-label={t('nav.whatInAccount', { what: fresh(a), account: a.name })} title={fresh(a)} onclick={(e) => addMenu(a, e)}><Icon name="plus" size={16} /></button>
          </div>
          {#if !folded}
            {#each places(a.id).filter((p) => ['inbox', 'drafts', 'sent'].includes(p.key) || (more && ['archive', 'junk', 'trash'].includes(p.key)) || isCurrent(p.view)) as p (p.key)}{@render place(p)}{/each}
            {@render branches(a, 0)}
          {/if}
        {/if}
      {/each}
    {:else if app.active[0] && !narrow}
      {const a = $derived(app.active[0])}
      <div class="heading">
        <span class="name">{a.caps.multi_mailbox ? t('action.labels') : t('nav.labelsAndFolders')}</span>
        <button type="button" class="add" aria-label={fresh(a)} title={fresh(a)} onclick={(e) => addMenu(a, e)}><Icon name="plus" size={16} /></button>
      </div>
      {@render branches(a, 0)}
    {/if}
  </div>
</nav>

<style>
  nav { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .compose {
    display: inline-flex; align-items: center; gap: 12px; align-self: flex-start; flex: none; height: 48px; margin-block: 8px 14px; margin-inline: 12px 0; padding-block: 0; padding-inline: 16px 22px;
    border-radius: 16px; background: var(--accent); color: var(--on-accent); font-weight: 620; font-size: 14.5px; box-shadow: var(--shadow-1);
    transition: background-color 0.12s var(--ease), box-shadow 0.12s var(--ease);
  }
  .compose:hover { background: var(--accent-hover); box-shadow: var(--shadow-2); }
  .narrow .compose { align-self: center; width: 48px; margin-inline: 0; padding: 0; justify-content: center; }
  .places { flex: 1; min-height: 0; padding-bottom: 12px; scrollbar-gutter: stable; }
  .narrow .places { scrollbar-width: none; }
  .more { display: flex; align-items: center; gap: 14px; width: 100%; height: 32px; padding: 0 24px; border-radius: 0; border-start-end-radius: 16px; border-end-end-radius: 16px; color: var(--text-3); }
  .more:hover { background: var(--hover); color: var(--text); }
  .heading { display: flex; align-items: center; height: 36px; margin-top: 12px; padding-inline-end: 8px; }
  .name { flex: 1; min-width: 0; display: flex; align-items: center; gap: 8px; height: 28px; padding-block: 0; padding-inline: 24px 8px; font-size: 12.5px; font-weight: 650; color: var(--text-2); text-align: start; border-radius: 0; border-start-end-radius: 14px; border-end-end-radius: 14px; }
  .color { width: 9px; height: 9px; margin-inline-end: 2px; border-radius: 3px; flex: none; }
  button.name:hover { color: var(--text); background: var(--hover); }
  .add { display: grid; place-items: center; width: 28px; height: 28px; border-radius: 8px; color: var(--text-3); }
  .add:hover { background: var(--hover); color: var(--text); }
  hr { height: 1px; margin: 8px 18px; border: 0; background: var(--line-2); }
</style>
