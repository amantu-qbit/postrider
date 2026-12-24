<!-- Below what a search has found: whether that is all of it. -->
<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { list } from '$lib/state/list.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import Icon from '../Icon.svelte';
</script>

{#if list.loaded && list.total > 0 && list.coverage !== 'complete'}
  <p role="status">
    {#if list.coverage === 'loading'}<span><Icon name="refresh" size={14} /></span>{t('search.lookingForMoreOnTheServer')}
    {:else if list.problem}{t('search.theServerCouldNotBeSearched', { why: list.problem })} <button type="button" class="inline-link" onclick={() => attempt(list.sync())}>{t('common.tryAgain')}</button>
    {:else}{t('search.thereMayBeMoreOnThe')}{/if}
  </p>
{/if}

<style>
  p { display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 4px 8px; flex: none; min-height: 34px; padding: 6px 16px; border-top: 1px solid var(--line); font-size: 12.5px; color: var(--text-2); }
  span { display: grid; animation: spin 1.1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
