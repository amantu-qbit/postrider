<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Choosing a passphrase: twice, because nobody can recover one that was mistyped.
  import { objection } from '$lib/util/passphrase';
  import SecretField from './SecretField.svelte';

  interface Props {
    confirm: string;
    busy?: boolean;
    onchoose: (passphrase: string) => void;
    /** In a dialog there is a way back. */
    oncancel?: () => void;
  }
  let { confirm, busy = false, onchoose, oncancel }: Props = $props();
  let first = $state('');
  let second = $state('');
  let tried = $state(false);
  const problem = $derived(objection(first));
  const differs = $derived(second !== '' && !first.startsWith(second) && first !== second);

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    tried = true;
    if (!busy && problem === null && first === second) onchoose(first);
  }
</script>

<form onsubmit={submit}>
  <SecretField label={t('security.newPassphrase')} autocomplete="new-password" bind:value={first} autofocus error={tried ? problem : null} hint={t('security.fourRandomWordsAreEasyTo')} />
  <SecretField label={t('security.theSameAgain')} autocomplete="new-password" bind:value={second} error={differs || (tried && problem === null && first !== second) ? t('security.theTwoAreNotTheSame') : null} />
  <div class={{ buttons: oncancel }}>
    {#if oncancel}<button type="button" class="btn quiet" onclick={oncancel}>{t('common.cancel')}</button>{/if}
    <button class="btn primary" disabled={busy || first === ''}>{confirm}</button>
  </div>
</form>

<style>
  form, div { display: grid; gap: 14px; width: 100%; }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
</style>
