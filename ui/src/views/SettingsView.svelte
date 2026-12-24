<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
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
    { id: 'general', get title() { return t('settings.general'); }, icon: 'settings', load: () => import('./settings/General.svelte') },
    { id: 'accounts', get title() { return t('settings.accounts'); }, icon: 'user', load: () => import('./settings/Accounts.svelte') },
    { id: 'compose', get title() { return t('settings.writing'); }, icon: 'compose', load: () => import('./settings/Writing.svelte') },
    { id: 'filters', get title() { return t('settings.filters'); }, icon: 'filter', load: () => import('./settings/Filters.svelte') },
    { id: 'labels', get title() { return t('settings.labelsAndFolders'); }, icon: 'label', load: () => import('./settings/Labels.svelte') },
    { id: 'contacts', get title() { return t('settings.contacts'); }, icon: 'users', load: () => import('./settings/Contacts.svelte') },
    { id: 'security', get title() { return t('settings.securityAndPrivacy'); }, icon: 'shield', load: () => import('./settings/Security.svelte') },
    { id: 'notifications', get title() { return t('settings.notifications'); }, icon: 'bell', load: () => import('./settings/Notifications.svelte') },
    { id: 'shortcuts', get title() { return t('settings.keyboard'); }, icon: 'keyboard', load: () => import('./settings/Shortcuts.svelte') },
    { id: 'about', get title() { return t('settings.about'); }, icon: 'info', load: () => import('./settings/About.svelte') },
  ];
  const page = $derived(pages.find((p) => p.id === tab) ?? pages[0]!);
</script>

<div class="settings" {@attach keepPlace}>
  <nav aria-label={t('common.settings')}>
    <div class="back"><IconButton icon="back" label={t('settings.backToMail')} onclick={backToMail} /><b>{t('common.settings')}</b></div>
    {#each pages as p (p.id)}
      <button type="button" title={p.title} class={{ on: p.id === page.id }} aria-current={p.id === page.id ? 'page' : undefined} onclick={() => router.settings(p.id)}><Icon name={p.icon} size={18} /><span>{p.title}</span></button>
    {/each}
  </nav>
  <div class="scroll page">
    <div class="inner">
      <h1>{page.title}</h1>
      {#key page.id}
        {#await page.load() then { default: Page }}<Page />
        {:catch}<p role="alert">{t('settings.thisPageCouldNotBeLoaded')} <button type="button" class="inline-link" onclick={() => location.reload()}>{t('settings.startPostriderAgain')}</button></p>{/await}
      {/key}
    </div>
  </div>
</div>

<style>
  .settings { display: grid; grid-template-columns: 226px minmax(0, 1fr); height: 100%; min-height: 0; }
  nav { position: relative; display: flex; flex-direction: column; gap: 1px; padding: 6px 10px; border-inline-end: 1px solid var(--line); overflow: auto; }
  .back { display: flex; align-items: center; gap: 6px; height: 44px; margin-inline-start: -4px; }
  .back b { font-size: 15px; font-weight: 650; }
  nav > button { display: flex; align-items: center; gap: 12px; flex: none; min-height: 36px; padding: 5px 12px; border-radius: var(--r-1); line-height: 1.3; text-align: start; color: var(--text-2); }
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
    .back { margin-inline-start: 2px; }
    .page { padding-inline: 20px; }
  }
</style>
