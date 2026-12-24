<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // Everyone the user has saved or exchanged mail with.
  import Avatar from '$lib/components/Avatar.svelte';
  import Choices from '$lib/components/form/Choices.svelte';
  import Empty from '$lib/components/form/Empty.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import SearchField from '$lib/components/form/SearchField.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type { MenuItem } from '$lib/components/Menu.svelte';
  import type { Anchor } from '$lib/components/Popover.svelte';
  import VirtualList from '$lib/components/VirtualList.svelte';
  import { rpc, shell, type Contact, type ContactKind } from '$lib/ipc/client';
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { ContactList } from '$lib/state/contacts.svelte';
  import { router } from '$lib/state/router.svelte';
  import { attempt, floating, toasts } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { rowDate } from '$lib/util/format';
  import { quote } from '$lib/util/query';
  import { onDestroy } from 'svelte';
  import ContactDialog from './contacts/ContactDialog.svelte';

  const ROW = 52;

  let text = $state('');
  let kind = $state<ContactKind>('all');
  const found = new ContactList();
  let dialog = $state.raw<{ contact: Contact | null } | null>(null);
  let importing = $state(false);
  let exporting = $state(false);
  let at = $state(-1);
  let list = $state<VirtualList>();

  const shown = $derived(found.rows ?? []);
  const current = $derived(shown[at]);

  $effect(() => app.on((e) => { if (e.type === 'contacts_changed') void refresh(); }));
  async function refresh(): Promise<void> {
    const id = current?.id;
    await found.again();
    // The keyboard stays with the person, wherever they are now. Someone who is gone makes way for the next.
    const now = id === undefined ? -1 : found.at(id);
    at = now >= 0 ? now : Math.min(at, shown.length - 1);
  }
  void found.want({ text: '', kind: 'all' });
  let typing: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => clearTimeout(typing));
  /** `wait`: for the next letter. */
  function look(wait: number): void {
    clearTimeout(typing);
    typing = setTimeout(async () => {
      await found.want({ text: text.trim(), kind });
      at = -1;
      list?.scrollTo(0);
    }, wait);
  }

  const mailto = (c: Contact) => composeRequests.open({ type: 'mailto', url: `mailto:${encodeURIComponent(c.email)}` });
  const mail = (c: Contact) => router.openView({ type: 'search', query: `{from:${quote(c.email)} to:${quote(c.email)}}`, account_id: null });
  const name = (c: Contact) => c.name || c.email;

  function block(c: Contact, blocked: boolean): void {
    const set = (on: boolean) => rpc('senders.block', { sender: c.email, blocked: on });
    const said = (on: boolean) => (on ? t('contacts.nameIsBlockedFutureMailGoes', { name: name(c) }) : t('contacts.nameIsNoLongerBlocked', { name: name(c) }));
    attempt(offerUndo(set(blocked), said(blocked), () => set(!blocked), said(!blocked)));
  }
  function remove(c: Contact): void {
    // Out of the list at once, so that the same key pressed again means the next one.
    found.drop(c.id);
    at = Math.min(at, shown.length - 1);
    attempt(offerUndo(
      rpc('contacts.delete', { contact_id: c.id }), t('contacts.nameDeletedFromYourContacts', { name: name(c) }),
      () => rpc('contacts.save', { ...c, id: 0 }), t('contacts.nameIsBackInYourContacts', { name: name(c) }),
    ).catch((e) => { void refresh(); throw e; }));
    list?.focus();
  }
  const keep = (c: Contact) => attempt(rpc('contacts.save', { ...c, saved: true }).then(() => toasts.show(t('contacts.nameIsSavedToYourContacts', { name: name(c) }))));
  function menu(c: Contact, anchor: Anchor): void {
    const items: MenuItem[] = [
      { label: t('contacts.write'), icon: 'compose', run: () => mailto(c) },
      { label: t('contacts.showMail'), icon: 'inbox', run: () => mail(c) },
      'separator',
      c.saved ? { label: t('common.edit'), icon: 'edit', run: () => (dialog = { contact: c }) } : { label: t('contacts.saveToContacts'), icon: 'adduser', run: () => keep(c) },
      { label: t('contacts.alwaysShowPictures'), icon: 'image', checked: c.allow_images, disabled: c.blocked, run: () => attempt(rpc('senders.trust', { sender: c.email, allow_images: !c.allow_images })) },
      { label: t('common.block'), icon: 'block', checked: c.blocked, run: () => block(c, !c.blocked) },
      'separator',
      { label: t('common.delete'), icon: 'trash', danger: true, run: () => remove(c) },
    ];
    floating.openMenu(anchor, t('contacts.moreForName', { name: name(c) }), items, anchor instanceof Element ? 'end' : 'start');
  }

  const added = (count: number): string => (count === 0 ? t('contacts.noContactsAdded') : t('contacts.countContactsAdded', { count }));
  async function bring(): Promise<void> {
    const files = await shell().pickFiles({ title: t('contacts.importContacts'), multiple: true, extensions: ['vcf', 'vcard', 'csv'] }).catch((e): string[] => { toasts.error(e); return []; });
    if (files.length === 0) return;
    importing = true;
    let [imported, skipped, read] = [0, 0, 0];
    for (const path of files) {
      try {
        const r = await rpc('contacts.import', { path });
        [imported, skipped, read] = [imported + r.imported, skipped + r.skipped, read + 1];
      } catch (e) {
        toasts.error(e);
      }
    }
    importing = false;
    if (read) toasts.show(skipped
      ? t('contacts.whatCountSkipped', { what: added(imported), count: skipped }) : added(imported));
  }

  /** What the file is called decides what it becomes. */
  async function give(extension: 'vcf' | 'csv'): Promise<void> {
    // Another list can be on the screen before the file is written.
    const which = kind;
    exporting = true;
    try {
      const path = await shell().pickSave({ title: t('contacts.exportContacts'), name: `${which === 'all' ? t('contacts.fileAll') : which === 'saved' ? t('contacts.fileSaved') : t('contacts.fileBlocked')}.${extension}` });
      if (path === null) return;
      await rpc('contacts.export', { kind: which, path });
      const file = path.split(/[\\/]/).at(-1);
      toasts.show(which === 'all' ? t('contacts.yourContactsAreInFile', { file }) : which === 'saved' ? t('contacts.theContactsYouHaveSavedAre', { file }) : t('contacts.theContactsYouHaveBlockedAre', { file }));
    } catch (e) {
      toasts.error(e);
    } finally {
      exporting = false;
    }
  }
  // Also those that a search has just left out of the list.
  const exportMenu = (anchor: HTMLElement) => floating.openMenu(anchor, { all: t('contacts.exportAllContacts'), saved: t('contacts.exportAllSavedContacts'), blocked: t('contacts.exportAllBlockedContacts') }[kind], [
    { heading: { all: t('contacts.headingAll'), saved: t('contacts.headingSaved'), blocked: t('contacts.headingBlocked') }[kind] },
    { label: t('contacts.vcardForPhonesAndOtherMail'), icon: 'users', run: () => void give('vcf') },
    { label: t('contacts.tableForSpreadsheets'), icon: 'file', run: () => void give('csv') },
  ], 'end');

  function onkeydown(e: KeyboardEvent): void {
    if (e.ctrlKey || e.metaKey || e.altKey || shown.length === 0) return;
    const page = list?.pageSize() ?? 10;
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, PageDown: at + page, PageUp: at - page, Home: 0, End: shown.length - 1 }[e.key];
    const c = current;
    if (to !== undefined) {
      at = Math.max(0, Math.min(to, shown.length - 1));
      list?.reveal(at);
    } else if (c && e.key === 'Enter') dialog = { contact: c };
    else if (c && e.key === 'Delete') {
      // A key that is held down would go through the whole list.
      if (!e.repeat) remove(c);
    }
    else if (c && (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey))) {
      const row = document.getElementById(`contact-${c.id}`);
      if (row) menu(c, row);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<p class="intro">{t('contacts.thePeopleYouHaveSavedAnd')}</p>
<div class="tools">
  <div class="find"><SearchField label={t('contacts.findAContact')} placeholder={t('contacts.nameOrAddress')} bind:value={() => text, (v) => { text = v; look(80); }}
    onkeydown={(e) => { if (e.key === 'ArrowDown') { e.preventDefault(); if (at < 0 && shown.length) at = 0; list?.focus(); } }} /></div>
  <Choices label={t('contacts.whichContacts')} value={kind} options={[{ value: 'all', label: t('contacts.all') }, { value: 'saved', label: t('contacts.saved') }, { value: 'blocked', label: t('contacts.blocked') }]} onchange={(v) => { kind = v; look(0); }} />
  <span class="right">
    <button type="button" class="btn" title={t('contacts.fromAVcardFileVcfOr')} disabled={importing} onclick={bring}>{importing ? t('contacts.importing') : t('common.import')}</button>
    <button type="button" class="btn" aria-haspopup="menu" disabled={exporting || found.rows === null || (shown.length === 0 && !text.trim())} onclick={(e) => exportMenu(e.currentTarget)}>{exporting ? t('contacts.exporting') : t('common.export')}<Icon name="down" size={15} /></button>
    <button type="button" class="btn" onclick={() => (dialog = { contact: null })}><Icon name="adduser" size={17} />{t('contacts.newContact')}</button>
  </span>
</div>

{#if found.error}<div class="error"><LoadError what={t('contacts.yourContacts')} of={{ error: found.error, load: refresh }} /></div>{/if}
{#if found.rows}
  <p class="count" role="status">{shown.length === 0 ? '' : t('contacts.countPeople', { count: shown.length })}</p>
  {#if shown.length}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="frame fills" style="--all:{shown.length * ROW + 1}px" {onkeydown} onfocusin={() => { if (at < 0) at = 0; }}>
      <VirtualList bind:this={list} count={shown.length} rowHeight={ROW} label={t('contacts.contacts')} active={current ? `contact-${current.id}` : undefined} key={(i) => shown[i]?.id ?? -1 - i}
        onrange={(first, last) => void found.look(first, last)}>
        {#snippet row(i, top)}
          {const c = $derived(shown[i])}
          {#if c}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
            <div id="contact-{c.id}" class={['contact', { current: at === i }]} role="row" aria-rowindex={i + 1} style:transform="translateY({top}px)"
              onclick={() => { at = i; dialog = { contact: c }; }} oncontextmenu={(e) => { e.preventDefault(); at = i; menu(c, { x: e.clientX, y: e.clientY }); }}>
              <Avatar name={c.name} email={c.email} size={34} />
              <span role="gridcell" class="who"><b class="ellipsis">{name(c)}</b>{#if c.name}<span class="ellipsis">{c.email}</span>{/if}</span>
              <span role="gridcell" class="marks">
                {#if c.blocked}<span class="mark blocked"><Icon name="block" size={14} />{t('contacts.blocked')}</span>{/if}
                {#if c.allow_images}<span class="mark" title={t('contacts.picturesInTheirMailAreAlways')}><Icon name="image" size={14} />{t('contacts.pictures')}</span>{/if}
                {#if c.last_contact}<time class="num" title={t('contacts.lastMessage')}>{rowDate(c.last_contact)}</time>{/if}
              </span>
              <span role="gridcell" class="actions">
                <button type="button" tabindex="-1" title={t('contacts.write')} aria-label={t('contacts.writeToName', { name: name(c) })} onclick={(e) => { e.stopPropagation(); mailto(c); }}><Icon name="compose" size={17} /></button>
                <button type="button" tabindex="-1" title={t('common.more')} aria-label={t('contacts.moreForName', { name: name(c) })} onclick={(e) => { e.stopPropagation(); at = i; menu(c, e.currentTarget); }}><Icon name="more" size={18} /></button>
              </span>
            </div>
          {:else}
            <div class="contact" role="row" aria-rowindex={i + 1} aria-busy="true" style:transform="translateY({top}px)"><span class="blank round"></span><span role="gridcell" class="blank"></span></div>
          {/if}
        {/snippet}
      </VirtualList>
    </div>
  {:else}
    <Empty icon={kind === 'blocked' ? 'block' : 'users'}>
      <p>{text.trim() ? t('contacts.nobodyHereMatchesText', { text: text.trim() }) : kind === 'blocked' ? t('contacts.youHaveNotBlockedAnyOf') : kind === 'saved' ? t('contacts.youHaveNotSavedAnyoneYet') : t('contacts.noContactsYetEveryoneYouWrite')}</p>
      {#if text.trim() && kind === 'all'}<button type="button" class="btn" onclick={() => (dialog = { contact: null })}>{t('contacts.addAsANewContact')}</button>{/if}
    </Empty>
  {/if}
  {#if kind === 'blocked'}<p class="more"><T k="contacts.addressesAndWholeDomainsThatAre">{#snippet link(text: string)}<button type="button" class="inline-link" onclick={() => router.settings('security')}>{text}</button>{/snippet}</T></p>{/if}
{/if}

{#if dialog}
  <ContactDialog contact={dialog.contact} suggested={dialog.contact ? '' : text.trim()} onwrite={mailto} onmail={mail} ondelete={remove}
    onclose={() => (dialog = null)} />
{/if}

<style>
  .intro { max-width: 62ch; margin-bottom: 14px; color: var(--text-2); }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
  .find { flex: 1 1 200px; }
  .right { display: flex; gap: 8px; margin-inline-start: auto; }
  .error { margin-top: 14px; }
  .count { min-height: 30px; padding-top: 9px; font-size: 12.5px; color: var(--text-3); }
  /* As high as its rows, or as the window allows. */
  .frame { flex: 0 1 var(--all); min-height: min(260px, var(--all)); border-top: 1px solid var(--line); }
  .contact { position: absolute; inset: 0 0 auto; display: flex; align-items: center; gap: 12px; height: 52px; padding-block: 0; padding-inline: 8px 6px; border-bottom: 1px solid var(--line); cursor: default; }
  .contact:hover { background: var(--hover); }
  .frame:focus-within .current { background: var(--selected); box-shadow: inset 3px 0 var(--accent); }
  .who { flex: 1; min-width: 0; display: grid; line-height: 1.35; }
  .who b { font-weight: 550; }
  .who span { font-size: 12.5px; color: var(--text-3); }
  .marks { display: flex; align-items: center; gap: 12px; flex: none; font-size: 12.5px; color: var(--text-3); }
  .mark { display: flex; align-items: center; gap: 5px; }
  .blocked { color: var(--danger); }
  time { min-width: 62px; text-align: end; }
  .blank { width: 180px; height: 11px; border-radius: 4px; background: var(--sunken); }
  .round { flex: none; width: 34px; height: 34px; border-radius: 50%; }
  .actions { display: flex; flex: none; }
  .actions button { display: grid; place-items: center; width: 32px; height: 32px; border-radius: var(--r-2); color: var(--text-2); }
  .actions button:hover { background: var(--press); color: var(--text); }
  .more { margin-top: 10px; font-size: 12.5px; color: var(--text-3); }
  @media (max-width: 820px) { .mark { font-size: 0; gap: 0; } }
</style>
