<script lang="ts">
  // One line of settings: what it is about on the left, the control on the right.
  import type { Snippet } from 'svelte';

  interface Props {
    label: string;
    hint?: string;
    /** What went wrong with it. Replaces the hint. */
    error?: string | null;
    /** The control goes below the text and takes the whole width. */
    wide?: boolean;
    /** The control consists of several parts, like `Choices`: hand it the id as `labelledby`. */
    group?: boolean;
    /** Receives the id that connects the control with its label. */
    children: Snippet<[string]>;
  }
  let { label, hint, error = null, wide = false, group = false, children }: Props = $props();
  const id = $props.id();
</script>

<div class={['setting', { wide }]}>
  <div class="text">
    {#if group}<span class="label" {id}>{label}</span>{:else}<label for={id}>{label}</label>{/if}
    {#if error}<small class="error" role="alert">{error}</small>{:else if hint}<small>{hint}</small>{/if}
  </div>
  <div class="control">{@render children(id)}</div>
</div>

<style>
  .setting { display: flex; align-items: center; gap: 8px 28px; min-height: 54px; padding: 10px 0; }
  .wide { flex-direction: column; align-items: stretch; }
  .text { flex: 1; min-width: 0; display: grid; gap: 1px; }
  label, .label { font-weight: 550; }
  small { max-width: 60ch; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .error { color: var(--danger); }
  .control { display: flex; align-items: center; gap: 8px; flex: none; }
  .wide .control { flex: 1; }
  @media (max-width: 720px) { .setting { flex-wrap: wrap; } }
</style>
