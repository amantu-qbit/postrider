<script lang="ts">
  // One of our colours. One that came from elsewhere stays among the choices.
  import { colorName, labelColors } from '$lib/state/mailboxes';
  import Icon from '../Icon.svelte';

  interface Props { label?: string; labelledby?: string; value: string; /** Having none is a choice as well: an empty string. */ optional?: boolean; disabled?: boolean; onchange: (color: string) => void }
  let { label, labelledby, value, optional = false, disabled = false, onchange }: Props = $props();
  const group = $props.id();

  const own = $derived(value === '' || labelColors.includes(value.toLowerCase()) ? [] : [value]);
  const all = $derived([...(optional ? [''] : []), ...own, ...labelColors]);
</script>

<div role="radiogroup" aria-label={label} aria-labelledby={labelledby}>
  {#each all as c (c)}
    {const on = $derived(c.toLowerCase() === value.toLowerCase())}
    <label title={colorName(c)} class={{ none: c === '' }} style={c ? `background:${c}` : undefined}><input type="radio" class="visually-hidden" name={group} aria-label={colorName(c)} checked={on} {disabled} onchange={() => onchange(c)} />{#if on}<Icon name="check" size={14} />{/if}</label>
  {/each}
</div>

<style>
  div { display: flex; flex-wrap: wrap; gap: 8px; }
  label { position: relative; display: grid; place-items: center; width: 24px; height: 24px; border-radius: 50%; color: #fff; }
  .none { border: 1.5px solid var(--line-2); color: var(--text-2); }
  label:hover { box-shadow: 0 0 0 2px var(--surface), 0 0 0 4px var(--line-2); }
  label:has(:checked) { box-shadow: 0 0 0 2px var(--surface), 0 0 0 4px var(--text-3); }
  label:has(:focus-visible) { box-shadow: none; outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
