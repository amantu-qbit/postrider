<script lang="ts" generics="T extends string | number">
  // A choice in a form, laid out like `Field`.
  import Frame from './Frame.svelte';
  import Select from './Select.svelte';

  interface Props {
    label: string;
    value: T;
    options: readonly { value: T; label: string; disabled?: boolean }[];
    hint?: string | null;
    /** What is wrong. Replaces the hint. */
    error?: string | null;
    /** Something is wrong, and the element with this id says what. */
    blamedby?: string;
    disabled?: boolean;
    onchange: (value: T) => void;
  }
  let { label, value, options, hint = null, error = null, blamedby, disabled = false, onchange }: Props = $props();
</script>

<Frame {label} {hint} {error}>
  {#snippet children(id, note)}<Select {id} wide {value} {options} {disabled} invalid={!!error || blamedby !== undefined} describedby={blamedby ?? note} {onchange} />{/snippet}
</Frame>
