<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // An answer that was begun and not sent, at the end of its conversation.
  import { rpc, type Draft } from '$lib/ipc/client';
  import { toasts } from '$lib/state/ui.svelte';
  import { begin } from '$lib/state/undo';
  import { fullDate, rowDate } from '$lib/util/format';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';

  let { draft, onopen }: { draft: Draft; onopen: () => void } = $props();
  /** As plain text. A parsed document that is not shown loads nothing and runs nothing. */
  const text = $derived.by(() => {
    const doc = new DOMParser().parseFromString(draft.html, 'text/html');
    doc.querySelector('.pr-signature')?.remove();
    for (const block of doc.querySelectorAll('p, div, br, li')) block.append(' ');
    return doc.body.textContent.replace(/\s+/g, ' ').trim();
  });
  async function discard(): Promise<void> {
    const doing = begin();
    try {
      doing.report(t('compose.draftDiscarded'), [(await rpc('drafts.discard', { draft_id: draft.id })).undo]);
    } catch (e) {
      toasts.error(e);
    }
    doing.end();
  }
</script>

<div class="draft">
  <button type="button" class="open" title={t('compose.continueWriting')} onclick={onopen}>
    <span class="pen"><Icon name="edit" size={17} /></span>
    <b>{t('compose.draft')}</b>
    <span class="ellipsis">{text || t('message.emptyDraft')}</span>
    <time class="num" title={fullDate(draft.updated_at)}>{rowDate(draft.updated_at)}</time>
  </button>
  <IconButton small icon="trash" label={t('action.discardDraft')} onclick={discard} />
</div>

<style>
  .draft { display: flex; align-items: center; height: 54px; border-bottom: 1px solid var(--line); }
  .draft:hover { background: var(--hover); }
  .open { flex: 1; min-width: 0; display: flex; align-items: center; gap: 12px; height: 100%; padding-block: 0; padding-inline: 3px 8px; text-align: start; }
  .open:focus-visible { outline-offset: -2px; }
  .open > span:not(.pen) { flex: 1; color: var(--text-3); }
  .pen { display: grid; place-items: center; width: 34px; height: 34px; border-radius: 50%; background: var(--sunken); color: var(--text-2); }
  b { font-weight: 600; color: var(--danger); }
  time { font-size: 12.5px; color: var(--text-3); }
</style>
