<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The server cannot prove who it is. Going back is the easy way out; an exception takes a deliberate step.
  import { secretName } from '$lib/util/signin';
  import Careful from '$lib/components/account/Careful.svelte';
  import CertificateView from '$lib/components/account/CertificateView.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import type { CertificateProblem } from '$lib/ipc/client';
  import type { Setup } from '$lib/state/setup.svelte';
  import { judge } from '$lib/util/certificate';
  import { isLoopback } from '$lib/util/servers';
  import Step from './Step.svelte';

  let { setup, certificate: c, known, ontrust }: { setup: Setup; certificate: CertificateProblem; known: CertificateProblem | null; ontrust: () => void } = $props();
  let compared = $state(false);
  const j = $derived(judge(c, known, secretName(setup.signIn.type), setup.replaced(c)));
</script>

<Step title={j.title} lead={j.lead} onback={() => setup.back()}>
  {#if setup.problem}<Refusal problem={setup.problem} />{/if}
  <CertificateView certificate={c} judgement={j} bind:compared disabled={setup.busy} />

  {#if setup.busy}<Waiting text={isLoopback(c.host) ? t('setup.connectingToTheProgramOnThis') : t('setup.connectingToName', { name: c.host })} />{/if}
  <div class="buttons">
    <Careful primary onclick={() => setup.back()}>{setup.busy ? t('common.cancel') : t('setup.goBack')}</Careful>
    {#if j.compare}<button type="button" class="btn danger" disabled={!compared || setup.busy} onclick={ontrust}>{j.accept}</button>
    {:else if j.accept}<Careful disabled={setup.busy} onclick={ontrust}>{j.accept}</Careful>{/if}
  </div>
</Step>

<style>
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
