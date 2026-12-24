<script lang="ts">
  // The work of others in this product, each with the text of its licence.
  import Modal from '$lib/components/form/Modal.svelte';
  import SearchField from '$lib/components/form/SearchField.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { openLink } from '$lib/state/links';
  import { count, plural } from '$lib/util/format';
  import load from 'virtual:notices';
  import { search, textOf, type Part } from './notices';

  let { onclose }: { onclose: () => void } = $props();

  const notices = load();
  let typed = $state('');
  let open = $state.raw<Part | null>(null);
</script>

<Modal title="Licences of the parts by others" wide {onclose}>
  {#await notices}
    <p role="status">One moment…</p>
  {:then all}
    {const shown = $derived(search(all, typed))}
    {#if !all.complete}<Notice icon="info">Only the parts of the interface are listed, because this version was built without the engine.</Notice>{/if}
    <p>Postrider contains {plural(all.packages.length, 'package')} by other people, who let everyone use their work.</p>
    <div class="find" {@attach (e) => e.querySelector('input')!.focus()}><SearchField label="Find a package" placeholder="Name or licence" bind:value={typed} /></div>
    <p class="visually-hidden" role="status">{typed.trim() ? plural(shown.length, 'package') : ''}</p>
    <ul>
      {#each shown as p (`${p.name}@${p.version}`)}
        <li>
          <button type="button" class="head" aria-expanded={open === p} onclick={() => (open = open === p ? null : p)}><b class="ellipsis">{p.name}</b><small class="num">{p.version}</small><span class="ellipsis">{p.licence}</span><Icon name={open === p ? 'up' : 'down'} size={15} /></button>
          {#if open === p}
            <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
            <pre class="scroll selectable" tabindex="0" aria-label="Licence of {p.name}">{textOf(all, p)}</pre>
            <button type="button" class="link" onclick={() => openLink(p.source)}><Icon name="external" size={14} />Source code</button>
          {/if}
        </li>
      {:else}
        <li class="none">None of the {count(all.packages.length)} packages fits “{typed.trim()}”.</li>
      {/each}
    </ul>
  {:catch}
    <Notice icon="warning" tone="danger">The list is missing in this installation of Postrider.</Notice>
  {/await}
</Modal>

<style>
  p { color: var(--text-2); }
  .find { margin: 14px 0 6px; }
  ul { margin: 0; padding: 0; list-style: none; }
  /* Hundreds of lines, of which a few can be seen. */
  li { content-visibility: auto; contain-intrinsic-size: auto 40px; }
  li + li { border-top: 1px solid var(--line); }
  .head { display: grid; grid-template-columns: minmax(0, auto) auto minmax(80px, 1fr) auto; align-items: center; gap: 10px; width: 100%; min-height: 40px; padding: 0 4px; text-align: left; }
  .head:hover b { text-decoration: underline; text-underline-offset: 3px; }
  .head:focus-visible { outline-offset: -2px; border-radius: 8px; }
  b { font-weight: 550; }
  small, .head span { font-size: 12.5px; color: var(--text-3); }
  .head span { text-align: right; }
  .head > :global(svg) { color: var(--text-3); }
  pre { max-height: 300px; margin: 0 0 8px; padding: 12px 14px; border-radius: var(--r-2); background: var(--sunken); font-family: var(--mono); font-size: 11.5px; line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; }
  pre:focus-visible { outline-offset: -2px; }
  .link { display: inline-flex; align-items: center; gap: 6px; margin-bottom: 14px; color: var(--accent); font-weight: 600; }
  .none { padding: 26px 0; color: var(--text-3); }
</style>
