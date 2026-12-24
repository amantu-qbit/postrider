<script lang="ts">
  // The post horn: the sign by which post riders were recognised, and given way to.
  let { size = 28 }: { size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 32 32" fill="none" aria-hidden="true">
  <path d="M4 20.5h14.5" stroke="var(--accent)" stroke-width="3" stroke-linecap="round" />
  <path d="M3.2 18.2v4.6" stroke="var(--accent)" stroke-width="2.4" stroke-linecap="round" />
  <circle cx="14.2" cy="13.75" r="6.75" stroke="var(--accent)" stroke-width="3" />
  <path d="M18.5 19h1.2c3 0 5.6-1.3 8-4 .5-.6 1.4-.3 1.4.5v10c0 .8-.9 1.1-1.4.5-2.4-2.7-5-4-8-4h-1.2z" fill="var(--star-fill)" />
</svg>
