<script lang="ts">
  // The frame of every field: its label above, and below it what is wrong or good to know.
  import type { Snippet } from 'svelte';

  interface Props {
    label: string;
    hint?: string | null;
    /** What is wrong. Replaces the hint. */
    error?: string | null;
    /** The control consists of several parts, or is none that a label can belong to. It takes the id as `aria-labelledby`. */
    group?: boolean;
    /** Receives the ids that connect the control with its label and its note. */
    children: Snippet<[id: string, note: string]>;
  }
  let { label, hint = null, error = null, group = false, children }: Props = $props();
  const id = $props.id();
</script>

<div class="field-frame">
  {#if group}<span class="label" {id}>{label}</span>{:else}<label for={id}>{label}</label>{/if}
  {@render children(id, `${id}-note`)}
  <small id="{id}-note" class={{ error }} role={error ? 'alert' : undefined}>{error || hint || ''}</small>
</div>

<style>
  .field-frame { display: grid; align-content: start; gap: 6px; width: 100%; min-width: 0; text-align: start; }
  label, .label { font-size: 12.5px; color: var(--text-2); }
  small { font-size: 12.5px; line-height: 1.4; color: var(--text-3); overflow-wrap: anywhere; }
  small:empty { display: none; }
  .error { color: var(--danger); }
</style>
