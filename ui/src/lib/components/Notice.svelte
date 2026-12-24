<script lang="ts">
  // A strip above a message or a form: something to know, and what can be done about it.
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons.gen';

  let { icon, tone = 'plain', children, actions }: { icon: IconName; tone?: 'plain' | 'info' | 'warn' | 'danger'; children: Snippet; actions?: Snippet } = $props();
</script>

<div class={['notice', tone]} role={tone === 'danger' ? 'alert' : 'note'}>
  <Icon name={icon} size={18} />
  <div class="text">{@render children()}</div>
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</div>

<style>
  .notice { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 12px; margin: 0 0 12px; padding-block: 8px; padding-inline: 14px 8px; min-height: 42px; border-radius: var(--r-2); background: var(--sunken); color: var(--text-2); }
  .info { background: var(--info-soft); color: var(--info); }
  .warn { background: var(--warn-soft); color: var(--warn); }
  .danger { background: var(--danger-soft); color: var(--danger); }
  /* The buttons go below when there is little room. The text stays beside its icon. */
  .text { flex: 1 1 min(240px, 100% - 30px); min-width: 0; overflow-wrap: anywhere; }
  .notice :global(b) { font-weight: 650; }
  .actions { display: flex; flex-wrap: wrap; gap: 2px; }
  .actions :global(button) { flex: none; height: 28px; padding: 0 10px; border-radius: var(--r-1); font-weight: 620; color: inherit; }
  .plain .actions :global(button) { color: var(--accent); }
  .actions :global(button:hover) { background: color-mix(in srgb, currentColor 12%, transparent); }
</style>
