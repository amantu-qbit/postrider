<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The message being answered or forwarded. It is part of what is sent, but folded away: whoever
  // writes knows it, and it would only push the rest off the screen.
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { registerLinks } from '$lib/state/links';
  import { toasts } from '$lib/state/ui.svelte';
  import type { Editor } from '$lib/util/editor';
  import { shownQuote } from '$lib/util/quote';
  import BodyFrame from '../BodyFrame.svelte';
  import Icon from '../Icon.svelte';

  let { entry, editor, html }: { entry: OpenDraft; editor: Editor | null; html: string } = $props();
  let open = $state(false);
  let box: HTMLElement;
  const quote = $derived(open ? shownQuote(entry.draft.id, html) : null);
  $effect(() => (quote ? registerLinks(quote.id, quote.links) : undefined));
  /** Unfolded below the edge, it would look as if nothing had happened. How tall it is turns out once its frame has loaded. */
  function toggle(): void {
    open = !open;
    if (!open) return;
    const sizes = new ResizeObserver(() => box?.scrollIntoView({ block: 'nearest' }));
    sizes.observe(box);
    setTimeout(() => sizes.disconnect(), 1000);
  }

  function remove(): void {
    const quote_html = html;
    entry.change({ quote_html: null });
    toasts.show(t('compose.theOriginalMessageIsNotIncluded'), { action: { label: t('common.undo'), run: () => { if (composers.open.includes(entry) && entry.draft.quote_html === null) entry.change({ quote_html }); } } });
    entry.focusText();
  }
  /** Moves it into the text, where it can be shortened and commented. */
  function edit(): void {
    if (!editor) return;
    editor.appendOriginal(/class="[^"]*\bgmail_quote\b/.test(html) ? html : `<div class="gmail_quote">${html}</div>`);
    entry.takeQuote();
    entry.focusText();
  }
</script>

<div bind:this={box} class="quote">
  <div class="bar" {@attach toasts.keepOff(2)}>
    <button type="button" class="dots" aria-expanded={open} aria-label={open ? t('compose.hideTheOriginalMessage') : t('compose.showTheOriginalMessage')} title={open ? t('compose.hideTheOriginalMessage') : t('compose.showTheOriginalMessage')} onclick={toggle}><Icon name="dots" size={16} /></button>
    {#if open}
      {#if editor}<button type="button" onclick={edit}>{t('common.edit')}</button>{/if}
      <button type="button" onclick={remove}>{t('common.remove')}</button>
    {/if}
  </div>
  {#if quote}<div class="original"><BodyFrame html={quote.html} plain={quote.plain} title={t('compose.originalMessage')} /></div>{/if}
</div>

<style>
  .quote { flex: none; padding: 4px 0 10px; }
  .bar { display: flex; align-items: center; gap: 4px; }
  .bar button { height: 24px; padding: 0 10px; border-radius: var(--r-1); font-size: 12.5px; font-weight: 600; color: var(--text-2); }
  .bar button:hover { background: var(--hover); }
  .bar .dots { height: 16px; padding: 0 7px; margin-inline-end: 4px; background: var(--sunken); }
  .bar .dots:hover { background: var(--press); }
  .original { padding-top: 10px; }
</style>
