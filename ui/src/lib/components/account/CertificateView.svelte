<script lang="ts">
  // A certificate that proves nothing: what it says about itself, and what one can do. `judge` has the words;
  // title and lead belong to the page or window around this.
  import type { CertificateProblem } from '$lib/ipc/client';
  import { fingerprintLines, hasExpired, issuerOf, lastDay, nameIn, type Judgement } from '$lib/util/certificate';

  interface Props { certificate: CertificateProblem; judgement: Judgement; /** The user says so. */ compared: boolean; disabled?: boolean }
  let { certificate: c, judgement, compared = $bindable(), disabled = false }: Props = $props();
  const expired = $derived(hasExpired(c));
</script>

<dl class="selectable">
  <dt>Server</dt><dd>{c.host}, port {c.port}</dd>
  <dt>Problem</dt><dd>{c.reason.charAt(0).toUpperCase() + c.reason.slice(1)}</dd>
  <dt>Issued for</dt><dd>{nameIn(c.subject)}</dd>
  <dt>Issued by</dt><dd>{issuerOf(c)}</dd>
  <dt>{expired ? 'Expired on' : 'Valid until'}</dt><dd class={{ expired }}>{lastDay(c)}</dd>
  <dt>Fingerprint</dt><dd class="mono" title="SHA-256">{#each fingerprintLines(c.sha256) as line, i (i)}<span>{line}</span>{/each}</dd>
</dl>
{#if judgement.advice}<p>{judgement.advice}</p>{/if}
{#if judgement.compare}
  <label class={{ disabled }}><input type="checkbox" bind:checked={compared} {disabled} /><span>I have compared the fingerprint, and it is that of my server.</span></label>
{/if}

<style>
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 7px 16px; margin: 0; padding: 14px 16px; border: 1px solid var(--line); border-radius: var(--r-2); }
  dt { color: var(--text-2); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .expired { color: var(--danger); }
  .mono { font: 12px/1.6 var(--mono); }
  .mono span { display: block; }
  p { color: var(--text-2); line-height: 1.55; }
  label { display: flex; align-items: flex-start; gap: 10px; line-height: 1.45; }
  input { flex: none; width: 16px; height: 16px; margin: 2px 0 0; accent-color: var(--accent); }
  .disabled { opacity: 0.6; }
</style>
