<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The certificate of a server that cannot prove who it is, in a window. `judge` has the words, its title is
  // that of the window. Going back is the easy way out; an exception takes a deliberate step.
  import Careful from '$lib/components/account/Careful.svelte';
  import CertificateView from '$lib/components/account/CertificateView.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import type { CertificateProblem } from '$lib/ipc/client';
  import type { Judgement } from '$lib/util/certificate';
  import type { Problem } from '$lib/util/signin';

  interface Props { certificate: CertificateProblem; judgement: Judgement; busy?: boolean; problem?: Problem | null; back: string; onback: () => void; ontrust: () => void }
  let { certificate: c, judgement: j, busy = false, problem = null, back, onback, ontrust }: Props = $props();
  let compared = $state(false);
</script>

<!-- It can appear in the place of what had the focus, and what is in it has to be read before anything is pressed. -->
<form tabindex="-1" aria-label={j.title} onsubmit={(e) => e.preventDefault()} {@attach (node) => node.focus()}>
  <p>{j.lead}</p>
  {#if problem}<Refusal {problem} />{/if}
  <CertificateView certificate={c} judgement={j} bind:compared disabled={busy} />
  {#if busy}<Waiting text={t('accounts.connectingToHost', { host: c.host })} />{/if}
  <div class="buttons">
    <button type="button" class={['btn', j.accept ? 'quiet' : 'primary']} onclick={onback}>{j.accept ? back : t('common.close')}</button>
    {#if j.compare}<button type="button" class="btn danger" disabled={!compared || busy} onclick={ontrust}>{j.accept}</button>
    {:else if j.accept}<Careful disabled={busy} onclick={ontrust}>{j.accept}</Careful>{/if}
  </div>
</form>

<style>
  form { display: grid; gap: 14px; }
  form:focus-visible { outline: none; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; }
</style>
