<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // In place of something that could not be fetched.
  import type { Loaded } from '$lib/state/loaded.svelte';
  import Failure from './Failure.svelte';
  let { what, of }: { what: string; of: Pick<Loaded<unknown>, 'error' | 'load'> } = $props();
</script>

<Failure error={of.error} what={t('app.whatCouldNotBeLoaded', { what })}><button type="button" onclick={of.load}>{t('common.tryAgain')}</button></Failure>
