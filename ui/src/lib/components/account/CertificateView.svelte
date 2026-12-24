<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // A certificate that proves nothing: what it says about itself, and what one can do. `judge` has the words;
  // title and lead belong to the page or window around this.
  import type { CertificateProblem } from '$lib/ipc/client';
  import { fingerprintLines, hasExpired, issuerOf, lastDay, nameIn, reasonOf, type Judgement } from '$lib/util/certificate';

  interface Props { certificate: CertificateProblem; judgement: Judgement; /** The user says so. */ compared: boolean; disabled?: boolean }
  let { certificate: c, judgement, compared = $bindable(), disabled = false }: Props = $props();
  const expired = $derived(hasExpired(c));
</script>

<dl class="selectable">
  <dt>{t('connection.server')}</dt><dd>{t('connection.hostPortPort', { host: c.host, port: String(c.port) })}</dd>
  <dt>{t('connection.problem')}</dt><dd>{reasonOf(c).charAt(0).toUpperCase() + reasonOf(c).slice(1)}</dd>
  <dt>{t('connection.issuedFor')}</dt><dd>{nameIn(c.subject)}</dd>
  <dt>{t('connection.issuedBy')}</dt><dd>{issuerOf(c)}</dd>
  <dt>{expired ? t('connection.expiredOn') : t('connection.validUntil')}</dt><dd class={{ expired }}>{lastDay(c)}</dd>
  <dt>{t('connection.fingerprint')}</dt><dd class="mono" title="SHA-256">{#each fingerprintLines(c.sha256) as line, i (i)}<span>{line}</span>{/each}</dd>
</dl>
{#if judgement.advice}<p>{judgement.advice}</p>{/if}
{#if judgement.compare}
  <label class={{ disabled }}><input type="checkbox" bind:checked={compared} {disabled} /><span>{t('connection.iHaveComparedTheFingerprintAnd')}</span></label>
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
