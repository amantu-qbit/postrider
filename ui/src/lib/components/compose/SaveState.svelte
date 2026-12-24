<script lang="ts">
  // Quiet on purpose: that writing is safe is the normal case. Problems have their own place.
  import { app } from '$lib/state/app.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  let { entry }: { entry: OpenDraft } = $props();

  const phase = $derived(app.sync.get(entry.draft.account_id)?.state);
  /** Why no other device has it. That it is on its way to them goes without saying. */
  const alone = $derived(
    entry.status !== 'saved' || entry.draft.on_server || app.accountById.get(entry.draft.account_id)?.caps.drop_box ? null
      : entry.protection.withheld ? 'It has to be stored encrypted on the server, and there is no key of yours to do that with'
        : phase === 'offline' || phase === 'error' ? 'The server cannot be reached. Your other devices get it later' : null,
  );
  const text = $derived(entry.sending ? 'Sending…' : entry.status === 'saving' ? 'Saving…' : entry.status === 'saved' ? (alone ? 'Saved on this device' : 'Saved') : entry.status === 'failed' ? 'Not saved' : '');
</script>

<span class={{ bad: entry.status === 'failed' }} data-state={entry.status} title={alone}>{text}</span>

<style>
  span { flex: none; overflow: hidden; padding: 0 8px; font-size: 12px; font-weight: 400; color: var(--text-3); text-overflow: ellipsis; white-space: nowrap; }
  .bad { color: var(--danger); }
</style>
