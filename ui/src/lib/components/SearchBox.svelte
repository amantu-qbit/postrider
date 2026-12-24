<script lang="ts" module>
  /** Puts the keyboard into the search field, from anywhere, with the beginning of a search if there is one. Or opens the form. */
  export const searchField = { focus: (_start?: string) => {}, options: () => {} };
</script>

<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import { rpc, type Suggestion } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { drafted } from '$lib/state/filters.svelte';
  import { namedPath, nameOf } from '$lib/state/nav';
  import { INBOX, router } from '$lib/state/router.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { composing } from '$lib/util/events';
  import { rowDate } from '$lib/util/format';
  import { inFront, named, quote, withoutLast } from '$lib/util/query';
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import SearchOptions from './SearchOptions.svelte';
  import type { IconName } from './icons.gen';

  let text = $state('');
  let found = $state.raw<Suggestion[]>([]);
  let mode = $state<'closed' | 'suggest' | 'options'>('closed');
  /** The suggestion under the keyboard; -1 is the text itself. */
  let at = $state(-1);
  let input: HTMLInputElement;
  let box: HTMLDivElement;
  let asked = 0;

  const view = $derived(router.view);
  // The field shows the search that is on screen, and nothing elsewhere.
  $effect(() => { text = view?.type === 'search' ? view.query : ''; });

  onMount(() => {
    searchField.focus = (start) => {
      if (start !== undefined) text = start;
      input.focus();
      if (start === undefined) input.select();
    };
    searchField.options = () => (mode = 'options');
    const outside = (e: PointerEvent) => { if (!box.contains(e.target as Node)) mode = 'closed'; };
    document.addEventListener('pointerdown', outside, true);
    return () => document.removeEventListener('pointerdown', outside, true);
  });

  async function suggest(): Promise<void> {
    const mine = ++asked;
    at = -1;
    mode = 'suggest';
    const result = await rpc('search.suggest', { text, limit: 9 }).catch(() => []);
    // Answers can overtake each other. Only the last question counts.
    if (mine === asked) found = result;
  }

  /** What was searched for once is not offered again. The others stay where they are. */
  function forget(query: string): void {
    found = found.filter((s) => s.type !== 'recent' || s.query !== query);
    at = Math.min(at, found.length - 1);
    attempt(rpc('search.forget', { query }));
  }

  function close(): void {
    asked++;
    mode = 'closed';
    input.blur();
  }
  function search(query: string): void {
    close();
    const q = query.trim();
    const account_id = view && view.type !== 'mailbox' ? view.account_id : null;
    router.openView(q ? { type: 'search', query: q, account_id } : { ...INBOX, account_id });
  }

  /** The word being typed is replaced by the operator that was picked. */
  const complete = (value: string) => { text = `${withoutLast(text)}${value}`; input.focus(); void suggest(); };

  /** With what it is inside of, because several can have the same name. Standard folders have words of their own. */
  function label(s: Extract<Suggestion, { type: 'label' }>): string {
    const box = app.mailboxById.get(s.mailbox_id);
    if (box?.role) return `in:${box.role === 'junk' ? 'spam' : box.role}`;
    return `label:${box ? namedPath(box) : named(s.name)}`;
  }
  function pick(s: Suggestion): void {
    switch (s.type) {
      case 'recent': search(s.query); break;
      case 'contact': search(`${inFront(text, `${s.address.name ?? ''} ${s.address.email}`)}from:${quote(s.address.email)}`); break;
      case 'label': {
        const words = inFront(text, s.name);
        const box = app.mailboxById.get(s.mailbox_id);
        // Nothing but its name: that is where the user wants to go.
        if (words.trim() || !box?.selectable) return search(`${words}${label(s)}`);
        close();
        router.openView(box.role && app.active.length === 1 ? { type: 'role', role: box.role, account_id: null, category: null } : { type: 'mailbox', mailbox_id: box.id });
        break;
      }
      case 'operator': complete(s.text); break;
      case 'thread': mode = 'closed'; router.openThread(s.thread_id); break;
    }
  }

  function onkeydown(e: KeyboardEvent): void {
    e.stopPropagation();
    if (composing(e)) return;
    const open = mode === 'suggest' && found.length > 0;
    const chosen = found[at];
    if (e.key === 'ArrowDown' && !open) void suggest();
    else if (open && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      const n = found.length + 1;
      at = ((at + 1 + (e.key === 'ArrowDown' ? 1 : -1) + n) % n) - 1;
    } else if (e.key === 'Enter') {
      if (chosen) pick(chosen); else search(text);
    } else if (e.key === 'Tab' && open && chosen?.type === 'operator') pick(chosen);
    // As in the address bar of a browser.
    else if (e.key === 'Delete' && e.shiftKey && open && chosen?.type === 'recent') forget(chosen.query);
    else if (e.key === 'Escape') {
      if (mode !== 'closed') mode = 'closed';
      else if (view?.type === 'search') search('');
      else input.blur();
    } else return;
    e.preventDefault();
  }

  const icon = (s: Suggestion): IconName => ({ recent: 'snooze', contact: 'user', thread: 'primary', label: 'label', operator: 'filter' } as const)[s.type];
