<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { app } from '$lib/state/app.svelte';
  import { INBOX, router } from '$lib/state/router.svelte';
  import { floating, toasts } from '$lib/state/ui.svelte';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import Mark from './Mark.svelte';
  import type { MenuItem } from './Menu.svelte';
  import SearchBox from './SearchBox.svelte';

  let { onmenu }: { onmenu: () => void } = $props();

  const scope = $derived.by(() => {
    const v = router.view;
    if (!v) return null;
    return v.type === 'mailbox' ? (app.mailboxById.get(v.mailbox_id)?.account_id ?? null) : v.account_id;
  });
  const shown = $derived((scope !== null ? app.accountById.get(scope) : null) ?? app.active[0]);

  function accountMenu(e: MouseEvent & { currentTarget: HTMLButtonElement }): void {
    const items: MenuItem[] = [];
    if (app.multi) {
      items.push({ label: t('common.allAccounts'), icon: 'users', chosen: scope === null, run: () => router.openView(INBOX) });
      for (const a of app.active) items.push({ label: a.name, hint: a.name === a.email ? undefined : a.email, color: a.color, chosen: scope === a.id, run: () => router.openView({ ...INBOX, account_id: a.id }) });
      items.push('separator');
    } else if (app.active[0]) {
      items.push({ heading: app.active[0].email });
    }
    items.push(
      { label: t('action.addAnotherAccount'), icon: 'adduser', run: () => router.go({ page: 'add_account' }) },
      { label: t('nav.manageAccounts'), icon: 'users', run: () => router.settings('accounts') },
    );
    // Their own buttons are only there if the window has room for them.
    if (innerWidth <= 620) items.push('separator', { label: t('common.settings'), icon: 'settings', run: () => router.settings() }, { label: t('action.keyboardShortcuts'), icon: 'help', keys: '?', run: () => (floating.overlay = 'shortcuts') });
    // Locking without a passphrase would lock nothing.
    if (app.passphrase) items.push('separator', { label: t('action.lockNow'), icon: 'lock', keys: app.platform === 'macos' ? '⌘L' : 'Ctrl+L', run: () => void app.lock().catch((e) => toasts.error(e)) });
    floating.openMenu(e.currentTarget, t('nav.accounts'), items, 'end');
  }
</script>

<header data-tauri-drag-region>
  <div class="brand">
    <IconButton icon="menu" label={t('nav.mainMenu')} onclick={onmenu} />
    <a href="#/inbox" onclick={(e) => { e.preventDefault(); router.openView(INBOX); }} aria-label={t('nav.postriderGoToInbox')}><Mark size={28} /><span class="word">{t('common.postrider')}</span></a>
  </div>
  <SearchBox />
  <div class="end">
    <span class="roomy">
      <IconButton icon="help" label={t('action.keyboardShortcuts')} keys="?" onclick={() => (floating.overlay = 'shortcuts')} />
      <IconButton icon="settings" label={t('common.settings')} onclick={() => router.settings()} />
    </span>
    <button type="button" class="account" onclick={accountMenu} aria-haspopup="menu" aria-label={t('nav.accounts')} title={scope === null && app.multi ? t('common.allAccounts') : shown?.email}>
      {#if scope === null && app.multi}
        <span class="all"><Icon name="users" size={18} /></span>
      {:else if shown}
        <Avatar name={shown.identities[0]?.name ?? shown.name} email={shown.email} size={32} />
      {/if}
    </button>
  </div>
</header>

<style>
  header { display: flex; align-items: center; gap: 8px; height: 56px; padding-block: 0; padding-inline: 14px 12px; }
  .brand { display: flex; align-items: center; gap: 6px; flex: none; width: 234px; }
  a { display: flex; align-items: center; gap: 9px; padding-block: 3px; padding-inline: 4px 8px; border-radius: var(--r-2); color: var(--text); text-decoration: none; }
  .word { font-size: 17px; font-weight: 650; letter-spacing: -0.015em; }
  .end, .roomy { display: flex; align-items: center; gap: 2px; }
  .end { flex: none; margin-inline-start: auto; padding-inline-start: 8px; }
  .account { display: grid; place-items: center; width: 40px; height: 40px; border-radius: 50%; }
  .account:hover { background: var(--hover); }
  .all { display: grid; place-items: center; width: 32px; height: 32px; border-radius: 50%; background: var(--soft); color: var(--on-soft); }
  @media (max-width: 860px) {
    .brand { width: auto; }
    .word { display: none; }
  }
  @media (max-width: 620px) {
    .roomy, .brand a { display: none; }
    .end { padding-inline-start: 0; }
  }
</style>
