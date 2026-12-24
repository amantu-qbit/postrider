<script lang="ts">
  import { icons, type IconName } from './icons.gen';
  /** What points somewhere points the other way where one reads from right to left. */
  const POINTING = new Set<IconName>(['back', 'left', 'right', 'sent', 'reply', 'replyall', 'forward', 'undo', 'redo', 'external', 'popout', 'indent', 'outdent', 'ul', 'ol']);
  let { name, size = 20, fill = false }: { name: IconName; size?: number; fill?: boolean } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 24 24" fill={fill ? 'currentColor' : 'none'} stroke="currentColor"
  stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" class={{ pointing: POINTING.has(name) }}>
  <!-- Static markup generated at build time from our own icon list. -->
  <!-- eslint-disable-next-line svelte/no-at-html-tags -->
  {@html icons[name]}
</svg>

<style>
  :global([dir='rtl']) .pointing { transform: scaleX(-1); }
</style>
