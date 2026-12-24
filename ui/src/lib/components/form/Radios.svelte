<script lang="ts" generics="T extends string | number">
  // Options that need a sentence each to be understood.
  interface Props { label?: string; labelledby?: string; value: T; options: readonly { value: T; label: string; hint?: string }[]; disabled?: boolean; onchange: (value: T) => void }
  let { label, labelledby, value, options, disabled = false, onchange }: Props = $props();
  const name = $props.id();
</script>

<div role="radiogroup" aria-label={label} aria-labelledby={labelledby} class={{ disabled }}>
  {#each options as o (o.value)}
    <label>
      <input type="radio" {name} checked={o.value === value} {disabled} aria-labelledby="{name}-{o.value}" aria-describedby={o.hint ? `${name}-${o.value}-hint` : undefined} onchange={() => onchange(o.value)} />
      <span><span id="{name}-{o.value}">{o.label}</span>{#if o.hint}<small id="{name}-{o.value}-hint">{o.hint}</small>{/if}</span>
    </label>
  {/each}
</div>

<style>
  div { display: grid; gap: 2px; width: 100%; margin: 0 -10px; }
  label { display: flex; align-items: flex-start; gap: 11px; padding: 7px 10px; border-radius: var(--r-1); }
  div:not(.disabled) label:hover { background: var(--hover); }
  input { flex: none; width: 16px; height: 16px; margin: 2px 0 0; accent-color: var(--fill); }
  span { max-width: 68ch; }
  small { display: block; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .disabled { opacity: 0.6; }
</style>
