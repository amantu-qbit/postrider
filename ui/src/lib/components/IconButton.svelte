<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons.gen';

  interface Props {
    icon: IconName;
    /** Read aloud, and shown as a tooltip. */
    label: string;
    /** Shown in the tooltip. */
    keys?: string;
    onclick?: (e: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
    size?: number;
    small?: boolean;
    disabled?: boolean;
    pressed?: boolean;
    expanded?: boolean;
    /** What it opens, where `expanded` says whether it is open. */
    popup?: 'menu' | 'dialog';
    fill?: boolean;
    spin?: boolean;
    /** `-1` where the keyboard gets here in another way. */
    tabindex?: number;
    children?: Snippet;
  }
  let { icon, label, keys, onclick, size, small = false, disabled = false, pressed, expanded, popup = 'menu', fill = false, spin = false, tabindex, children }: Props = $props();
</script>

<button type="button" class={{ small, spin }} {disabled} {tabindex} {onclick} aria-label={label} aria-pressed={pressed} aria-expanded={expanded}
  aria-haspopup={expanded === undefined ? undefined : popup} title={keys ? `${label} (${keys})` : label}>
  <Icon name={icon} size={size ?? (small ? 18 : 20)} {fill} />
  {@render children?.()}
</button>

<style>
  button {
    display: inline-flex; align-items: center; justify-content: center; gap: 2px;
    min-width: 36px; height: 36px; padding: 0 8px; border-radius: var(--r-2); color: var(--text-2); flex: none;
    transition: background-color 0.12s var(--ease);
  }
  .small { min-width: 30px; height: 30px; padding: 0 6px; border-radius: var(--r-2); }
  button:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  button:active:not(:disabled) { background: var(--press); }
  button[aria-pressed='true'] { background: var(--soft); color: var(--on-soft); }
  button[aria-expanded='true'] { background: var(--press); color: var(--text); }
  button:disabled { opacity: 0.38; }
  .spin :global(svg) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
