<script lang="ts" generics="T extends string | number">
  // A few options that are all worth seeing.
  import type { IconName } from '../icons.gen';
  import Icon from '../Icon.svelte';

  interface Props { label?: string; labelledby?: string; value: T; options: readonly { value: T; label: string; icon?: IconName }[]; disabled?: boolean; onchange: (value: T) => void }
  let { label, labelledby, value, options, disabled = false, onchange }: Props = $props();
  const name = $props.id();
</script>

<div role="radiogroup" aria-label={label} aria-labelledby={labelledby} class={{ disabled }}>
  {#each options as o (o.value)}
    <label class={{ on: o.value === value }}>
      <input type="radio" class="visually-hidden" {name} checked={o.value === value} {disabled} onchange={() => onchange(o.value)} />
      {#if o.icon}<Icon name={o.icon} size={16} />{/if}{o.label}
    </label>
  {/each}
</div>

<style>
  div { display: inline-flex; flex-wrap: wrap; padding: 3px; border-radius: var(--r-2); background: var(--sunken); }
  label { position: relative; display: flex; align-items: center; gap: 7px; min-height: 28px; padding: 0 12px; border-radius: var(--r-1); color: var(--text-2); white-space: nowrap; }
  label:hover:not(.on) { color: var(--text); }
  .on { background: var(--surface); color: var(--text); font-weight: 600; box-shadow: var(--shadow-1); }
  label:has(:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  .disabled { opacity: 0.5; }
</style>
