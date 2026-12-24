<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The usual ways to narrow a search down, one click each. They change the words in the search field, so that
  // both always say the same, and whoever looks there learns the words.
  import type { View } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { searchBoxes, searchPlaces } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import { floating } from '$lib/state/ui.svelte';
  import { build, parse, type Fields } from '$lib/util/query';
  import { anyTime, describeWhen, same } from '$lib/util/when';
  import Icon from '../Icon.svelte';
  import type { IconName } from '../icons.gen';
  import Popover from '../Popover.svelte';
  import { searchField } from '../SearchBox.svelte';
  import Dates from './Dates.svelte';
  import People from './People.svelte';

  let { view }: { view: Extract<View, { type: 'search' }> } = $props();

  const f = $derived(parse(view.query));
  let open = $state.raw<{ what: 'from' | 'to' | 'date'; anchor: Element } | null>(null);
  const close = () => (open = null);
  const toggle = (what: 'from' | 'to' | 'date', e: MouseEvent) => (open = open?.what === what ? null : { what, anchor: e.currentTarget as Element });

  function set(change: Partial<Fields>): void {
    close();
    const query = build({ ...f, ...change });
    // Without any condition it is the list of everything, in which the search has looked.
    router.openView(query ? { ...view, query } : { type: 'all', account_id: view.account_id });
  }

  const said = (value: string) => value.replaceAll('"', '');
  /** A label that was typed says where already. */
  const elsewhere = $derived(/(^|\s)-?(label|in):/.test(f.words));
  const boxes = $derived(searchBoxes(view.account_id));
  const place = $derived([...searchPlaces, ...boxes].find((p) => p.value === f.where)?.label ?? said(f.where));
  const account = $derived(view.account_id === null ? null : app.accountById.get(view.account_id));

  function choosePlace(e: MouseEvent): void {
    const item = (p: { value: string; label: string }) => ({ label: p.label, chosen: p.value === f.where, run: () => set({ where: p.value }) });
    floating.openMenu(e.currentTarget as Element, t('search.searchIn'), [...searchPlaces.map(item), ...(boxes.length ? [{ heading: t('search.labelsAndFolders') }, ...boxes.map(item)] : [])]);
  }
  function chooseAccount(e: MouseEvent): void {
    const item = (label: string, account_id: number | null, color?: string) => ({ label, color, chosen: view.account_id === account_id, run: () => router.openView({ ...view, account_id }) });
    floating.openMenu(e.currentTarget as Element, t('search.searchIn'), [item(t('common.allAccounts'), null), ...app.active.map((a) => item(a.name, a.id, a.color))]);
  }
</script>

{#snippet chip(label: string, on: boolean, onclick: (e: MouseEvent) => void, icon: IconName | null, opens: 'menu' | 'dialog', expanded = false)}
  <button type="button" class={{ on }} aria-haspopup={opens} aria-expanded={expanded} {onclick}>{#if icon}<Icon name={icon} size={15} />{/if}<span class="ellipsis" dir="auto">{label}</span><Icon name="down" size={13} /></button>
{/snippet}
{#snippet check(label: string, on: boolean, change: Partial<Fields>)}
  <button type="button" class={{ on }} aria-pressed={on} onclick={() => set(change)}>{#if on}<Icon name="check" size={14} />{/if}{label}</button>
{/snippet}

<div class="chips" role="toolbar" aria-label={t('search.narrowTheSearch')}>
  {@render chip(f.from ? t('search.fromSaid', { said: said(f.from) }) : t('search.from'), !!f.from, (e) => toggle('from', e), null, 'dialog', open?.what === 'from')}
  {@render chip(f.to ? `To: ${said(f.to)}` : t('search.to'), !!f.to, (e) => toggle('to', e), null, 'dialog', open?.what === 'to')}
  {@render chip(describeWhen(f), !same(f, anyTime), (e) => toggle('date', e), null, 'dialog', open?.what === 'date')}
  {@render check(t('search.hasAttachment'), f.attachment, { attachment: !f.attachment })}
  {@render check(t('search.unread'), f.unread, { unread: !f.unread })}
  {#if !elsewhere}{@render chip(place, !!f.where, choosePlace, null, 'menu')}{/if}
  {#if app.multi}{@render chip(account?.name ?? t('common.allAccounts'), !!account, chooseAccount, null, 'menu')}{/if}
  <button type="button" class="more" onclick={() => searchField.options()}>{t('search.moreOptions')}</button>
</div>

{#if open}
  {#key open}
    <Popover anchor={open.anchor} onclose={close} label={open.what === 'date' ? t('search.date') : open.what === 'from' ? t('search.from') : t('search.to')}>
      {#if open.what === 'date'}<Dates when={f} onpick={(w) => set({ within: w.within, older: w.older, after: w.after, before: w.before })} />
      {:else}
        {const what = $derived(open.what)}
        <People field={what} value={f[what]} onpick={(value) => set({ [what]: value })} />
      {/if}
    </Popover>
  {/key}
{/if}

<style>
  /* In one line however little room there is, so that the list does not jump. */
  .chips { display: flex; align-items: center; gap: 8px; flex: none; height: 46px; padding-block: 0; padding-inline: 12px 16px; border-bottom: 1px solid var(--line); overflow: auto hidden; scrollbar-width: none; }
  button { display: inline-flex; align-items: center; gap: 6px; flex: none; max-width: 240px; height: 30px; padding: 0 11px; border: 1px solid var(--line-2); border-radius: var(--r-1); color: var(--text-2); font-weight: 550; font-size: 13px; }
  button:hover { background: var(--hover); color: var(--text); }
  button:focus-visible { outline-offset: -2px; }
  .on { background: var(--soft); border-color: transparent; color: var(--on-soft); }
  .on:hover { background: var(--soft); color: var(--on-soft); }
  .more { border-color: transparent; color: var(--accent); }
</style>
