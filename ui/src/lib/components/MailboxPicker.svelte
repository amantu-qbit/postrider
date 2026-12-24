<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Moving to a folder or a tab of the inbox, and putting labels on. The two differ in what a click does.
  import type { Category, Mailbox, Target } from '$lib/ipc/client';
  import { act, labelsOf, placesOf, threadsOf } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { conversation } from '$lib/state/conversation.svelte';
  import { list } from '$lib/state/list.svelte';
  import { createMailbox } from '$lib/state/mailboxes';
  import { categories, nameOf, pathOf, roleIcons } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import { composing } from '$lib/util/events';
  import Icon from './Icon.svelte';

  let { kind, target, onclose }: { kind: 'move' | 'label'; target: Target; onclose: () => void } = $props();

  let filter = $state('');
  let at = $state(0);
  const typed = $derived(filter.trim().toLowerCase());

  /** The label or folder that is open. */
  const viewed = $derived(router.view?.type === 'mailbox' ? router.view.mailbox_id : null);
  /** What the affected conversations look like now, as far as they are known. */
  const affected = $derived.by(() => {
    if (target.type === 'messages') return [];
    const named = threadsOf(target);
    const ids = named && new Set(named);
    const v = router.view;
    // Everything in a list is in the place whose list it is, so the rows do not say so.
    const place = new Map(app.accounts.map((a) => [a.id, viewed ?? (v?.type === 'role' ? app.role(v.role, a.id)?.id : undefined)]));
    const rows = (ids ? list.known(ids) : [...list.loadedRows()]).map((r) => {
      const box = place.get(r.account_id);
      return { account: r.account_id, category: r.category, labels: box === undefined ? r.label_ids : [...r.label_ids, box] };
    });
    const open = conversation.detail;
    return rows.length === 0 && open && ids?.has(open.id) ? [{ account: open.account_id, category: open.category, labels: open.label_ids }] : rows;
  });
  const accounts = $derived([...new Set(affected.map((a) => a.account))]);
  const account = $derived(accounts.length === 1 ? accounts[0]! : null);
  const options = $derived.by(() => {
    if (account === null) return [];
    const multi = app.accountById.get(account)?.caps.multi_mailbox ?? false;
    /** That mail is archived is nothing a list mentions. It is, if it is in none of the places that it could be archived from. */
    const archivable = (id: number) => {
      const box = app.mailboxById.get(id);
      return box !== undefined && box.role !== 'archive' && ((!multi && box.kind === 'folder') || ['inbox', 'trash', 'junk'].includes(box.role ?? ''));
    };
    // Mail cannot be moved to where all of it is. To a label it has it can, because that takes it out of the inbox.
    const here = (m: Mailbox) => m.role === 'archive' ? !affected.some((a) => a.labels.some(archivable)) : m.id === viewed || ((!multi || m.role !== null) && affected.every((a) => a.labels.includes(m.id)));
    const all = kind === 'label' ? labelsOf(account, typed !== '') : placesOf(account, typed !== '').filter((m) => !here(m));
    // Your own first. Who knows what the server calls it finds it as well.
    return all.filter((m) => [m.role ? nameOf(m) : pathOf(m), m.name].some((n) => n.toLowerCase().includes(typed)))
      .sort((a, b) => Number(!!a.role) - Number(!!b.role) || pathOf(a).localeCompare(pathOf(b)));
  });
  /** The tabs of the inbox are for what is in there, of whatever account. */
  const sortable = $derived.by(() => {
    const inboxes = new Set(app.mailboxes.filter((m) => m.role === 'inbox').map((m) => m.id));
    return kind === 'move' && app.settings.category_tabs && affected.length > 0 && affected.every((a) => a.labels.some((id) => inboxes.has(id)));
  });
  const tabs = $derived(sortable ? categories.filter((c) => c.label.toLowerCase().includes(typed) && !affected.every((a) => a.category === c.id)) : []);
  // Ticks the user made in here, until the list catches up.
  let local = $state.raw(new Map<number, boolean>());
  const ticked = (id: number): 'all' | 'some' | 'none' => {
    const own = local.get(id);
    if (own !== undefined) return own ? 'all' : 'none';
    const n = affected.filter((a) => a.labels.includes(id)).length;
    return n === 0 ? 'none' : n === affected.length ? 'all' : 'some';
  };
  /** What has the typed name and is not offered. A second one with that name would only be confusing. */
  const other = $derived(typed === '' ? undefined : app.mailboxes.find((m) => m.account_id === account && nameOf(m).toLowerCase() === typed
    && (m.parent_id === null || app.mailboxById.get(m.parent_id)?.role === 'inbox') && !options.includes(m)));
  const canCreate = $derived(account !== null && typed !== '' && !other && !options.some((o) => nameOf(o).toLowerCase() === typed));
  const why = (m: Mailbox): string => kind === 'move' && placesOf(m.account_id, true).includes(m) ? t('labels.alreadyInName', { name: nameOf(m) }) : t('labels.nameCannotBeChosenHere', { name: nameOf(m) });

  function choose(id: number): void {
    if (kind === 'move') {
      onclose();
      void act({ type: 'move', mailbox_id: id }, target);
    } else {
      const on = ticked(id) !== 'all';
      local = new Map(local).set(id, on);
      // Without the label that is open they leave the list, so nothing is left to choose for them here.
      const gone = !on && id === viewed;
      if (gone) onclose();
      void act({ type: on ? 'add_label' : 'remove_label', mailbox_id: id }, target, { quiet: !gone });
    }
  }
  function sort(category: Category): void {
    onclose();
    void act({ type: 'set_category', category, always: false }, target);
  }
  async function create(): Promise<void> {
    if (account === null) return;
    const name = filter;
    onclose();
    // What can be in several places at once is in none of them as in a folder, and the sidebar calls them all labels.
    const made = await createMailbox(account, kind === 'label' || app.accountById.get(account)?.caps.multi_mailbox ? 'label' : 'folder', undefined, name);
    if (made) void act({ type: kind === 'label' ? 'add_label' : 'move', mailbox_id: made.id }, target);
  }
  function onkeydown(e: KeyboardEvent): void {
    if (composing(e)) return;
    const n = options.length + tabs.length + (canCreate ? 1 : 0);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') at = n ? (at + (e.key === 'ArrowDown' ? 1 : -1) + n) % n : 0;
    else if (e.key === 'Enter') {
      const [o, tab] = [options[at], tabs[at - options.length]];
      if (o) choose(o.id);
      else if (tab) sort(tab.id);
      else if (canCreate) void create();
    }
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

{#if account === null}
  <p>{affected.length === 0 ? t('labels.theseConversationsAreNotLoadedYet') : kind === 'move'
    ? t('labels.theSelectionIsFromCountAccounts', { count: accounts.length })
    : t('labels.theSelectionIsFromCountAccounts2', { count: accounts.length })}</p>
{/if}
{#if account !== null || sortable}
  <div class="find">
    <Icon name="search" size={16} />
    <input bind:value={filter} data-autofocus placeholder={kind === 'move' ? t('action.moveTo') : t('labels.labelAs')} aria-label={kind === 'move' ? t('labels.findAFolder') : t('labels.findALabel')} autocomplete="off" spellcheck="false" oninput={() => (at = 0)} {onkeydown} />
  </div>
  <div class="options scroll" role="listbox" aria-label={kind === 'move' ? t('labels.folders') : t('action.labels')} aria-multiselectable={kind === 'label'}>
    {#each options as o, i (o.id)}
      {const s = $derived(ticked(o.id))}
      <button type="button" role="option" aria-selected={kind === 'label' ? s === 'all' : i === at} aria-checked={kind === 'move' ? undefined : s === 'some' ? 'mixed' : s === 'all'} class={{ at: i === at }} tabindex="-1" onpointermove={() => (at = i)} onclick={() => choose(o.id)}>
        {#if kind === 'label'}<span class={['tick', s]}>{#if s === 'all'}<Icon name="check" size={13} />{:else if s === 'some'}<Icon name="minus" size={13} />{/if}</span>
        {:else}<span style="color:{o.color ?? 'var(--text-3)'}"><Icon name={o.role ? roleIcons[o.role] : o.kind} size={17} /></span>{/if}
        <span class="name ellipsis">{nameOf(o)}{#if !o.role && o.parent_id !== null}{' '}<small>{t('labels.inName', { name: pathOf(o).split(' / ').slice(0, -1).join(' / ') })}</small>{/if}{#if o.hidden}{' '}<small>{t('labels.notInTheSidebar')}</small>{/if}</span>
        {#if kind === 'label'}<span class="dot" style="background:{o.color ?? 'var(--text-3)'}"></span>{/if}
      </button>
    {/each}
    {#each tabs as c, i (c.id)}
      {const n = $derived(options.length + i)}
      <button type="button" role="option" aria-selected={n === at} class={{ at: n === at }} tabindex="-1" onpointermove={() => (at = n)} onclick={() => sort(c.id)}>
        <span style="color:var(--text-3)"><Icon name={c.icon} size={17} /></span>
        <span class="name ellipsis">{c.label} <small>{t('labels.tabOfTheInbox')}</small></span>
      </button>
    {/each}
    {#if account !== null && options.length + tabs.length === 0 && !canCreate}
      <p>{other ? why(other) : kind === 'label' ? t('labels.noLabelsYetTypeAName') : t('labels.noFoldersYetTypeAName')}</p>
    {/if}
    {#if canCreate}
      {const n = $derived(options.length + tabs.length)}
      <button type="button" class={['new', { at: at === n }]} tabindex="-1" onpointermove={() => (at = n)} onclick={create}><Icon name="plus" size={17} /><span class="name ellipsis">{t('labels.createFilter', { filter: filter.trim() })}</span></button>
    {/if}
  </div>
{/if}

<style>
  p { max-width: 280px; padding: 10px 12px; color: var(--text-2); }
  .find { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; padding: 0 10px; border-bottom: 1px solid var(--line); color: var(--text-3); }
  input { flex: 1; min-width: 0; height: 38px; border: 0; background: none; color: var(--text); }
  input:focus-visible { outline: none; }
  .options { width: 280px; max-height: 320px; }
  button { display: flex; align-items: center; gap: 12px; width: 100%; height: 34px; padding: 0 12px; border-radius: var(--r-1); text-align: start; }
  .at { background: var(--hover); }
  .name { flex: 1; }
  small { font-size: 12px; color: var(--text-3); }
  .dot { width: 9px; height: 9px; border-radius: 3px; }
  .tick { display: grid; place-items: center; width: 17px; height: 17px; border: 1.75px solid var(--text-3); border-radius: 4px; }
  .all, .some { background: var(--fill); border-color: var(--fill); color: var(--on-fill); }
  .new { color: var(--accent); }
</style>
