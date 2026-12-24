<script lang="ts">
  // The field above a list that shows only what fits.
  import { composing } from '$lib/util/events';
  import Icon from '../Icon.svelte';

  interface Props {
    /** What is looked for, e.g. "Find a contact". */
    label: string;
    value: string;
    placeholder?: string;
    autofocus?: boolean;
    onkeydown?: (e: KeyboardEvent) => void;
  }
  let { label, value = $bindable(''), placeholder, autofocus = false, onkeydown }: Props = $props();

  function key(e: KeyboardEvent): void {
    if (composing(e)) return;
    // The first Escape empties the field, and only the next one leaves the page or the window.
    if (e.key === 'Escape' && value !== '') {
      e.preventDefault();
      e.stopPropagation();
      value = '';
    } else onkeydown?.(e);
  }
</script>

<div class="find">
  <Icon name="search" size={16} />
  <!-- svelte-ignore a11y_autofocus -->
  <input class="field" type="search" aria-label={label} {placeholder} {autofocus} autocomplete="off" autocapitalize="off" spellcheck="false" bind:value onkeydown={key} />
</div>

<style>
  .find { position: relative; width: 100%; color: var(--text-3); }
  .find > :global(svg) { position: absolute; inset-inline-start: 11px; top: 10px; pointer-events: none; }
  .field { padding-inline-start: 34px; color: var(--text); }
</style>