</script>

<div bind:this={box} class={['search', mode]} role="search">
  <div class="bar">
    <IconButton small icon="search" label={t('common.search')} keys="/" onclick={() => search(text)} />
    <input bind:this={input} bind:value={text} type="text" placeholder={t('search.searchMail')} aria-label={t('search.searchMail')} autocomplete="off" autocapitalize="off" spellcheck="false"
      role="combobox" aria-expanded={mode === 'suggest' && found.length > 0} aria-controls="search-suggestions" aria-autocomplete="list"
      aria-activedescendant={at >= 0 ? `suggestion-${at}` : undefined} onfocus={suggest} oninput={suggest} {onkeydown} />
    {#if text}<IconButton small icon="close" label={t('search.clearSearch')} onclick={() => { if (view?.type === 'search') search(''); else { text = ''; input.focus(); } }} />{/if}
    <IconButton small icon="filter" label={t('search.searchOptions')} pressed={mode === 'options'} onclick={() => (mode = mode === 'options' ? 'closed' : 'options')} />
  </div>

  {#if mode === 'options'}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="drop" onkeydown={(e) => { e.stopPropagation(); if (e.key === 'Escape' && !composing(e)) { mode = 'closed'; input.focus(); } }}>
      <SearchOptions query={text} onsearch={search} onfilter={(q) => { mode = 'closed'; drafted.query = q; router.settings('filters'); }} />
    </div>
  {:else if mode === 'suggest' && found.length > 0}
    <ul class="drop" id="search-suggestions" role="listbox" aria-label={t('common.suggestions')}>
      {#each found as s, i (i)}
        <!-- The field keeps the focus and handles the keys. -->
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <li id="suggestion-{i}" role="option" aria-selected={i === at} class={{ at: i === at }} onpointerdown={(e) => e.preventDefault()} onpointermove={() => (at = i)} onclick={() => pick(s)}>
          <Icon name={icon(s)} size={17} />
          {#if s.type === 'recent'}<span class="ellipsis">{s.query}</span><span class="end forget"><IconButton small icon="close" size={14} label={t('search.forgetThisSearch')} keys="Shift+Delete" tabindex={-1} onclick={(e) => { e.stopPropagation(); forget(s.query); }} /></span>
          {:else if s.type === 'contact'}<span class="ellipsis">{s.address.name ?? s.address.email}</span>{#if s.address.name}<small class="ellipsis">{s.address.email}</small>{/if}
          {:else if s.type === 'thread'}<span class="ellipsis">{s.subject}</span><small class="ellipsis">{s.from}</small><small class="num end">{rowDate(s.date)}</small>
          {:else if s.type === 'label'}
            {const box = $derived(app.mailboxById.get(s.mailbox_id))}
            <span class="ellipsis">{box ? nameOf(box) : s.name}</span><small>{box?.kind === 'folder' ? t('search.folder') : t('search.label')}</small>
          {:else}<span class="mono">{s.text}</span><small class="ellipsis">{engine(s.description)}</small>{/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .search { position: relative; z-index: 20; width: 100%; min-width: 0; max-width: 720px; }
  .bar {
    display: flex; align-items: center; gap: 2px; height: 38px; padding: 0 5px; border-radius: var(--r-2); background: var(--field);
    border: 1px solid var(--line-2); transition: background-color 0.12s var(--ease);
  }
  .suggest .bar, .options .bar, .bar:focus-within { background: var(--raised); border-color: var(--line-3); box-shadow: var(--shadow-1); }
  .bar:has(input:focus-visible) { border-color: var(--accent); outline: 1px solid var(--accent); }
  input { flex: 1; min-width: 0; height: 100%; padding: 0 6px; border: 0; background: none; font-size: 14px; }
  input:focus-visible { outline: none; }
  input::placeholder { color: var(--text-2); }
  .drop {
    position: absolute; top: calc(100% + 6px); inset-inline-start: 0; inset-inline-end: 0; margin: 0; padding: 6px; list-style: none; background: var(--raised); border: 1px solid var(--line);
    border-radius: var(--r-2); box-shadow: var(--shadow-2);
  }
  li { display: flex; align-items: center; gap: 12px; height: 36px; padding: 0 12px; border-radius: var(--r-1); }
  li > :global(svg) { color: var(--text-3); }
  .at { background: var(--hover); }
  li span { flex: 0 1 auto; }
  small { flex: 0 1 auto; font-size: 12.5px; color: var(--text-3); }
  .end { margin-inline-start: auto; flex: none; }
  .forget { margin-inline-end: -8px; visibility: hidden; }
  .at .forget { visibility: visible; }
  .mono { font-family: var(--mono); font-size: 12.5px; }
  /* As wide as the window: the field is too narrow for what is found. */
  @media (max-width: 620px) { .drop { inset-inline-start: -50px; inset-inline-end: -40px; } }
</style>
