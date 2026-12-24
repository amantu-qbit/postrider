<script lang="ts">
  import type { IconName } from '$lib/components/icons.gen';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import { backToMail } from '$lib/state/nav';
  import { router, type SettingsTab } from '$lib/state/router.svelte';
  import { keepPlace } from '$lib/util/focus';
  import type { Component } from 'svelte';

  let { tab }: { tab: SettingsTab } = $props();

  /** Every page is a component without parameters, loaded when it is first opened. */
  const pages: readonly { id: SettingsTab; title: string; icon: IconName; load: () => Promise<{ default: Component }> }[] = [
    { id: 'general', title: 'General', icon: 'settings', load: () => import('./settings/General.svelte') },
    { id: 'accounts', title: 'Accounts', icon: 'user', load: () => import('./settings/Accounts.svelte') },
    { id: 'compose', title: 'Writing', icon: 'compose', load: () => import('./settings/Writing.svelte') },
    { id: 'filters', title: 'Filters', icon: 'filter', load: () => import('./settings/Filters.svelte') },
    { id: 'labels', title: 'Labels and folders', icon: 'label', load: () => import('./settings/Labels.svelte') },
    { id: 'contacts', title: 'Contacts', icon: 'users', load: () => import('./settings/Contacts.svelte') },
    { id: 'security', title: 'Security and privacy', icon: 'shield', load: () => import('./settings/Security.svelte') },
    { id: 'notifications', title: 'Notifications', icon: 'bell', load: () => import('./settings/Notifications.svelte') },
    { id: 'shortcuts', title: 'Keyboard', icon: 'keyboard', load: () => import('./settings/Shortcuts.svelte') },
    { id: 'about', title: 'About', icon: 'info', load: () => import('./settings/About.svelte') },
  ];
  const page = $derived(pages.find((p) => p.id === tab) ?? pages[0]!);
</script>

<div class="settings" {@attach keepPlace}>
  <nav aria-label="Settings">
    <div class="back"><IconButton icon="back" label="Back to mail" onclick={backToMail} /><b>Settings</b></div>
    {#each pages as p (p.id)}
      <button type="button" title={p.title} class={{ on: p.id === page.id }} aria-current={p.id === page.id ? 'page' : undefined} onclick={() => router.settings(p.id)}><Icon name={p.icon} size={18} /><span class="ellipsis">{p.title}</span></button>
    {/each}
  </nav>
  <div class="scroll page">
    <div class="inner">
      <h1>{page.title}</h1>
      {#key page.id}
        {#await page.load() then { default: Page }}<Page />
        {:catch}<p role="alert">This page could not be loaded. <button type="button" class="inline-link" onclick={() => location.reload()}>Start Postrider again</button></p>{/await}
      {/key}
    </div>
  </div>
</div>

<style>
  .settings { display: grid; grid-template-columns: 226px minmax(0, 1fr); height: 100%; min-height: 0; }
  nav { position: relative; display: flex; flex-direction: column; gap: 1px; padding: 6px 10px; border-right: 1px solid var(--line); overflow: auto; }
  .back { display: flex; align-items: center; gap: 6px; height: 44px; margin-left: -4px; }
  .back b { font-size: 15px; font-weight: 650; }
  nav > button { display: flex; align-items: center; gap: 12px; flex: none; height: 36px; padding: 0 12px; border-radius: 9px; text-align: left; color: var(--text-2); }
  nav > button:hover { background: var(--hover); }
  nav > .on, nav > .on:hover { background: var(--soft); color: var(--on-soft); font-weight: 650; }
  .page { padding: 20px 36px 60px; scrollbar-gutter: stable; }
  .inner { max-width: 780px; }
  /* A page with a long list: that takes whatever the others leave, and only it scrolls. */
  .inner:has(> :global(.fills)) { display: flex; flex-direction: column; height: calc(100% + 36px); }
  h1 { margin-bottom: 14px; font-size: 22px; font-weight: 600; letter-spacing: -0.012em; }
  /* Icons only, so that the page keeps its width. */
  @media (max-width: 900px) {
    .settings { grid-template-columns: 60px minmax(0, 1fr); }
    .back b, nav > button span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
    .back { margin-left: 2px; }
    .page { padding-inline: 20px; }
  }
</style>
