<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Who can open the mail on this device, and what happens while nobody does.
  import Radios from '$lib/components/form/Radios.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import { app } from '$lib/state/app.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import PassphraseDialog from './PassphraseDialog.svelte';

  const s = $derived(app.settings);
  let dialog = $state<'set' | 'change' | 'remove' | null>(null);

  const times = [1, 5, 15, 30, 60, 240];
  const minutes = $derived(times.includes(s.auto_lock_minutes) || s.auto_lock_minutes === 0 ? times : [...times, s.auto_lock_minutes].sort((a, b) => a - b));
  const span = (m: number) => (m % 60 === 0 ? t('security.afterCountHours', { count: m / 60 }) : t('security.afterCountMinutes', { count: m }));
</script>

<Section title={t('security.passphraseAndLocking')} text={t('security.everythingPostriderKeepsOnThisDevice')}>
  {#snippet actions()}{#if app.passphrase}<button type="button" class="btn" onclick={() => attempt(app.lock())}>{t('action.lockNow')}</button>{/if}{/snippet}
  <Setting group label={t('security.passphrase')} hint={app.passphrase ? t('security.setNobodyCanRecoverItIf') : t('security.notSetWhoeverCanUseYour')}>
    {#snippet children(id)}
      {#if app.passphrase}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'change')}>{t('common.change')}</button>
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'remove')}>{t('common.remove')}</button>
      {:else}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'set')}>{t('action.setAPassphrase')}</button>
      {/if}
    {/snippet}
  </Setting>
  <Setting label={t('security.lockAutomatically')} hint={app.passphrase ? (app.platform === 'windows' ? t('security.whenNobodyHasUsedTheKeyboard') : t('security.whenNobodyHasUsedTheKeyboard2')) : t('security.needsAPassphraseWithoutOneThere')}>
    {#snippet children(id)}
      <Select {id} value={app.passphrase ? s.auto_lock_minutes : 0} disabled={!app.passphrase} options={[{ value: 0, label: t('common.never') }, ...minutes.map((m) => ({ value: m, label: span(m) }))]}
        onchange={(auto_lock_minutes) => attempt(app.save({ auto_lock_minutes }))} />
    {/snippet}
  </Setting>
  {#if app.passphrase}
    <Setting group wide label={t('security.whileItIsLocked')} hint={t('security.eitherWayNoMailCanBe')}>
      {#snippet children(id)}
        <Radios labelledby={id} value={s.while_locked} options={[
          { value: 'keep_working', label: t('security.goOnWorkingInTheBackground'), hint: t('security.newMailArrivesAndIsAnnounced') },
          { value: 'disconnect', label: t('security.stopAndCloseEverything'), hint: t('security.theKeyIsWipedFromThe') },
        ]} onchange={(while_locked) => attempt(app.save({ while_locked }))} />
      {/snippet}
    </Setting>
  {/if}
</Section>

{#if dialog}<PassphraseDialog mode={dialog} onclose={() => (dialog = null)} />{/if}
