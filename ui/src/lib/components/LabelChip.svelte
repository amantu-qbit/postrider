<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Mailbox } from '$lib/ipc/client';
  import { nameOf } from '$lib/state/nav';
  import { once } from '$lib/util/events';
  import Icon from './Icon.svelte';
  let { mailbox, onremove }: { mailbox: Mailbox; onremove?: () => void } = $props();
  const name = $derived(nameOf(mailbox));
</script>

<span class="chip" style="--c:{mailbox.color ?? 'var(--text-3)'}">
  <span class="name">{name}</span>
  {#if onremove}
    <button type="button" onclick={(e) => { e.stopPropagation(); once(onremove)(e); }} aria-label={t('labels.removeLabelName', { name })}><Icon name="close" size={12} /></button>
  {/if}
</span>

<style>
  .chip {
    display: inline-flex; align-items: center; gap: 2px; flex: none; max-width: 160px; height: 18px; padding: 0 6px; border-radius: 4px;
    font-size: 11.5px; font-weight: 550; line-height: 18px;
    background: color-mix(in oklch, var(--c) 16%, var(--surface)); color: color-mix(in oklch, var(--c) 62%, var(--text));
  }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  button { display: grid; place-items: center; flex: none; width: 16px; height: 16px; margin-inline-end: -4px; border-radius: 4px; }
  button:hover { background: color-mix(in oklch, var(--c) 30%, transparent); }
</style>
