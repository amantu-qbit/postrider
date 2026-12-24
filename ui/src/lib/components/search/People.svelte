<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Who a search is about: somebody from what it has found, a contact, or whatever is typed.
  import { rpc } from '$lib/ipc/client';
  import { list } from '$lib/state/list.svelte';
  import { composing } from '$lib/util/events';
  import { visible } from '$lib/util/visible';
  import { onMount, untrack } from 'svelte';
  import Icon from '../Icon.svelte';

  /** `value`: what the search has now, in the words of its form. */
  let { field, value, onpick }: { field: 'from' | 'to'; value: string; onpick: (value: string) => void } = $props();

  interface Person { name: string; email: string; value: string }
  const MOST = 7;
  const id = $props.id();
  let text = $state(untrack(() => value));
  let at = $state(-1);

  /** Those who wrote what was found, the busiest first. Whoever is looked for is most likely one of them. */
  const seen = untrack(() => {
    const found = new Map<string, { person: Person; rows: number }>();
    if (field === 'from') for (const row of list.loadedRows()) for (const p of row.people) {
      if (p.name === 'me' || !p.email) continue;
      const known = found.get(p.email.toLowerCase());
      if (known) known.rows++;
      else found.set(p.email.toLowerCase(), { person: { name: p.name === p.email ? '' : p.name, email: p.email, value: p.email }, rows: 1 });
    }
    return [...found.values()].sort((a, b) => b.rows - a.rows).map((f) => f.person);
  });
  const me: Person = { get name() { return t('search.me'); }, email: '', value: 'me' };

  const typed = $derived(text.trim());
  onMount(ask);
  let contacts = $state.raw<Person[]>([]);
  let asked = 0;
  function ask(): void {
    at = -1;
    const mine = ++asked;
    if (!typed) { contacts = []; return; }
    void rpc('contacts.suggest', { text: typed, limit: MOST }).catch(() => []).then((r) => {
      // Answers can overtake each other. Only the last question counts.
      if (mine === asked) contacts = r.map((c) => ({ name: c.name, email: c.email, value: c.email }));
    });
  }
  const options = $derived.by(() => {
    const q = typed.toLowerCase();
    // What the field began with is no question yet.
    const all = !q || typed === value ? [me, ...seen, ...contacts] : [...[me, ...seen].filter((p) => p.email.toLowerCase().includes(q) || p.name.toLowerCase().split(/\s+/).some((w) => w.startsWith(q))), ...contacts];
    return [...new Map(all.map((p) => [p.value.toLowerCase(), p])).values()].slice(0, MOST);
  });

  function onkeydown(e: KeyboardEvent): void {
    if (composing(e)) return;
    const n = options.length + 1;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') at = ((at + 1 + (e.key === 'ArrowDown' ? 1 : -1) + n) % n) - 1;
    else if (e.key === 'Enter') onpick(options[at]?.value ?? typed);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<div class="find">
  <Icon name="user" size={16} />
  <input bind:value={text} data-autofocus placeholder={t('search.nameOrAddress')} aria-label={field === 'from' ? t('search.from') : t('search.to')} autocomplete="off" autocapitalize="off" spellcheck="false"
    role="combobox" aria-expanded={options.length > 0} aria-controls="{id}-list" aria-autocomplete="list" aria-activedescendant={at >= 0 ? `${id}-${at}` : undefined}
    onfocus={(e) => e.currentTarget.select()} oninput={ask} {onkeydown} />
</div>
<div class="options scroll" role="listbox" id="{id}-list" aria-label={t('search.people')}>
  {#each options as p, i (p.value)}
    <button type="button" role="option" id="{id}-{i}" aria-selected={i === at} tabindex="-1" class={{ at: i === at }} onpointermove={() => (at = i)} onclick={() => onpick(p.value)}>
      <span class="name ellipsis" dir="auto">{visible(p.name || p.email)}</span>{#if p.name && p.email}<small class="ellipsis">{p.email}</small>{/if}
    </button>
  {/each}
</div>
{#if value}
  <hr />
  <button type="button" onclick={() => onpick('')}><Icon name="close" size={16} />{field === 'from' ? t('search.fromAnybody') : t('search.toAnybody')}</button>
{/if}

<style>
  .find { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; padding: 0 10px; border-bottom: 1px solid var(--line); color: var(--text-3); }
  input { flex: 1; min-width: 0; height: 38px; border: 0; background: none; color: var(--text); }
  input:focus-visible { outline: none; }
  .options { width: 300px; max-width: 100%; max-height: 320px; }
  button { display: flex; align-items: center; gap: 10px; width: 100%; height: 34px; padding: 0 12px; border-radius: var(--r-1); text-align: start; }
  .at, hr + button:hover { background: var(--hover); }
  .name { flex: 0 1 auto; }
  small { flex: 0 1 auto; font-size: 12.5px; color: var(--text-3); }
  hr { height: 1px; margin: 6px 0; border: 0; background: var(--line); }
</style>
