<script lang="ts">
  // On or off, without words around it. For one with a line of text see `Toggle`.
  import { tick } from 'svelte';

  interface Props { label?: string; labelledby?: string; describedby?: string; checked: boolean; disabled?: boolean; onchange: (on: boolean) => void }
  let { label, labelledby, describedby, checked, disabled = false, onchange }: Props = $props();

  /** Shows what is, not what was clicked: the owner may ask first, or be refused. */
  async function change(e: Event & { currentTarget: HTMLInputElement }): Promise<void> {
    const input = e.currentTarget;
    onchange(input.checked);
    await tick();
    input.checked = checked;
  }
</script>

<input type="checkbox" role="switch" aria-label={label} aria-labelledby={labelledby} aria-describedby={describedby} title={label} {checked} {disabled} onchange={change} />

<style>
  input { appearance: none; flex: none; position: relative; width: 38px; height: 22px; margin: 0; border-radius: 11px; background: var(--text-3); transition: background-color 0.12s var(--ease); }
  input::after { content: ''; position: absolute; inset-inline-start: 3px; top: 3px; width: 16px; height: 16px; border-radius: 50%; background: var(--surface); transition: transform 0.12s var(--ease); }
  input:checked { background: var(--fill); }
  input:checked::after { background: var(--on-fill); transform: translateX(16px); }
  :global([dir='rtl']) input:checked::after { transform: translateX(-16px); }
  input:disabled { opacity: 0.4; }
  /* It consists of backgrounds, which the contrast themes of Windows take away. */
  @media (forced-colors: active) {
    input, input::after { forced-color-adjust: none; }
    input { border: 1px solid ButtonText; background: Canvas; }
    input::after { inset-inline-start: 2px; top: 2px; background: ButtonText; }
    input:checked { border-color: Highlight; background: Highlight; }
    input:checked::after { background: HighlightText; }
  }
</style>
