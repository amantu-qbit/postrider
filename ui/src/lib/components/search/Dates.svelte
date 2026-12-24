<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The time a search is about.
  import { spans, same, type When } from '$lib/util/when';
  import { untrack } from 'svelte';
  import Icon from '../Icon.svelte';

  let { when, onpick }: { when: When; onpick: (when: When) => void } = $props();

  const listed = $derived(spans.some((s) => same(s.when, when)));
  let days = $state(untrack(() => ({ after: when.after, before: when.before })));
  let custom = $state(untrack(() => !!(when.after || when.before)));
  const wrong = $derived(days.after !== '' && days.before !== '' && days.after > days.before);

  function onkeydown(e: KeyboardEvent & { currentTarget: HTMLElement }): void {
    const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!by) return;
    e.preventDefault();
    const items = [...e.currentTarget.querySelectorAll('button')];
    items[(items.indexOf(document.activeElement as HTMLButtonElement) + by + items.length) % items.length]?.focus();
  }
</script>

<div role="listbox" aria-label={t('search.date')} tabindex="-1" {onkeydown}>
  {#each spans as s (s.label)}
    {const on = $derived(same(s.when, when))}
    <button type="button" role="option" aria-selected={on} data-autofocus={on || undefined} onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })} onclick={() => onpick(s.when)}>
      <span class="check">{#if on}<Icon name="check" size={16} />{/if}</span>{s.label}
    </button>
  {/each}
  <button type="button" role="option" aria-selected={!listed} onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })} onclick={() => (custom = !custom)}>
    <span class="check">{#if !listed}<Icon name="check" size={16} />{/if}</span>{t('search.betweenTwoDays')}<span class="end"><Icon name={custom ? 'up' : 'down'} size={15} /></span>
  </button>
</div>
{#if custom}
  <form onsubmit={(e) => { e.preventDefault(); if (!wrong) onpick({ within: '', older: '', ...days }); }}>
    <label>{t('search.firstDay')} <input class="field" type="date" bind:value={days.after} /></label>
    <label>{t('search.lastDay')} <input class="field" type="date" bind:value={days.before} aria-invalid={wrong} /></label>
    <button type="submit" class="btn primary" disabled={wrong || (!days.after && !days.before)}>{t('common.search')}</button>
  </form>
{/if}

<style>
  [role='option'] { display: flex; align-items: center; gap: 10px; width: 100%; min-width: 230px; min-height: 34px; padding: 0 12px; border-radius: var(--r-1); text-align: start; }
  [role='option']:focus { background: var(--hover); outline: none; }
  .check { width: 16px; height: 16px; color: var(--accent); }
  .end { margin-inline-start: auto; color: var(--text-3); }
  form { display: grid; gap: 8px; margin-top: 6px; padding: 10px 12px 6px; border-top: 1px solid var(--line); }
  label { display: grid; grid-template-columns: 70px 1fr; align-items: center; gap: 10px; color: var(--text-2); }
  .btn { justify-self: end; }
</style>
