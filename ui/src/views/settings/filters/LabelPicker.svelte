<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Choosing a label for a filter. Some people have hundreds, so typing a part of the name finds it.
  import Icon from '$lib/components/Icon.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import type { Account, Mailbox } from '$lib/ipc/client';
  import { labelsOf } from '$lib/state/actions.svelte';
  import { createMailbox } from '$lib/state/mailboxes';
  import { pathOf } from '$lib/state/nav';
  import { composing } from '$lib/util/events';
  import { tick } from 'svelte';

  interface Props {
    anchor: Element;
    /** Whose labels can be chosen. */
    accounts: readonly Account[];
    /** Those that have been chosen already. */
    chosen: readonly number[];
    onpick: (label: Mailbox) => void;
    onclose: () => void;
  }
  let { anchor, accounts, chosen, onpick, onclose }: Props = $props();
  const id = $props.id();

  let typed = $state('');
  let at = $state(0);
  let options = $state<HTMLElement>();
  const wanted = $derived(typed.trim().toLowerCase());
  const found = $derived(accounts.flatMap((a) => labelsOf(a.id, wanted !== '').filter((l) => !chosen.includes(l.id)).map((l) => ({ label: l, path: pathOf(l), account: a })))
    .filter((o) => o.path.toLowerCase().includes(wanted)));
  /** Where a new label goes has to be clear. */
  const home = $derived(accounts.length === 1 && accounts[0]!.caps.create_mailboxes && !found.some((o) => o.path.toLowerCase() === wanted) ? accounts[0]! : null);
  const last = $derived(found.length + (home ? 1 : 0) - 1);

  function pick(label: Mailbox): void {
    onclose();
    onpick(label);
  }
  async function create(a: Account): Promise<void> {
    const name = typed.trim();
    onclose();
    const made = await createMailbox(a.id, 'label', undefined, name);
    if (made) onpick(made);
  }
  async function onkeydown(e: KeyboardEvent): Promise<void> {
    if (composing(e)) return;
    const to = { ArrowDown: at < last ? at + 1 : 0, ArrowUp: at > 0 ? at - 1 : last }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      at = Math.max(0, to);
      await tick();
      options?.querySelector('.at')?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const o = found[at];
      if (o) pick(o.label);
      else if (home) void create(home);
    }
  }
</script>

<Popover {anchor} {onclose} label={t('filters.addALabel')}>
  <div class="find">
    <Icon name="search" size={16} />
    <input bind:value={typed} data-autofocus placeholder={t('filters.findALabel')} aria-label={t('filters.findALabel')} role="combobox" aria-expanded="true" aria-controls="{id}-options" aria-autocomplete="list" aria-activedescendant={last < 0 ? undefined : `${id}-${at}`}
      autocomplete="off" autocapitalize="off" spellcheck="false" oninput={() => (at = 0)} {onkeydown} />
  </div>
  <div bind:this={options} id="{id}-options" class="options scroll" role="listbox" aria-label={t('action.labels')}>
    {#each found as o, i (o.label.id)}
      {#if accounts.length > 1 && o.account !== found[i - 1]?.account}<div class="heading" role="presentation">{o.account.name}</div>{/if}
      <button type="button" id="{id}-{i}" role="option" aria-selected={i === at} class={{ at: i === at }} tabindex="-1" onpointermove={() => (at = i)} onclick={() => pick(o.label)}>
        <span class="dot" style:background={o.label.color ?? 'var(--text-3)'}></span>
        <span class="name"><span class="ellipsis">{o.label.name}</span>{#if o.path !== o.label.name}{' '}<small class="ellipsis">{t('filters.inPath', { path: o.path.split(' / ').slice(0, -1).join(' / ') })}</small>{/if}</span>
      </button>
    {:else}
      {#if !home}<p>{wanted ? t('filters.noLabelIsCalledLikeThat') : chosen.length ? t('filters.thereAreNoMoreLabels') : t('filters.thereAreNoLabelsYet')}</p>{/if}
    {/each}
    {#if home}
      <button type="button" id="{id}-{found.length}" role="option" aria-selected={at === found.length} class={['new', { at: at === found.length }]} tabindex="-1" onpointermove={() => (at = found.length)} onclick={() => create(home)}>
        <Icon name="plus" size={16} /><span class="ellipsis">{typed.trim() ? t('filters.newLabelTyped', { typed: typed.trim() }) : t('filters.newLabel')}</span></button>
    {/if}
  </div>
</Popover>

<style>
  .find { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; padding: 0 10px; border-bottom: 1px solid var(--line); color: var(--text-3); }
  input { flex: 1; min-width: 0; height: 38px; border: 0; background: none; color: var(--text); }
  input:focus-visible { outline: none; }
  .options { width: 300px; max-height: 320px; }
  .heading { padding: 8px 12px 4px; font-size: 12px; font-weight: 600; color: var(--text-3); }
  button { display: flex; align-items: center; gap: 12px; width: 100%; min-height: 34px; padding: 5px 12px; border-radius: var(--r-1); text-align: start; }
  .at { background: var(--hover); }
  .dot { flex: none; width: 10px; height: 10px; border-radius: 3px; }
  .name { display: grid; flex: 1; min-width: 0; line-height: 1.3; }
  small { font-size: 12px; color: var(--text-3); }
  .new { color: var(--accent); }
  p { padding: 10px 12px; color: var(--text-2); }
</style>
