<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Quiet on purpose: that writing is safe is the normal case. Problems have their own place.
  import { app } from '$lib/state/app.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  let { entry }: { entry: OpenDraft } = $props();

  const phase = $derived(app.sync.get(entry.draft.account_id)?.state);
  /** Why no other device has it. That it is on its way to them goes without saying. */
  const alone = $derived(
    entry.status !== 'saved' || entry.draft.on_server || app.accountById.get(entry.draft.account_id)?.caps.drop_box ? null
      : entry.protection.withheld ? t('compose.itHasToBeStoredEncrypted')
        : phase === 'offline' || phase === 'error' ? t('compose.theServerCannotBeReachedYour') : null,
  );
  const text = $derived(entry.sending ? t('compose.sending') : entry.status === 'saving' ? t('compose.saving') : entry.status === 'saved' ? (alone ? t('compose.savedOnThisDevice') : t('compose.saved')) : entry.status === 'failed' ? t('compose.notSaved') : '');
</script>

<span class={{ bad: entry.status === 'failed' }} data-state={entry.status} title={alone}>{text}</span>

<style>
  span { flex: none; overflow: hidden; padding: 0 8px; font-size: 12px; font-weight: 400; color: var(--text-3); text-overflow: ellipsis; white-space: nowrap; }
  .bad { color: var(--danger); }
</style>
