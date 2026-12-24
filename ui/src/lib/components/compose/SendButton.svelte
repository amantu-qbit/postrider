<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { showKeys } from '$lib/state/keys';
  import { send } from '$lib/state/sending';
  import { floating } from '$lib/state/ui.svelte';
  import Icon from '../Icon.svelte';
  import type { MenuItem } from '../Menu.svelte';
  import Popover from '../Popover.svelte';
  import SnoozePicker from '../SnoozePicker.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  let more = $state.raw<HTMLButtonElement>();
  let later = $state(false);
  const waiting = $derived(entry.sending && entry.files.busy > 0);
  /** Only a conversation that is already there can be archived. */
  const answer = $derived(entry.draft.related !== null);

  export function schedule(): void { later = true; }
  function menu(e: MouseEvent & { currentTarget: HTMLElement }): void {
    const items: MenuItem[] = [
      { label: t('action.send'), icon: 'sent', keys: showKeys('Mod+Enter'), run: () => void send(entry) },
      ...(answer ? [{ label: t('action.sendAndArchive'), icon: 'archive' as const, keys: showKeys('Mod+Shift+Enter'), run: () => void send(entry, { archive: true }) }] : []),
      { label: t('action.sendLater2'), icon: 'scheduled', run: () => setTimeout(schedule) },
    ];
    floating.openMenu(e.currentTarget, t('compose.waysToSend'), items, 'start');
  }
</script>

{#if waiting}
  <span class="waiting" role="status">{t('compose.waitingForCountFiles', { count: entry.files.busy })}</span>
  <button type="button" class="btn" onclick={() => entry.stop()}>{t('common.stop')}</button>
{:else}
  <div class="split">
    <button type="button" class="btn primary" title={t('compose.sendKeys', { keys: showKeys('Mod+Enter') })} disabled={entry.sending} onclick={() => void send(entry)}>{t('action.send')}</button>
    <button bind:this={more} type="button" class="btn primary" aria-label={t('compose.moreWaysToSend')} title={t('compose.moreWaysToSend')} aria-haspopup="menu" disabled={entry.sending} onclick={menu}><Icon name="down" size={16} /></button>
  </div>
{/if}
{#if later && more}
  <Popover anchor={more} side="above" label={t('action.sendLater')} role="menu" onclose={() => (later = false)}><SnoozePicker purpose="send" onpick={(at) => { later = false; void send(entry, { at }); }} /></Popover>
{/if}

<style>
  .split { display: flex; flex: none; }
  .split .btn { border-radius: 0; border-start-start-radius: var(--r-2); border-end-start-radius: var(--r-2); padding-block: 0; padding-inline: 18px 14px; }
  .split .btn + .btn { min-width: 0; padding-block: 0; padding-inline: 7px 9px; border-radius: 0; border-start-end-radius: var(--r-2); border-end-end-radius: var(--r-2); border-inline-start-color: color-mix(in srgb, var(--on-fill) 35%, transparent); }
  .split .btn:focus-visible { position: relative; z-index: 1; }
  .waiting { flex: none; padding: 0 4px; font-size: 13px; color: var(--text-2); }
</style>
