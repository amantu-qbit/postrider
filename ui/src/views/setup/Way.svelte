<script lang="ts">
  // Another way to go on, as a line that can be pressed.
  import Icon from '$lib/components/Icon.svelte';

  let { title, note = null, disabled = false, onclick }: { title: string; note?: string | null; disabled?: boolean; onclick: () => void } = $props();
</script>

<button type="button" class="way" {disabled} {onclick}>
  <span class="text"><span>{title}</span>{#if note}<small>{note}</small>{/if}</span>
  <Icon name="right" size={16} />
</button>

<style>
  .way { display: flex; align-items: center; gap: 12px; min-height: 44px; margin: 0 -10px; padding: 6px 10px; border-radius: var(--r-1); text-align: start; overflow-wrap: anywhere; }
  .way:hover:not(:disabled) { background: var(--hover); }
  .way:disabled { opacity: 0.5; }
  .way > :global(svg) { color: var(--text-3); }
  .text { flex: 1; min-width: 0; display: grid; gap: 1px; }
  small { font-size: 12.5px; line-height: 1.4; color: var(--text-3); }
</style>
