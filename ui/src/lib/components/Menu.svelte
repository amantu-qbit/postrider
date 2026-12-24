<script lang="ts" module>
  import type { IconName } from './icons.gen';
  export type MenuItem =
    /** `checked`: whether it is switched on. `chosen`: whether it is the one of several that counts. */
    | { label: string; icon?: IconName; color?: string; run: () => void; keys?: string; checked?: boolean; chosen?: boolean; disabled?: boolean; danger?: boolean; hint?: string }
    | 'separator'
    | { heading: string };
</script>

<script lang="ts">
  import Icon from './Icon.svelte';
  import Popover, { type Anchor } from './Popover.svelte';

  interface Props { anchor: Anchor; items: MenuItem[]; label: string; onclose: () => void; align?: 'start' | 'end'; side?: 'below' | 'above' }
  let { anchor, items, label, onclose, align, side }: Props = $props();
  const mark = (i: MenuItem): boolean | undefined => (typeof i === 'object' && 'run' in i ? (i.checked ?? i.chosen) : undefined);
  const checkable = $derived(items.some((i) => mark(i) !== undefined));
</script>

<Popover {anchor} {onclose} {align} {side} {label} role="menu">
  {#each items as item, i (i)}
    {#if item === 'separator'}
      <hr />
    {:else if 'heading' in item}
      <div class="heading">{item.heading}</div>
    {:else}
      <button type="button" role={item.checked !== undefined ? 'menuitemcheckbox' : item.chosen !== undefined ? 'menuitemradio' : 'menuitem'} aria-checked={mark(item)} aria-disabled={item.disabled}
        class={{ danger: item.danger }} onclick={() => { if (!item.disabled) { onclose(); item.run(); } }} onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })}>
        {#if checkable}<span class="check">{#if mark(item)}<Icon name="check" size={16} />{/if}</span>{/if}
        {#if item.color}<span class="dot" style="background:{item.color}"></span>{:else if item.icon}<Icon name={item.icon} size={18} />{/if}
        <span class="label ellipsis">{item.label}{#if item.hint}<small>{item.hint}</small>{/if}</span>
        {#if item.keys}<kbd>{item.keys}</kbd>{/if}
      </button>
    {/if}
  {/each}
</Popover>

<style>
  button {
    display: flex; align-items: center; gap: 12px; width: 100%; min-height: 34px; padding: 5px 12px; border-radius: var(--r-1); text-align: start;
  }
  button > :global(svg) { color: var(--text-2); }
  button:focus, button:focus-visible { background: var(--hover); outline: none; }
  button[aria-disabled='true'] { opacity: 0.45; }
  .danger, .danger > :global(svg) { color: var(--danger); }
  .label { flex: 1; }
  small { display: block; color: var(--text-3); font-size: 12px; }
  .check { width: 16px; color: var(--accent); }
  .dot { width: 10px; height: 10px; border-radius: 50%; margin: 0 4px; flex: none; }
  kbd { font: inherit; font-size: 12px; color: var(--text-3); margin-inline-start: 16px; }
  hr { height: 1px; border: 0; margin: 6px 0; background: var(--line); }
  .heading { padding: 6px 12px 4px; font-size: 12px; font-weight: 600; color: var(--text-3); }
</style>
