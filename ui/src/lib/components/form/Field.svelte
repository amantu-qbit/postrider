<script lang="ts">
  // Text in a form.
  import Frame from './Frame.svelte';

  interface Props {
    label: string;
    /** Bind it, or take what `onchange` reports. */
    value: string;
    onchange?: (value: string) => void;
    /** The field is left: the moment to tidy up what was typed. */
    onleave?: () => void;
    hint?: string | null;
    /** What is wrong. Replaces the hint. */
    error?: string | null;
    /** Something is wrong, and the element with this id says what: there is too little room for it below the field. */
    blamedby?: string;
    placeholder?: string;
    /** For the keyboard on a screen. An address is not `type=email`: browsers rewrite what is typed there. */
    inputmode?: 'text' | 'email' | 'url' | 'numeric';
    type?: 'text' | 'date' | 'time';
    /** A field with this many lines. */
    rows?: number;
    /** For addresses, keys and queries, where every character counts. */
    mono?: boolean;
    autocomplete?: 'email' | 'name' | 'username' | 'off';
    autofocus?: boolean;
    disabled?: boolean;
    /** It cannot be changed here at all, only read and copied. */
    readonly?: boolean;
  }
  let { label, value = $bindable(''), onchange, onleave, hint = null, error = null, blamedby, placeholder, inputmode, type = 'text', rows, mono = false, autocomplete = 'off', autofocus = false, disabled = false, readonly = false }: Props = $props();

  let field = $state<HTMLInputElement | HTMLTextAreaElement>();
  export function focus(): void { field?.focus(); field?.select(); }
  const shared = $derived({
    placeholder, inputmode, autocomplete, autofocus, disabled, readonly, class: ['field', { mono }], spellcheck: rows !== undefined && !mono,
    autocapitalize: autocomplete === 'name' ? ('words' as const) : ('off' as const), 'aria-invalid': error || blamedby ? ('true' as const) : undefined, onblur: onleave,
    oninput: (e: Event & { currentTarget: HTMLInputElement | HTMLTextAreaElement }) => onchange?.(e.currentTarget.value),
  });
</script>

<Frame {label} {hint} {error}>
  {#snippet children(id, note)}
    {#if rows}<textarea bind:this={field} bind:value {id} {rows} aria-describedby={blamedby ?? note} {...shared}></textarea>{:else}<input bind:this={field} bind:value {id} {type} aria-describedby={blamedby ?? note} {...shared} />{/if}
  {/snippet}
</Frame>

<style>
  textarea { min-height: 72px; resize: vertical; line-height: 1.45; }
  .mono { font-family: var(--mono); font-size: 12.5px; }
  [readonly] { background: var(--sunken); color: var(--text-2); }
</style>
