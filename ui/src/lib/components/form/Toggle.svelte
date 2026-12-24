<script lang="ts">
  // A setting that is on or off. The whole line is the target.
  import Switch from './Switch.svelte';

  interface Props { label: string; hint?: string; checked: boolean; disabled?: boolean; onchange: (on: boolean) => void }
  let { label, hint, checked, disabled = false, onchange }: Props = $props();
  const id = $props.id();
</script>

<label class={{ disabled }}>
  <span class="text"><span class="label" {id}>{label}</span>{#if hint}<small id="{id}-hint">{hint}</small>{/if}</span>
  <!-- What explains it is read after its name, not as a part of it. -->
  <Switch labelledby={id} describedby={hint ? `${id}-hint` : undefined} {checked} {disabled} {onchange} />
</label>

<style>
  label { display: flex; align-items: center; gap: 28px; min-height: 54px; padding: 10px 0; }
  .text { flex: 1; min-width: 0; display: grid; gap: 1px; }
  .label { font-weight: 550; }
  small { max-width: 60ch; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .disabled .text { opacity: 0.6; }
</style>
