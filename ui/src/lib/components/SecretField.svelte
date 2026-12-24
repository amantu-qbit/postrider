<script lang="ts">
  // A password or passphrase, with a button to look at it.
  import Frame from './form/Frame.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    label: string;
    value: string;
    /** `current-password` for one that exists, `new-password` for one that is being chosen. */
    autocomplete?: 'current-password' | 'new-password' | 'off';
    error?: string | null;
    hint?: string | null;
    autofocus?: boolean;
    disabled?: boolean;
  }
  let { label, value = $bindable(''), autocomplete = 'current-password', error = null, hint = null, autofocus = false, disabled = false }: Props = $props();

  let visible = $state(false);
  let field: HTMLInputElement;
  export function focus(): void { field.focus(); field.select(); }
</script>

<Frame {label} {hint} {error}>
  {#snippet children(id, note)}
    <span class="box">
      <!-- svelte-ignore a11y_autofocus -->
      <input {id} bind:this={field} bind:value class="field" type={visible ? 'text' : 'password'} {autocomplete} {autofocus} {disabled} spellcheck="false" autocapitalize="off" aria-invalid={error ? 'true' : undefined} aria-describedby={note} />
      <!-- The name stays the same: whether it is on is said by `aria-pressed`, and “Hide it, pressed” would say the opposite. -->
      <button type="button" aria-label="Show what is typed" aria-pressed={visible} title={visible ? 'Hide' : 'Show'} onclick={() => (visible = !visible)}><Icon name={visible ? 'eyeoff' : 'eye'} size={18} /></button>
    </span>
  {/snippet}
</Frame>

<style>
  .box { position: relative; }
  .field { padding-right: 42px; }
  button { position: absolute; right: 4px; top: 4px; display: grid; place-items: center; width: 32px; height: 28px; border-radius: 7px; color: var(--text-3); }
  button:hover { background: var(--hover); }
</style>
