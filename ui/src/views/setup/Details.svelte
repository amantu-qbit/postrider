<script lang="ts">
  // The account works. What is left is how it presents itself, to others and here.
  import Colors from '$lib/components/form/Colors.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Frame from '$lib/components/form/Frame.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type { Account } from '$lib/ipc/client';
  import type { Setup } from '$lib/state/setup.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Step from './Step.svelte';

  let { setup, account }: { setup: Setup; account: Account } = $props();
</script>

{#snippet mark()}<span class="done"><Icon name="check" size={24} /></span>{/snippet}

<Step title="{account.email} is set up" lead="Your mail is on its way to this computer. Meanwhile, a word about how the account appears." {mark}>
  <form onsubmit={(e) => { e.preventDefault(); void setup.save('on'); }}>
    <Field label="Your name" autocomplete="name" autofocus disabled={setup.busy} value={setup.name} onchange={(v) => (setup.name = v)} hint={setup.name.trim() ? 'People you write to see it next to your address.' : 'Without a name, people you write to see only your address.'} />
    <Frame group label="Colour" hint="It marks this account where mail of several accounts is shown together.">
      {#snippet children(id)}<Colors labelledby={id} value={setup.color} disabled={setup.busy} onchange={(c) => (setup.color = c)} />{/snippet}
    </Frame>
    {#if setup.problem}<Refusal problem={setup.problem} />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>{setup.first ? 'Continue' : 'Open the inbox'}</button>
      <button type="button" class="btn" disabled={setup.busy} onclick={() => setup.save('another')}>Add another account</button>
    </div>
  </form>
</Step>

<style>
  .done { display: grid; place-items: center; width: 44px; height: 44px; border-radius: 50%; background: var(--soft); color: var(--on-soft); }
  form { display: grid; gap: 18px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
</style>
