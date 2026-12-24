<script lang="ts">
  // The list is the one that the keys themselves come from, so it cannot be out of date.
  import SearchField from '$lib/components/form/SearchField.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import { app } from '$lib/state/app.svelte';
  import { commands, groups, type Command } from '$lib/state/commands';
  import { showKeys, works } from '$lib/state/keys';
  import { attempt } from '$lib/state/ui.svelte';
  import { plural } from '$lib/util/format';
  import { find } from './shortcuts/find';

  const on = $derived(app.settings.keyboard_shortcuts);
  const all = $derived(commands.filter((c) => c.id !== 'lock' || app.passphrase));

  let typed = $state('');
  const found = $derived(find(all, typed));
  const lists = $derived([
    { name: `The key ${showKeys(typed.trim())}`, items: found.byKey, mixed: true },
    ...groups.map((name) => ({ name, items: found.others.filter((c) => c.group === name), mixed: false })),
  ].filter((g) => g.items.length > 0));
</script>

{#snippet line(c: Command, mixed: boolean)}
  <div class="line">
    <dt>{c.label}{#if mixed && c.scope}{' '}<span class="note">in a message</span>{/if}</dt>
    <dd>
      {#each c.keys as k, i (k)}
        {#if i > 0}<span class="note">or</span>{/if}<kbd class={{ off: !works(c, k, on) }}>{showKeys(k)}{#if !works(c, k, on)}<span class="visually-hidden">{' (switched off)'}</span>{/if}</kbd>
      {:else}<span class="note">In the palette</span>{/each}
    </dd>
  </div>
{/snippet}

<Section title="Single keys">
  <Toggle label="Shortcuts with a single key" hint={on ? 'E archives, C starts a message, G and then I goes to the inbox.' : 'The keys that are crossed out below do nothing now.'} checked={on}
    onchange={(keyboard_shortcuts) => attempt(app.save({ keyboard_shortcuts }))} />
</Section>

<Section title="Everything you can do" text="What has no key of its own is in the command palette: press {showKeys('Mod+k')} and type what you want.">
  <div class="find"><SearchField label="Find a shortcut" placeholder="A command or a key" bind:value={typed} /></div>
  <p class="visually-hidden" role="status">{typed.trim() ? plural(found.byKey.length + found.others.length, 'command') : ''}</p>
  {#if lists.length}
    <div class="groups">
      {#each lists as g (g.name)}
        <section aria-label={g.name}>
          <h3>{g.name}</h3>
          <dl>{#each g.items as c (c.id)}{@render line(c, g.mixed)}{/each}</dl>
        </section>
      {/each}
    </div>
  {:else}
    <p class="none">There is no command for “{typed.trim()}”.</p>
  {/if}
</Section>

<style>
  .find { max-width: 340px; margin-top: 8px; }
  .find ~ :global(*) { border-top: 0; }
  .groups { columns: 2; column-gap: 44px; }
  section { break-inside: avoid; padding-top: 20px; }
  h3 { padding-bottom: 7px; border-bottom: 1px solid var(--line); font-weight: 650; color: var(--accent); }
  dl { margin: 5px 0 0; }
  .line { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 31px; break-inside: avoid; }
  dd { display: flex; align-items: center; gap: 6px; margin: 0; white-space: nowrap; }
  kbd { min-width: 24px; padding: 1px 7px; border: 1px solid var(--line-2); border-bottom-width: 2px; border-radius: 6px; font: inherit; font-size: 12px; text-align: center; color: var(--text-2); }
  .off { border-style: dashed; border-bottom-width: 1px; color: var(--text-3); text-decoration: line-through; }
  .note { font-size: 12px; color: var(--text-3); }
  .none { padding: 28px 0; color: var(--text-3); }
  @media (max-width: 1020px) { .groups { columns: 1; } }
</style>
