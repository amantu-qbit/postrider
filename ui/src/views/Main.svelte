<script lang="ts">
  import { copyFromFrames } from '$lib/components/BodyFrame.svelte';
  import Floating from '$lib/components/Floating.svelte';
  import Sidebar from '$lib/components/Sidebar.svelte';
  import TopBar from '$lib/components/TopBar.svelte';
  import { describeFailure, mailboxName } from '$lib/state/actions.svelte';
  import { shell } from '$lib/ipc/client';
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { attached } from '$lib/state/attached.svelte';
  import { composers } from '$lib/state/composer.svelte';
  import { conversation } from '$lib/state/conversation.svelte';
  import { onKey } from '$lib/state/keys';
  import { followLink, resolveLink } from '$lib/state/links';
  import { prefs } from '$lib/state/prefs.svelte';
  import { router } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import { firstClick } from '$lib/util/events';
  import MailView from './MailView.svelte';

  let width = $state(innerWidth);
  /** Below this the sidebar would leave too little for the mail, so it slides over it. */
  const small = $derived(width < 860);
  /** And below this even the icons would, so there is only the button for the menu. */
  const tiny = $derived(width < 560);
  let drawer = $state(false);
  const narrow = $derived(small ? !drawer : prefs.value.narrow);
  $effect(() => { if (!small) drawer = false; });

  const route = $derived(router.route);
  /** While there is no account there is nothing to search, write or list. The setup then keeps the window until it is finished. */
  let before = false;
  const alone = $derived((before = app.accounts.length === 0 || (route.page === 'add_account' && (before || !app.settings.onboarding_done))));
  // The first start was interrupted: it goes on where it was.
  if (!app.settings.onboarding_done && router.route.page === 'mail') router.go({ page: 'add_account' }, true);
  // Without an account there is nothing to show but the way to add one.
  $effect(() => { if (app.accounts.length === 0 && route.page !== 'add_account' && route.page !== 'settings') router.go({ page: 'add_account' }, true); });

  shell().onClosing?.((stay) => composeRequests.flush('close', stay));
  // Without a passphrase that is refused, and the shell does not ask for it either.
  shell().onLeaving?.(() => void app.lock().catch(() => {}));
  shell().onCopyLink?.((href) => resolveLink(href)?.url ?? null);

  /** The keyboard stays in the app while text in a message is selected, so copying has to reach over. */
  function copy(e: ClipboardEvent): void {
    if (document.getSelection()?.isCollapsed !== false && !(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) && copyFromFrames()) e.preventDefault();
  }

  $effect(() => app.on((e) => {
    if (e.type === 'open_thread') {
      attached.clear();
      router.openThread(e.thread_id);
      // It may be open already, with what the notification is about out of sight.
      if (conversation.detail?.id === e.thread_id) conversation.handle?.news();
    } else if (e.type === 'open_composer') composeRequests.open(e.from);
    else if (e.type === 'follow_link') { if (firstClick()) void followLink(e.href); }
    else if (e.type === 'action_failed') toasts.error({ ...e.error, message: describeFailure(e.action, e.thread_ids.length, e.error, mailboxName) });
  }));
</script>

<svelte:window bind:innerWidth={width} onkeydown={(e) => { if (!alone) onKey(e); }} oncopy={copy} />

<div class={['app', { narrow: narrow && !small, small, tiny, alone }]} inert={composers.modal}>
  {#if !alone}
    <TopBar onmenu={() => { if (small) drawer = !drawer; else prefs.set({ narrow: !prefs.value.narrow }); }} />
    {#if !tiny || drawer}<aside class={{ drawer: small && drawer }}><Sidebar {narrow} ongo={() => (drawer = false)} /></aside>{/if}
    {#if small && drawer}<button type="button" class="scrim" aria-label="Close menu" onclick={() => (drawer = false)}></button>{/if}
  {/if}

  <main class={{ bare: alone && route.page === 'add_account' }}>
    {#if route.page === 'mail'}
      <MailView>
        {#snippet thread(id)}
          {#await import('./ThreadView.svelte') then { default: ThreadView }}<ThreadView {id} />{/await}
        {/snippet}
      </MailView>
    {:else if route.page === 'settings'}
      {#await import('./SettingsView.svelte') then { default: SettingsView }}<SettingsView tab={route.tab} />{/await}
    {:else}
      {#await import('./AddAccount.svelte') then { default: AddAccount }}<AddAccount {alone} />{/await}
    {/if}
  </main>
</div>

{#await import('./ComposerDock.svelte') then { default: ComposerDock }}<ComposerDock />{/await}
{#each attached.open as enclosed (enclosed.message.id)}
  {#await import('$lib/components/AttachedMessage.svelte') then { default: AttachedMessage }}<AttachedMessage {enclosed} />{/await}
{/each}
<Floating />
{#if floating.overlay === 'palette'}
  {#await import('$lib/components/CommandPalette.svelte') then { default: CommandPalette }}<CommandPalette />{/await}
{:else if floating.overlay === 'shortcuts'}
  {#await import('$lib/components/ShortcutHelp.svelte') then { default: ShortcutHelp }}<ShortcutHelp />{/await}
{/if}

<style>
  .app { display: grid; grid-template: 60px minmax(0, 1fr) / 256px minmax(0, 1fr); height: 100%; }
  .app.narrow, .app.small { grid-template-columns: 68px minmax(0, 1fr); }
  .app > :global(header) { grid-column: 1 / 3; }
  aside { min-height: 0; grid-area: 2 / 1; }
  /* A line and no shadow: without a graphics card, a blurred edge is painted again for every step of scrolling. */
  main { grid-area: 2 / 2; min-width: 0; margin: 0 12px 12px 0; border-radius: var(--r-3); overflow: hidden; background: var(--surface); box-shadow: 0 0 0 1px var(--line); }
  .small main { margin: 0 6px 6px 0; }
  .app.tiny:not(.alone) { grid-template-columns: 0 minmax(0, 1fr); }
  .tiny main { margin-left: 6px; }
  .app.alone { grid-template: minmax(0, 1fr) / minmax(0, 1fr); }
  .app.alone main { grid-area: 1 / 1; margin: 0; border-radius: 0; box-shadow: none; }
  main.bare { background: none; }
  .drawer { position: fixed; z-index: 50; inset: 60px auto 0 0; width: 272px; background: var(--bg); box-shadow: var(--shadow-3); animation: slide 0.16s var(--ease); }
  .scrim { position: fixed; z-index: 49; inset: 60px 0 0 0; background: var(--scrim); }
  @keyframes slide { from { transform: translateX(-100%); } }
</style>
