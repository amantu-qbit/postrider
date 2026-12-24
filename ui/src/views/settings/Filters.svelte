<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // The filters in the order in which they run. The form for one of them takes the place of the list.
  import Empty from '$lib/components/form/Empty.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Sortable from '$lib/components/form/Sortable.svelte';
  import Switch from '$lib/components/form/Switch.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, type Rule } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { applying, drafted } from '$lib/state/filters.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { nameOf } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { conditions, describeDeed, sentence, suitsOlderMail } from '$lib/util/rule';
  import { tick, untrack } from 'svelte';
  import Editor from './filters/Editor.svelte';

  // Again after one was applied to older mail: its note tells what was left out.
  const rules = loaded(() => (void applying.rounds, rpc('rules.list', {})));
  const list = $derived(rules.value ?? []);
  let editing = $state.raw<Rule | null>(null);
  /** Saved just now, so its effect on mail that is already here can be offered. */
  let fresh = $state.raw<Rule | null>(null);
  let page = $state<HTMLElement>();

  function edit(rule: Rule): void {
    fresh = null;
    editing = rule;
    page?.closest('.scroll')?.scrollTo({ top: 0 });
  }
  const create = (query = '') => edit({ id: 0, name: '', enabled: true, account_id: app.multi ? null : (app.active[0]?.id ?? null), query, actions: [], stop: false, position: list.length, on_server: false, server_note: null });

  // “Filter mail like this” leads here with a query, also while this page is open already.
  $effect(() => {
    if (drafted.query === null) return;
    untrack(() => {
      const query = drafted.query!;
      drafted.query = null;
      const go = () => { editing = null; void tick().then(() => create(query)); };
      if (router.hold) void router.hold().then((yes) => { if (yes) go(); });
      else go();
    });
  });

  function saved(rule: Rule): void {
    rules.value = [...list.filter((r) => r.id !== rule.id), rule].sort((a, b) => a.position - b.position);
    fresh = rule.enabled && suitsOlderMail(rule.actions) ? rule : null;
    void rules.load();
  }
  function closed(): void {
    const id = editing?.id;
    editing = null;
    void tick().then(() => page?.querySelector<HTMLElement>(fresh ? '.offer button' : id ? `[data-rule="${id}"] .words` : '.new')?.focus());
  }

  /** Changes that are shown already and still on their way. What the engine knows until then would show the list as it was. */
  let changing = 0;
  async function change(work: Promise<unknown>): Promise<void> {
    changing++;
    try { await work; } catch (e) { toasts.error(e); }
    if (--changing === 0) await rules.load();
  }
  // It has reached the server, or cannot, or somebody has changed it on another computer.
  $effect(() => app.on((e) => { if (e.type === 'settings_changed' && changing === 0) void rules.load(); }));

  function toggle(rule: Rule, enabled: boolean): Promise<void> {
    rules.value = list.map((r) => (r.id === rule.id ? { ...r, enabled } : r));
    return change(rpc('rules.save', { ...rule, enabled }));
  }
  function sort(rule_ids: number[]): Promise<void> {
    const by = new Map(list.map((r) => [r.id, r]));
    rules.value = rule_ids.flatMap((id, position) => { const r = by.get(id); return r ? [{ ...r, position }] : []; });
    return change(rpc('rules.reorder', { rule_ids }));
  }
  function remove(rule: Rule): Promise<void> {
    const order = list.map((r) => r.id);
    rules.value = list.filter((r) => r.id !== rule.id);
    if (fresh?.id === rule.id) fresh = null;
    return change(offerUndo(rpc('rules.delete', { rule_id: rule.id }), t('filters.filterNameDeleted', { name: rule.name }), () => restore(rule, order), t('filters.filterNameIsBack', { name: rule.name })));
  }
  /** Under its old number. Meanwhile the others have taken its place, or have been moved. */
  async function restore(rule: Rule, order: number[]): Promise<void> {
    const { id } = await rpc('rules.save', rule);
    const now = (await rpc('rules.list', {})).map((r) => r.id).filter((other) => other !== id);
    const before = order.slice(0, order.indexOf(rule.id)).filter((other) => now.includes(other)).at(-1);
    now.splice(before === undefined ? 0 : now.indexOf(before) + 1, 0, id);
    await rpc('rules.reorder', { rule_ids: now });
    await rules.load();
  }

  async function run(rule: Rule): Promise<void> {
    await applying.start(rule);
    if (fresh?.id === rule.id) fresh = null;
  }
  function more(rule: Rule, anchor: Element): void {
    const no = !suitsOlderMail(rule.actions) ? t('filters.whatItDoesOnlyMakesSense') : applying.running !== null ? t('filters.aFilterIsBeingApplied') : undefined;
    floating.openMenu(anchor, t('filters.moreForName', { name: rule.name }), [
      { label: t('common.edit'), icon: 'edit', run: () => edit(rule) },
      { label: t('filters.applyToMailThatIsAlready'), icon: 'refresh', disabled: no !== undefined, hint: no, run: () => void run(rule) },
      { label: t('filters.duplicate'), icon: 'copy', run: () => edit({ ...rule, id: 0, name: '', position: list.length, on_server: false, server_note: null }) },
      'separator',
      { label: t('common.delete'), icon: 'trash', danger: true, run: () => void remove(rule) },
    ], 'end');
  }

  const box = (id: number) => { const m = app.mailboxById.get(id); return m ? nameOf(m) : t('filters.noLongerExists'); };
  const account = (rule: Rule) => (rule.account_id === null ? t('common.allAccounts') : app.accountById.get(rule.account_id)?.name);
