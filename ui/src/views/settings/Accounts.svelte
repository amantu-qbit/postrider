<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import Empty from '$lib/components/form/Empty.svelte';
  import Sortable from '$lib/components/form/Sortable.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { rpc } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { mayClose } from '$lib/state/unsaved.svelte';
  import AccountCard from './accounts/AccountCard.svelte';

  /** The account whose details are open. A single one has nothing beside it that they could be in the way of. */
  let open = $state(app.accounts.length === 1 ? app.accounts[0]!.id : null);
  async function toggle(id: number): Promise<void> {
    if (await mayClose()) open = open === id ? null : id;
  }

  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });

  // Until it is saved the page keeps the order that was asked for, and more moves in the meantime only change the goal.
  let order = $state.raw<readonly number[] | null>(null);
  let saving = false;
  const accounts = $derived(order === null ? app.accounts : order.flatMap((id) => app.accountById.get(id) ?? []));
  async function sort(ids: number[]): Promise<void> {
    order = ids;
    if (saving) return;
    saving = true;
    try {
      for (let done: readonly number[] = []; done !== order; ) {
        done = order;
        await rpc('accounts.reorder', { account_ids: [...done] });
      }
    } catch (e) {
      toasts.error(e);
    }
    await app.reload().catch(() => {});
    saving = false;
    order = null;
  }
</script>

{#snippet add(first: boolean)}
  <button type="button" class={['btn', { primary: first }]} onclick={() => router.go({ page: 'add_account' })}><Icon name="plus" size={16} />{t('accounts.addAccount')}</button>
{/snippet}

{#if app.accounts.length === 0}
  <Empty icon="user"><p>{t('accounts.thereIsNoAccountYetAdd')}</p>{@render add(true)}</Empty>
{:else}
  <div class="top"><p>{app.accounts.length > 1 ? t('accounts.theSidebarShowsThemInThis') : ''}</p>{@render add(false)}</div>
  <Sortable cards label={t('accounts.accounts')} items={accounts} key={(a) => a.id} name={(a) => a.name} fixed={accounts.some((a) => a.id === open)} onsort={sort}>
    {#snippet row(a)}<div class="card"><AccountCard account={a} open={open === a.id} {now} ontoggle={() => toggle(a.id)} /></div>{/snippet}
  </Sortable>
{/if}

<style>
  .top { display: flex; align-items: center; justify-content: space-between; gap: 16px; margin: -6px 0 14px; color: var(--text-2); }
  .card { flex: 1; min-width: 0; }
</style>
