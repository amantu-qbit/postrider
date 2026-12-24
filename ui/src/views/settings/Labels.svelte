<script lang="ts">
  // The labels and folders of every account as trees, and which folder serves as Sent, Trash and so on.
  import SearchField from '$lib/components/form/SearchField.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Switch from '$lib/components/form/Switch.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import type { MenuItem } from '$lib/components/Menu.svelte';
  import { rpc, type Account, type Mailbox, type MailboxKind, type MailboxRole } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { exporting } from '$lib/state/export.svelte';
  import { importing } from '$lib/state/import.svelte';
  import { change, createMailbox, editMailbox, empty, isEmpty, leaving, nests, remove } from '$lib/state/mailboxes';
  import { nameOf, pathOf, roleIcons, roleNames, serverPath, tree, type Branch } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { count } from '$lib/util/format';
  import ExportMail from './ExportMail.svelte';
  import ImportMail from './ImportMail.svelte';

  let find = $state('');
  const id = $props.id();

  const user = $derived(app.mailboxes.filter((m) => !m.role));
  const wanted = $derived(find.trim().toLowerCase());
  const flat = (branches: Branch[]): Branch[] => branches.flatMap((b) => [b, ...flat(b.children)]);
  const rows = (a: Account, kind: MailboxKind) => flat(tree(a.id, kind, true)).filter((b) => !wanted || pathOf(b.box).toLowerCase().includes(wanted));
  const word = { label: 'label', folder: 'folder' } as const;
  /** Labels need a server that can keep them. Drop boxes and Exchange have folders only. */
  const canLabel = (a: Account) => a.caps.multi_mailbox || a.caps.keywords;

  /** Shows the change at once and takes it back if it does not work. */
  async function set(box: Mailbox, what: { hidden?: boolean; synced?: boolean; role?: MailboxRole }): Promise<void> {
    app.mailboxes = app.mailboxes.map((m) => {
      if (m.id === box.id) return { ...m, ...what };
      // There is one place for each purpose.
      return what.role && m.role === what.role && m.account_id === box.account_id ? { ...m, role: null } : m;
    });
    try {
      await change(box, what);
    } catch (e) {
      toasts.error(e);
      app.mailboxes = await rpc('mailboxes.list', {}).catch(() => app.mailboxes);
    }
  }
  function appoint(role: MailboxRole, mailbox_id: number): void {
    const box = app.mailboxById.get(mailbox_id);
    if (box) void set(box, { role });
  }

  const fileItems = (a: Account, box: Mailbox): MenuItem[] => {
    const [out, busy] = [exporting.running !== null, importing.running !== null];
    return [
      { label: 'Export', hint: out ? 'Another export is running' : 'As an mbox file, not encrypted', icon: 'download', disabled: out, run: () => void exporting.start(a, box) },
      ...(importing.takes(a, box) ? [{ label: 'Import mail', hint: busy ? 'Another import is running' : 'From mbox and .eml files', icon: 'upload' as const, disabled: busy, run: () => void importing.into(box) }] : []),
    ];
  };

  function more(a: Account, box: Mailbox, anchor: Element): void {
    // What is on its way out can still be looked at.
    const gone = leaving.has(box.id);
    const no = gone ? 'It is being deleted' : !box.can_delete ? 'The server does not allow it' : undefined;
    floating.openMenu(anchor, `More for ${box.name}`, [
      ...(gone ? [] : [{ label: 'Edit', icon: 'edit' as const, run: () => void editMailbox(box) }]),
      ...(box.selectable ? [{ label: 'Show its mail', icon: 'inbox' as const, run: () => router.openView({ type: 'mailbox', mailbox_id: box.id }) }] : []),
      ...(a.caps.create_mailboxes && nests(a.caps, box.kind) && !gone ? [{ label: `New ${word[box.kind]} inside`, icon: 'plus' as const, run: () => void createMailbox(a.id, box.kind, box) }] : []),
      ...(box.selectable && !gone ? fileItems(a, box) : []),
      'separator',
      { label: 'Delete', icon: 'trash', danger: true, disabled: no !== undefined, hint: no, run: () => void remove(box) },
    ], 'end');
  }
  function morePlace(a: Account, box: Mailbox, anchor: Element): void {
    floating.openMenu(anchor, `More for ${nameOf(box)}`, [
      { label: 'Show its mail', icon: 'inbox', run: () => router.openView({ type: 'mailbox', mailbox_id: box.id }) },
      ...fileItems(a, box),
      ...(box.role === 'trash' || box.role === 'junk' ? ['separator' as const, { label: 'Empty', icon: 'trash' as const, danger: true, disabled: isEmpty(box), hint: isEmpty(box) ? 'It is empty' : undefined, run: () => void empty(box) }] : []),
    ], 'end');
  }

  const places = ['sent', 'drafts', 'archive', 'junk', 'trash'] as const satisfies MailboxRole[];
  const candidates = (a: Account, role: MailboxRole) => app.mailboxes.filter((m) => m.account_id === a.id && m.kind === 'folder' && m.selectable && (!m.role || m.role === role));
