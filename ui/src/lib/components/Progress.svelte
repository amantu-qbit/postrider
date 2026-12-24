<script lang="ts">
  // How far something is that takes a while. Only the bar: numbers belong into the text beside it.
  let { label, done, total }: { label: string; done: number; total: number } = $props();
  const part = $derived(total > 0 ? Math.min(1, done / total) : 0);
</script>

<span class="bar" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={total > 0 ? Math.round(part * 100) : undefined}><span style="width:{part * 100}%"></span></span>

<style>
  .bar { display: block; height: 4px; border-radius: 2px; background: color-mix(in srgb, currentColor 22%, transparent); overflow: hidden; }
  .bar span { display: block; height: 100%; border-radius: inherit; background: var(--bar, var(--accent)); transition: width 0.3s var(--ease); }
</style>
