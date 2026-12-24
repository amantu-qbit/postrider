<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Something takes a moment: what it is, and after a while that it is not stuck.
  let { text, slow }: { text: string; slow?: string } = $props();
  let long = $state(false);
  $effect(() => {
    const timer = setTimeout(() => (long = true), 8000);
    return () => clearTimeout(timer);
  });
</script>

<!-- It can start from any line of a form that is longer than the window. -->
<div class="waiting" {@attach (node) => node.scrollIntoView({ block: 'nearest' })}>
  <span class="bar"><span></span></span>
  <p role="status">{text}{#if long}{' '}{slow ?? t('connection.thisTakesLongerThanUsual')}{/if}</p>
</div>

<style>
  .waiting { display: grid; gap: 10px; scroll-margin-block: 24px 96px; }
  .bar { height: 3px; border-radius: 2px; background: var(--press); overflow: hidden; }
  .bar span { display: block; width: 30%; height: 100%; border-radius: 2px; background: var(--accent); animation: pass 1.6s var(--ease) infinite; }
  p { color: var(--text-2); line-height: 1.5; overflow-wrap: anywhere; }
  @keyframes pass { from { transform: translateX(-100%); } to { transform: translateX(340%); } }
  @media (prefers-reduced-motion: reduce) { .bar span { width: 100%; opacity: 0.5; animation: none; } }
</style>
