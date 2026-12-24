<script lang="ts">
  // Senders the user has decided something about. The decisions are made in a message; here they are taken back.
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import { rpc, type SenderEntry } from '$lib/ipc/client';
  import { loaded } from '$lib/state/loaded.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { once } from '$lib/util/events';
  import Few from './Few.svelte';
  import SenderDialog from './SenderDialog.svelte';

  const senders = loaded(() => rpc('senders.list'), 'contacts_changed');
  let adding = $state(false);

  const who = (e: SenderEntry, everyone = 'everyone') => (e.sender.startsWith('@') ? `${everyone} at ${e.sender.slice(1)}` : e.sender);
  const sorted = $derived([...(senders.value ?? [])].filter((e) => e.blocked || e.allow_images).sort((a, b) => Number(b.blocked) - Number(a.blocked) || a.sender.localeCompare(b.sender)));

  async function decide(e: SenderEntry, on: boolean): Promise<void> {
    if (e.blocked) await rpc('senders.block', { sender: e.sender, blocked: on });
    if (e.allow_images) await rpc('senders.trust', { sender: e.sender, allow_images: on });
    await senders.load();
  }
  function remove(e: SenderEntry): Promise<void> {
    const [gone, back] = e.blocked ? [`${who(e, 'Everyone')} is no longer blocked`, `${who(e, 'Everyone')} is blocked again`]
      : [`Pictures from ${who(e)} are no longer shown by themselves`, `Pictures from ${who(e)} are always shown again`];
    return offerUndo(decide(e, false), gone, () => decide(e, true), back);
  }
</script>

<Section title="Blocked and trusted senders" text="What you decided about single senders, and about everyone at a domain.">
  {#snippet actions()}<button type="button" class="btn" onclick={() => (adding = true)}>Add a sender</button>{/snippet}
  <LoadError what="Your decisions" of={senders} />
  {#if sorted.length}
    <div>
      <Few label="Senders" items={sorted} key={(e) => e.sender} words={(e) => `${who(e)} ${e.blocked ? 'blocked' : ''}`}>
        {#snippet row(e)}
          <div class="row">
            <span class="who ellipsis" title={who(e, 'Everyone')}>{who(e, 'Everyone')}</span>
            {#if e.blocked}<span class="what blocked"><Icon name="block" size={15} />Blocked</span>{:else}<span class="what"><Icon name="image" size={15} />Pictures always shown</span>{/if}
            <IconButton small icon="close" label={e.blocked ? `Unblock ${who(e)}` : `Stop showing pictures from ${who(e)}`} onclick={once(() => attempt(remove(e)))} />
          </div>
        {/snippet}
      </Few>
    </div>
  {:else if senders.value}
    <p class="none">None yet. You can block a sender, or always show their pictures, in every message from them.</p>
  {/if}
</Section>

{#if adding}<SenderDialog onclose={() => (adding = false)} onadd={() => void senders.load()} />{/if}

<style>
  .row { display: flex; align-items: center; gap: 12px; min-height: 46px; }
  .who { flex: 1; min-width: 0; }
  .what { display: flex; align-items: center; gap: 6px; flex: none; font-size: 12.5px; color: var(--text-2); }
  .blocked { color: var(--danger); }
  .none { padding: 14px 0; color: var(--text-3); }
</style>
