<script lang="ts">
  // The field for a password, and below it what it usually means if this one is refused.
  import type { Problem } from '$lib/util/signin';
  import SecretField from '../SecretField.svelte';
  import Reasons from './Reasons.svelte';

  interface Props {
    label: string;
    value: string;
    /** Whatever went wrong. Shown here only if it is about this field. */
    problem: Problem | null;
    /** Which one this is. */
    at?: 'password' | 'smtp_password';
    hint?: string | null;
    autocomplete?: 'current-password' | 'off';
    autofocus?: boolean;
    disabled?: boolean;
  }
  let { label, value = $bindable(), problem, at = 'password', hint = null, autocomplete = 'off', autofocus = false, disabled = false }: Props = $props();
  const mine = $derived(problem?.at === at ? problem : null);
  let field: SecretField;
  export function focus(): void { field.focus(); }
</script>

<SecretField bind:this={field} {label} bind:value {autocomplete} {autofocus} {disabled} {hint} error={mine?.text ?? null} />
{#if mine && (mine.reasons.length > 0 || mine.detail)}<div class="reasons"><Reasons problem={mine} /></div>{/if}

<style>
  .reasons { display: grid; gap: 6px; margin-top: -4px; color: var(--text-2); font-size: 12.5px; }
</style>
