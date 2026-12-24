<script lang="ts">
  // In place of something that could not be fetched.
  import type { Loaded } from '$lib/state/loaded.svelte';
  import Failure from './Failure.svelte';
  let { what, of }: { what: string; of: Pick<Loaded<unknown>, 'error' | 'load'> } = $props();
</script>

<Failure error={of.error} what="{what} could not be loaded."><button type="button" onclick={of.load}>Try again</button></Failure>
