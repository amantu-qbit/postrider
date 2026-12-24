<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import { rpc, RpcError } from '$lib/ipc/client';
  import { toasts } from '$lib/state/ui.svelte';
  import { modal } from '$lib/util/focus';
  import IconButton from './IconButton.svelte';

  let { message_id, onclose }: { message_id: number; onclose: () => void } = $props();
  const source = $derived(rpc('messages.source', { message_id }));
</script>

<dialog {@attach modal} aria-labelledby="source-title" oncancel={(e) => { e.preventDefault(); onclose(); }} onkeydown={(e) => { if (e.key !== 'Escape') e.stopPropagation(); }} onclick={(e) => { if (e.target === e.currentTarget) onclose(); }}>
  <header>
    <h2 id="source-title">{t('message.originalMessage')}</h2>
    <button type="button" class="btn" onclick={() => void source.then((s) => navigator.clipboard.writeText(s.source)).then(() => toasts.show(t('message.copied')), (e) => toasts.error(e))}>{t('common.copy')}</button>
    <IconButton icon="close" label={t('common.close')} onclick={onclose} />
  </header>
  {#await source}
    <p role="status">{t('common.loading')}</p>
  {:then s}
    <!-- The keys scroll it at once. -->
    <pre class="scroll selectable" tabindex="-1" {@attach (el) => el.focus()}>{s.source}</pre>
    {#if s.truncated}<p>{t('message.theRestIsTooLongTo')}</p>{/if}
  {:catch e}
    <p role="alert">{engine(RpcError.from(e).message)}</p>
  {/await}
</dialog>

<style>
  dialog { width: min(900px, calc(100vw - 32px)); height: min(760px, calc(100vh - 48px)); padding: 0; border: 1px solid var(--line); border-radius: var(--r-3); background: var(--raised); color: var(--text); box-shadow: var(--shadow-3); overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  dialog::backdrop { background: var(--scrim); }
  header { display: flex; align-items: center; gap: 8px; padding-block: 12px; padding-inline: 22px 12px; border-bottom: 1px solid var(--line); }
  h2 { flex: 1; font-size: 17px; font-weight: 600; }
  pre { flex: 1; margin: 0; padding: 16px 22px; font: 12px/1.55 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; }
  pre:focus { outline: none; }
  p { padding: 12px 22px; color: var(--text-2); }
</style>
