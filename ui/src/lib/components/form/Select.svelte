<script lang="ts" generics="T extends string | number">
  // The system's own select: it works with every keyboard, screen reader and window size.
  import { tick } from 'svelte';
  import Icon from '../Icon.svelte';

  interface Option { value: T; label: string; disabled?: boolean }
  interface Props {
    id?: string; label?: string; value: T; options: readonly Option[];
    /** Further options under headings. */
    groups?: readonly { label: string; options: readonly Option[] }[];
    disabled?: boolean;
    /** As wide as the place it is in, like a field for text. */
    wide?: boolean;
    /** Something is wrong with the choice, and the element with this id says what. */
    invalid?: boolean; describedby?: string;
    onchange: (value: T) => void;
  }
  let { id, label, value, options, groups = [], disabled = false, wide = false, invalid = false, describedby, onchange }: Props = $props();
  const all = $derived([...options, ...groups.flatMap((g) => g.options)]);

  async function choose(select: HTMLSelectElement): Promise<void> {
    const o = all.find((x) => String(x.value) === select.value);
    if (o) onchange(o.value);
    // The page decides whether that is taken. The browser must not go on showing a choice that was not.
    await tick();
    select.value = String(value);
  }
</script>

<span class={['select', { wide }]}>
  <select {id} aria-label={label} {disabled} aria-invalid={invalid ? 'true' : undefined} aria-describedby={describedby} value={String(value)} onchange={(e) => void choose(e.currentTarget)}>
    {#each options as o (o.value)}<option value={String(o.value)} disabled={o.disabled}>{o.label}</option>{/each}
    {#each groups as g (g.label)}<optgroup label={g.label}>{#each g.options as o (o.value)}<option value={String(o.value)} disabled={o.disabled}>{o.label}</option>{/each}</optgroup>{/each}
  </select>
  <Icon name="down" size={15} />
</span>

<style>
  .select { position: relative; display: inline-flex; align-items: center; max-width: 100%; }
  select { appearance: none; min-height: 34px; max-width: 320px; padding-block: 0; padding-inline: 12px 34px; border: 1px solid var(--line-3); border-radius: var(--r-2); background: var(--surface); text-overflow: ellipsis; }
  .wide select { width: 100%; max-width: none; min-height: 36px; }
  select:hover:not(:disabled) { background: var(--hover); }
  select:disabled { opacity: 0.5; }
  select[aria-invalid='true'] { border-color: var(--danger); }
  option { background: var(--raised); color: var(--text); }
  .select > :global(svg) { position: absolute; inset-inline-end: 11px; color: var(--text-3); pointer-events: none; }
</style>
