<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import Mark from '$lib/components/Mark.svelte';
  import { app } from '$lib/state/app.svelte';
</script>

<main>
  <Mark size={56} />
  {#if app.phase === 'failed'}
    <h1>{t('app.postriderCouldNotStart')}</h1>
    <p class="selectable">{app.failure}</p>
    <button type="button" class="btn primary" onclick={() => location.reload()}>{t('common.tryAgain')}</button>
  {:else}
    <span class="visually-hidden" role="status">{t('app.starting')}</span>
  {/if}
</main>

<style>
  main { display: grid; place-content: center; justify-items: center; gap: 14px; height: 100%; padding: 24px; text-align: center; }
  h1 { margin-top: 8px; font-size: 20px; font-weight: 600; }
  p { max-width: 46ch; color: var(--text-2); }
</style>