</script>

{#snippet number(box: Mailbox)}
  {#if box.selectable && box.synced}{count(box.total)}
  {:else}{const why = $derived(box.selectable ? 'Not counted, because it is not kept on this device' : 'This folder holds only other folders')}<span title={why}><span aria-hidden="true">–</span><span class="visually-hidden">{why}</span></span>{/if}
{/snippet}

{#snippet group(a: Account, kind: MailboxKind, title: string)}
  {const list = $derived(rows(a, kind))}
  {const offline = $derived(kind === 'folder' || a.caps.multi_mailbox)}
  <div class="group">
    <svelte:element this={app.active.length > 1 ? 'h3' : 'h2'} class="title">{title}</svelte:element>
    {#if a.caps.create_mailboxes || kind === 'label'}<button type="button" class="btn small" onclick={() => void createMailbox(a.id, kind)}><Icon name="plus" size={15} />New {word[kind]}</button>{/if}
  </div>
  {#if list.length}
    <table aria-label="{title} in {a.name}">
      <thead><tr><th scope="col">Name</th><th scope="col" class="n">Conversations</th><th scope="col" class="s">In the sidebar</th>{#if offline}<th scope="col" class="s">On this device</th>{:else}<td class="s"></td>{/if}<th class="m"><span class="visually-hidden">More</span></th></tr></thead>
      <tbody>
        {#each list as { box, depth } (box.id)}
          {const gone = $derived(leaving.has(box.id))}
          <tr class={{ out: box.hidden || gone }}>
            <th scope="row" style:padding-left="{wanted ? 0 : Math.min(depth, 6) * 22}px">
              <button type="button" class="name" title="Edit {pathOf(box)}" disabled={gone} onclick={() => void editMailbox(box)}>
                <span class="icon" style:color={box.color}><Icon name={kind} size={17} fill={box.color !== null} /></span><span class="ellipsis">{wanted ? pathOf(box) : box.name}</span>
                {#if depth && !wanted}<span class="visually-hidden">, in {pathOf(box).split(' / ').slice(0, -1).join(' / ')}</span>{/if}
              </button>
              {#if gone}<small class="gone"><Icon name="refresh" size={14} />Being deleted…</small>{/if}
            </th>
            <td class="n num">{@render number(box)}</td>
            <td class="s"><Switch label="Show {box.name} in the sidebar" checked={!box.hidden} disabled={gone} onchange={(on) => set(box, { hidden: !on })} /></td>
            <td class="s">{#if offline && box.selectable}<Switch label="Keep {box.name} on this device" checked={box.synced} disabled={gone} onchange={(on) => set(box, { synced: on })} />{/if}</td>
            <td class="m"><IconButton small icon="more" label="More for {box.name}{gone ? ', being deleted' : ''}" onclick={(e) => more(a, box, e.currentTarget)} /></td>
          </tr>
        {/each}
      </tbody>
    </table>
  {:else}
    <p class="none">{wanted ? `No ${word[kind]} is called like that.` : kind === 'label' ? 'No labels yet. A conversation can have several, and stays where it is.' : 'No folders of your own yet.'}</p>
  {/if}
{/snippet}

<p class="intro">A label is a tag: a conversation can have several and stays where it is. A folder is a place: mail is in one folder at a time. Mail in folders that are not kept on this device stays on the server only.</p>
{#if user.length > 15 || find}
  <div class="find"><SearchField label="Find a label or folder" placeholder="Find a label or folder" bind:value={find} /></div>
{/if}

{#each app.active as a (a.id)}
  <section class="account" aria-label={a.name}>
    {#if app.active.length > 1}<h2 class="who"><span class="color" style:background={a.color}></span>{a.name}<small>{a.email}</small></h2>{/if}
    {#if canLabel(a)}{@render group(a, 'label', 'Labels')}{/if}
    {#if !a.caps.multi_mailbox || rows(a, 'folder').length}{@render group(a, 'folder', 'Folders')}{/if}
    {#if !a.caps.create_mailboxes}<p class="none">{a.caps.drop_box ? 'This account only fetches mail from its server, which has no folders.' : 'The server of this account does not allow new folders.'}</p>{/if}
    {#if !canLabel(a)}<p class="none">The server of this account cannot keep labels, so there are folders only.</p>{/if}

    {#if !wanted}
      <Section level={app.active.length > 1 ? 3 : 2} title="Standard folders" text="Which folder is used for what. Postrider goes by what the server says; change it if your mail ends up in the wrong place.">
        {#each places as role (role)}
          {const current = $derived(app.role(role, a.id))}
          {const options = $derived(candidates(a, role).map((m) => ({ value: m.id, label: serverPath(m) })))}
          <div class="place">
            <Icon name={roleIcons[role]} size={18} />
            {#if options.length > (current ? 1 : 0)}
              <label for="{id}-{a.id}-{role}">{roleNames[role]}</label>
              <Select id="{id}-{a.id}-{role}" value={current?.id ?? 0} options={current ? options : [{ value: 0, label: 'None yet, made when needed' }, ...options]} onchange={(v) => appoint(role, v)} />
            {:else}
              <span class="what">{roleNames[role]}</span><span class="only">{current ? serverPath(current) : 'None yet, made when needed'}</span>
            {/if}
            <span class="total num">{#if current}{@render number(current)}{/if}</span>
            {#if current}<IconButton small icon="more" label="More for {roleNames[role]}" onclick={(e) => morePlace(a, current, e.currentTarget)} />{/if}
          </div>
        {/each}
        <ImportMail account={a} />
        <ExportMail account={a} />
      </Section>
    {/if}
  </section>
{:else}
  <p class="none">Labels and folders belong to an account, and there is none in use. <button type="button" class="inline-link" onclick={() => router.settings('accounts')}>Go to your accounts</button></p>
{/each}

<style>
  .intro { max-width: 66ch; margin-bottom: 20px; color: var(--text-2); }
  .find { max-width: 340px; margin-bottom: 14px; }
  .account + .account { margin-top: 10px; padding-top: 22px; border-top: 1px solid var(--line-2); }
  .who { display: flex; align-items: baseline; gap: 9px; margin-bottom: 6px; font-size: 17px; font-weight: 620; overflow-wrap: anywhere; }
  .who small { font-size: 12.5px; font-weight: 400; color: var(--text-3); }
  .color { flex: none; align-self: center; width: 11px; height: 11px; border-radius: 3px; }
  .group { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 38px; }
  .title { font-size: 15px; font-weight: 650; }
  table { width: 100%; margin-bottom: 22px; border-collapse: collapse; table-layout: fixed; }
  thead th { padding: 4px 0; font-size: 12px; font-weight: 550; color: var(--text-3); text-align: left; }
  tbody tr { border-top: 1px solid var(--line); }
  tbody th { font-weight: 400; text-align: left; }
  td { height: 40px; padding: 0; }
  .n { width: 104px; padding-right: 22px; text-align: right !important; }
  .s { width: 112px; text-align: center !important; }
  .s > :global(input) { vertical-align: middle; }
  .m { width: 36px; text-align: right; }
  .name { display: flex; align-items: center; gap: 9px; max-width: 100%; min-height: 32px; margin-left: -8px; padding: 0 9px 0 8px; border-radius: 8px; font-weight: 550; }
  .name:hover:not(:disabled) { background: var(--hover); }
  .gone { display: flex; align-items: center; gap: 6px; padding: 0 0 6px 26px; font-size: 12.5px; color: var(--text-3); }
  .gone > :global(svg) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .icon { display: grid; flex: none; color: var(--text-3); }
  .out .name { color: var(--text-3); }
  .none { margin: 0 0 20px; color: var(--text-3); }
  .place { display: flex; align-items: center; gap: 12px; min-height: 42px; padding: 3px 0; }
  .place > :global(svg) { flex: none; color: var(--text-2); }
  .place label, .what { flex: 1; min-width: 0; font-weight: 550; }
  .only { color: var(--text-2); }
  .total { width: 52px; text-align: right; color: var(--text-2); }
  @media (max-width: 720px) { .n { display: none; } .s { width: 78px; } }
</style>
