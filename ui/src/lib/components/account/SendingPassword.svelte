<script lang="ts">
  // For the rare server that wants another password for sending than for receiving: the way to say so, and its field.
  import type { Problem } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Password from './Password.svelte';

  interface Props {
    /** Sending has a password of its own, or gets one here. */
    separate: boolean;
    value: string;
    problem: Problem | null;
    /** There is one already. It can be kept, or given up. */
    stored?: boolean;
    /** The one that is there cannot be used any more. */
    needed?: boolean;
    autofocus?: boolean;
    disabled?: boolean;
    onseparate: (separate: boolean) => void;
  }
  let { separate, value = $bindable(), problem, stored = false, needed = false, autofocus = false, disabled = false, onseparate }: Props = $props();

  let field = $state<Password>();
  let offer = $state<HTMLButtonElement>();
  /** The button that was pressed is gone, so the keyboard goes to what has come instead. */
  async function choose(on: boolean): Promise<void> {
    onseparate(on);
    await tick();
    (on ? field : offer)?.focus();
  }
</script>

{#if separate}
  <Password bind:this={field} label="Password for sending" at="smtp_password" bind:value {problem} {autofocus} {disabled}
    hint={needed ? 'A stored one is never sent to a server it was not entered for.' : stored ? 'Leave it empty to keep the present one.' : 'Leave it empty if it is the same.'} />
  {#if stored}<div><button type="button" class="btn quiet" {disabled} onclick={() => choose(false)}>Use the same password as for receiving</button></div>{/if}
{:else}
  <div><button bind:this={offer} type="button" class="btn quiet" {disabled} onclick={() => choose(true)}>Another password for sending</button></div>
{/if}

<style>
  button { margin: -6px 0 0 -14px; color: var(--accent); }
</style>
