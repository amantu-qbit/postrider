<script lang="ts">
  import { along, t } from '$lib/i18n/i18n.svelte';
  import type { Category } from '$lib/ipc/client';
  import { act, dragged } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { categories } from '$lib/state/nav';
  import { INBOX, router } from '$lib/state/router.svelte';
  import { count } from '$lib/util/format';
  import Icon from './Icon.svelte';

  let { account, current }: { account: number | null; current: Category } = $props();

  /** How many are unread in a tab, and who wrote them. */
  function news(category: Category): { unread: number; senders: string } {
    const mine = app.tabs.filter((t) => t.category === category && (account === null ? app.accountById.get(t.account_id)?.enabled : t.account_id === account));
    return { unread: mine.reduce((n, t) => n + t.unread, 0), senders: [...new Set(mine.flatMap((t) => t.senders))].slice(0, 3).join(', ') };
  }

  let over = $state<Category | null>(null);
  const open = (category: Category) => router.openView({ ...INBOX, account_id: account, category });
  function onkeydown(e: KeyboardEvent): void {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    e.preventDefault();
    e.stopPropagation();
    const at = categories.findIndex((c) => c.id === current);
    const next = categories[(at + (along(e.key) === 'ArrowRight' ? 1 : -1) + categories.length) % categories.length]!;
    open(next.id);
    (e.currentTarget as HTMLElement).querySelector<HTMLElement>(`[data-tab=${next.id}]`)?.focus();
  }
</script>

<div class="tabs" role="tablist" aria-label={t('list.inboxCategories')} tabindex="-1" {onkeydown}>
  {#each categories as c (c.id)}
    {const fresh = $derived(news(c.id))}
    {const some = $derived(fresh.unread > 0 && c.id !== current)}
    <button type="button" role="tab" data-tab={c.id} title={some ? t('list.tabUnread', { tab: c.label, count: fresh.unread }) : c.label} aria-selected={c.id === current} tabindex={c.id === current ? 0 : -1} class={{ current: c.id === current, over: over === c.id }} onclick={() => open(c.id)}
      ondragover={(e) => { if (dragged.over(e)) { e.preventDefault(); over = c.id; } }} ondragleave={(e) => { if (dragged.left(e)) over = null; }}
      ondrop={(e) => { over = null; if (dragged.over(e) && dragged.target) { e.preventDefault(); void act({ type: 'set_category', category: c.id, always: false }, dragged.target); } }}>
      <Icon name={c.icon} size={18} />
      <span class="text">
        <span class="name">{c.label}</span>
        {#if some}<span class="badge num">{fresh.unread > 99 ? '99+' : count(fresh.unread)}</span><small class="ellipsis" dir="auto">{fresh.senders}</small>{/if}
      </span>
    </button>
  {/each}
</div>

<style>
  .tabs { display: flex; flex: none; height: 50px; border-bottom: 1px solid var(--line); overflow: auto hidden; scrollbar-width: none; }
  .tabs:focus-visible { outline: none; }
  button { position: relative; flex: 0 1 220px; min-width: min-content; display: flex; align-items: center; gap: 14px; padding: 0 16px; color: var(--text-2); text-align: start; }
  button:hover { background: var(--hover); }
  button:focus-visible { outline-offset: -3px; }
  .current { color: var(--accent); }
  .current::after { content: ''; position: absolute; inset: auto 12px 0; height: 3px; border-radius: 3px 3px 0 0; background: var(--accent); }
  .over { background: var(--soft); }
  /* Never narrower than the name and the number. The senders below take what there is. */
  .text { flex: 1; min-width: min-content; display: grid; grid-template-columns: auto minmax(max-content, 1fr); align-items: center; column-gap: 8px; line-height: 1.25; }
  .name { font-weight: 600; white-space: nowrap; }
  small { grid-column: 1 / 3; width: 0; min-width: 100%; font-size: 11.5px; color: var(--text-3); }
  .badge { justify-self: start; padding: 0 6px; border-radius: 8px; background: var(--accent); color: var(--on-accent); font-size: 11px; line-height: 16px; }
  /* The names of all five and their numbers. */
  @container list (max-width: 900px) {
    button { flex: 1 0 auto; justify-content: center; padding: 0 8px; }
    .text { flex: none; }
    button > :global(svg), small { display: none; }
  }
  /* Signs with a number at the corner, and the name of the one that is open. */
  @container list (max-width: 600px) {
    button { flex: 1 0 40px; min-width: 0; gap: 8px; }
    button > :global(svg) { display: block; }
    .current { flex: 0 0 auto; padding: 0 12px; }
    button:not(.current) .text { position: absolute; top: 7px; inset-inline-start: calc(50% + 1px); display: block; }
    button:not(.current) .name { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
    .badge { display: block; padding: 0 5px; font-size: 10.5px; line-height: 15px; }
  }
</style>