</script>

{#snippet b(text: string)}<b>{text}</b>{/snippet}

<div bind:this={page}>
  {#if editing}
    {#key editing}<Editor rule={editing} onsaved={saved} onclose={closed} />{/key}
  {:else}
    <div class="top">
      <p><T k="filters.filtersDealWithNewMailAs" {b} /></p>
      <button type="button" class="btn new" onclick={() => create()}><Icon name="plus" size={17} />{t('filters.newFilter')}</button>
    </div>
    {#if fresh}
      <div class="offer">
        <Notice icon="check" tone="info">{t('filters.nameIsSavedAndLooksAt', { name: fresh.name })}
          {#snippet actions()}
            <button type="button" disabled={applying.running !== null} onclick={() => run(fresh!)}>{applying.running === fresh?.id ? t('filters.applying') : t('filters.applyToMailThatIsAlready')}</button>
            <button type="button" onclick={() => (fresh = null)}>{t('common.close')}</button>
          {/snippet}
        </Notice>
      </div>
    {/if}
    <LoadError what={t('filters.yourFilters')} of={rules} />
    {#if rules.value?.length === 0}
      <Empty icon="filter"><p>{t('filters.thereAreNoFiltersYet')}</p></Empty>
    {:else if rules.value}
      <Sortable label={t('filters.filtersInTheOrderInWhich')} items={list} key={(r) => r.id} name={(r) => r.name} onsort={sort}>
        {#snippet row(rule: Rule)}
          {const asks = $derived(conditions(rule.query))}
          {const to = $derived(rule.actions.flatMap((a) => (a.type === 'forward' ? [a.to] : [])))}
          {const does = $derived(rule.actions.filter((a) => a.type !== 'forward').map((a) => describeDeed(a, box)))}
          <div class={['rule', { off: !rule.enabled }]} data-rule={rule.id}>
            <button type="button" class="words" onclick={() => edit(rule)} title={t('filters.editThisFilter')}>
              <b>{rule.name}</b>
              {#if asks && sentence(asks) !== rule.name}<span>{sentence(asks)}</span>{:else if !asks && rule.query !== rule.name}<code>{rule.query}</code>{/if}
              {#if does.length}<span class="does">{sentence(does)}</span>{/if}
              {#if rule.stop}<span>{t('filters.theFiltersBelowAreSkippedFor')}</span>{/if}
            </button>
            {#if to.length}
              <Notice icon="warning" tone="warn"><T k="filters.sendsACopyToIfYou" values={{ names: to.join(', ') }} {b} /></Notice>
            {/if}
            <p class="where">
              {#if app.accounts.length > 1 && account(rule)}<span>{account(rule)}</span>{/if}
              {#if !rule.enabled}<span>{t('filters.switchedOff')}</span>{:else if rule.on_server}<span>{t('filters.runsOnTheServerEvenWhile')}</span>{/if}
              {#if applying.running === rule.id}<span>{t('filters.beingAppliedToMailThatIs')}</span>{/if}
            </p>
            {#if rule.server_note}<p class="note">{engine(rule.server_note)}</p>{/if}
          </div>
          <div class="tools">
            <Switch label={t('filters.useName', { name: rule.name })} checked={rule.enabled} onchange={(on) => toggle(rule, on)} />
            <IconButton icon="more" label={t('filters.moreForName', { name: rule.name })} onclick={(e) => more(rule, e.currentTarget)} />
          </div>
        {/snippet}
      </Sortable>
    {/if}
  {/if}
</div>

<style>
  .top { display: flex; align-items: flex-start; justify-content: space-between; gap: 24px; margin-bottom: 14px; }
  .top p { max-width: 62ch; color: var(--text-2); }
  .top b { font-weight: 600; color: var(--text); }
  .top .btn { flex: none; }
  .rule { flex: 1; min-width: 0; padding: 8px 0 12px; }
  .rule :global(.notice) { margin-block: 2px 6px; margin-inline: 8px 0; }
  .words { display: grid; gap: 1px; width: 100%; padding: 4px 8px; border-radius: var(--r-1); text-align: start; color: var(--text-2); overflow-wrap: anywhere; }
  .words:hover { background: var(--hover); }
  .words b { color: var(--text); font-weight: 600; }
  .does { color: var(--text); }
  code { font-family: var(--mono); font-size: 12.5px; }
  .where, .note { padding: 2px 8px 0; font-size: 12.5px; color: var(--text-3); overflow-wrap: anywhere; }
  .where:empty { display: none; }
  .where span + span::before { content: '· '; }
  .off .words, .off .words b, .off .does { color: var(--text-3); }
  .tools { display: flex; align-items: center; gap: 6px; flex: none; padding-top: 9px; }
  @media (max-width: 820px) { .top { flex-wrap: wrap; gap: 10px; } }
</style>
