<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Where the link under the cursor leads, right below it.
  import { openLink } from '$lib/state/links';
  import type { Editor, Formats } from '$lib/util/editor';

  let { editor, formats, box, onedit }: { editor: Editor; formats: Formats; box: HTMLElement; onedit: () => void } = $props();

  const link = $derived.by(() => { void formats; return editor.link(); });
  const pos = $derived.by(() => {
    if (!link) return null;
    const at = [...link.getClientRects()].at(-1) ?? link.getBoundingClientRect();
    const b = box.getBoundingClientRect();
    return { left: Math.max(0, Math.min(at.left - b.left, b.width - 300)), top: at.bottom - b.top + 4 };
  });
</script>

{#if link && pos}
  <!-- A press must not take the keyboard out of the text. -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div class="bubble" role="group" aria-label={t('compose.link')} style="left:{pos.left}px;top:{pos.top}px" onmousedown={(e) => e.preventDefault()}>
    <button type="button" class="where ellipsis" title={t('common.open')} onclick={() => void openLink(link.href, link.textContent)}>{link.getAttribute('href')?.replace(/^mailto:/, '')}</button>
    <button type="button" onclick={onedit}>{t('common.edit')}</button>
    <button type="button" onclick={() => editor.unlink()}>{t('common.remove')}</button>
  </div>
{/if}

<style>
  .bubble { position: absolute; z-index: 4; display: flex; align-items: center; gap: 2px; max-width: 100%; height: 34px; padding: 0 4px; border: 1px solid var(--line); border-radius: var(--r-1); background: var(--raised); box-shadow: var(--shadow-2); font-size: 13px; }
  button { height: 26px; padding: 0 8px; border-radius: var(--r-1); font-weight: 600; color: var(--text-2); }
  button:hover { background: var(--hover); }
  .where { max-width: 240px; font-weight: inherit; color: var(--accent); }
</style>
