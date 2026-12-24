<script lang="ts">
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { showKeys } from '$lib/state/keys';
  import { send } from '$lib/state/sending';
  import { floating } from '$lib/state/ui.svelte';
  import { plural } from '$lib/util/format';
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
      { label: 'Send', icon: 'sent', keys: showKeys('Mod+Enter'), run: () => void send(entry) },
      ...(answer ? [{ label: 'Send and archive', icon: 'archive' as const, keys: showKeys('Mod+Shift+Enter'), run: () => void send(entry, { archive: true }) }] : []),
      { label: 'Send later…', icon: 'scheduled', run: () => setTimeout(schedule) },
    ];
    floating.openMenu(e.currentTarget, 'Ways to send', items, 'start');
  }
</script>

{#if waiting}
  <span class="waiting" role="status">Waiting for {plural(entry.files.busy, 'file')}…</span>
  <button type="button" class="btn" onclick={() => entry.stop()}>Stop</button>
{:else}
  <div class="split">
    <button type="button" class="btn primary" title="Send ({showKeys('Mod+Enter')})" disabled={entry.sending} onclick={() => void send(entry)}>Send</button>
    <button bind:this={more} type="button" class="btn primary" aria-label="More ways to send" title="More ways to send" aria-haspopup="menu" disabled={entry.sending} onclick={menu}><Icon name="down" size={16} /></button>
  </div>
{/if}
{#if later && more}
  <Popover anchor={more} side="above" label="Send later" role="menu" onclose={() => (later = false)}><SnoozePicker purpose="send" onpick={(at) => { later = false; void send(entry, { at }); }} /></Popover>
{/if}

<style>
  .split { display: flex; flex: none; }
  .split .btn { border-radius: 17px 0 0 17px; padding: 0 14px 0 18px; }
  .split .btn + .btn { min-width: 0; padding: 0 9px 0 7px; border-radius: 0 17px 17px 0; border-left-color: color-mix(in srgb, var(--on-accent) 35%, transparent); }
  .split .btn:focus-visible { position: relative; z-index: 1; }
  .waiting { flex: none; padding: 0 4px; font-size: 13px; color: var(--text-2); }
</style>
