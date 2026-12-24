<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The text and the address of a link: a new one, or the one at the cursor.
  import { openLink } from '$lib/state/links';
  import type { Editor } from '$lib/util/editor';
  import { isAddress } from '$lib/util/recipients';
  import { completeUrl, shortUrl } from '$lib/util/url';
  import Popover from '../Popover.svelte';

  let { editor, onclose }: { editor: Editor; onclose: () => void } = $props();

  // Only looked at once: while this is open, nothing else changes the text.
  const { old, anchor, before } = look();
  function look() {
    const old = editor.link();
    const at = old?.getBoundingClientRect() ?? editor.getCursorPosition();
    const selected = editor.getSelectedText(editor.getSelection()).replace(/\s+/g, ' ').trim();
    return { old, anchor: old ?? { x: at.left, y: at.bottom }, before: old ? old.textContent.trim() : selected };
  }
  let text = $state(before);
  const href = old?.getAttribute('href') ?? '';
  let address = $state(isAddress(shortUrl(href)) ? shortUrl(href) : href);
  let tried = $state(false);
  const url = $derived(completeUrl(address));

  function save(e: SubmitEvent): void {
    e.preventDefault();
    tried = true;
    if (!url) return;
    onclose();
    editor.setLink(url, text.trim(), address);
  }
</script>

<Popover {anchor} {onclose} label={t('compose.link')}>
  <form onsubmit={save}>
    <label>{t('compose.text')}<input class="field" bind:value={text} data-autofocus={before === '' || undefined} autocomplete="off" /></label>
    <label>{t('common.address')}<input class="field" bind:value={address} data-autofocus={before !== '' || undefined} placeholder={t('compose.exampleOrgOrNameExampleOrg')} autocomplete="off" autocapitalize="off" spellcheck="false" aria-invalid={tried && !url ? 'true' : undefined} aria-describedby="link-wrong" /></label>
    <small id="link-wrong" role={tried && !url ? 'alert' : undefined}>{tried && !url ? (address.trim() === '' ? t('compose.whereShouldItLead') : t('compose.thisIsNotAnAddressA')) : ''}</small>
    <div class="actions">
      {#if old}
        <button type="button" class="btn quiet" onclick={() => { onclose(); editor.unlink(); }}>{t('common.remove')}</button>
        <button type="button" class="btn quiet" disabled={!url} onclick={() => { if (url) void openLink(url, text); }}>{t('common.open')}</button>
      {/if}
      <button class="btn primary">{old ? t('common.save') : t('compose.insert')}</button>
    </div>
  </form>
</Popover>

<style>
  form { display: grid; gap: 10px; width: min(340px, calc(100vw - 40px)); padding: 8px; }
  label { display: grid; gap: 5px; font-size: 12.5px; color: var(--text-2); }
  .field { font-size: 13.5px; color: var(--text); }
  small { color: var(--danger); font-size: 12.5px; }
  small:empty { display: none; }
  .actions { display: flex; justify-content: flex-end; gap: 6px; }
</style>
