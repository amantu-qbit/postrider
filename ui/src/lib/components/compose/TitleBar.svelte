<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The top of a window in the dock, and all that is left of it when it is minimised.
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { showKeys } from '$lib/state/keys';
  import { toasts } from '$lib/state/ui.svelte';
  import Icon from '../Icon.svelte';
  import SaveState from './SaveState.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  const folded = $derived(entry.window === 'minimised');
  const large = $derived(entry.window === 'maximised');
  const fold = () => { if (folded) composers.bring(entry); else composers.minimise(entry); };
</script>

<header class={{ folded, front: composers.current === entry && !folded }} {@attach toasts.keepOff(3)}>
  <button type="button" class="title" aria-expanded={!folded} title={folded ? t('common.open') : t('compose.minimise')} onclick={fold}><span class="ellipsis">{entry.title}</span></button>
  {#if !folded || entry.sending}<SaveState {entry} />{:else if entry.failure || entry.conflict}<Icon name="warning" size={16} />{/if}
  {#if !folded}<button type="button" class="tool" aria-label={t('compose.minimise')} title={t('compose.minimise')} onclick={fold}><Icon name="minimize" size={17} /></button>{/if}
  {#if !folded}<button type="button" class="tool" aria-label={large ? t('compose.smallerWindow') : t('compose.largeWindow')} title={large ? t('compose.smallerWindow') : t('compose.largeWindow')} onclick={() => composers.maximise(entry)}><Icon name={large ? 'restoredown' : 'maximize'} size={16} /></button>{/if}
  {#if !folded || !entry.sending}<button type="button" class="tool" aria-label={t('compose.saveAndClose')} title={t('compose.saveAndCloseKeys', { keys: showKeys('Escape') })} onclick={() => void composers.close(entry)}><Icon name="close" size={17} /></button>{/if}
</header>

<style>
  header { display: flex; align-items: center; gap: 2px; flex: none; height: 40px; padding-block: 0; padding-inline: 0 6px; background: var(--sunken); color: var(--text-2); }
  .front { color: var(--text); }
  .title { flex: 1; display: flex; align-items: center; min-width: 0; height: 100%; padding-inline-start: 16px; text-align: start; font-weight: 600; }
  .title:focus-visible { outline-offset: -3px; border-radius: var(--r-2); }
  .folded { height: 40px; }
  .folded:hover { background: var(--hover); }
  .folded > :global(svg) { color: var(--warn); }
  .tool { display: grid; place-items: center; flex: none; width: 30px; height: 30px; border-radius: var(--r-1); }
  .tool:hover { background: var(--press); }
</style>
