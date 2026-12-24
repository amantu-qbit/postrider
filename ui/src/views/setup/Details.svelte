<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The account works. What is left is how it presents itself, to others and here.
  import Colors from '$lib/components/form/Colors.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Frame from '$lib/components/form/Frame.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type { Account } from '$lib/ipc/client';
  import type { Setup } from '$lib/state/setup.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Step from './Step.svelte';

  let { setup, account }: { setup: Setup; account: Account } = $props();
</script>

{#snippet mark()}<span class="done"><Icon name="check" size={24} /></span>{/snippet}

<Step title={t('setup.emailIsSetUp', { email: account.email })} lead={t('setup.yourMailIsOnItsWay')} {mark}>
  <form onsubmit={(e) => { e.preventDefault(); void setup.save('on'); }}>
    <Field label={t('setup.yourName')} autocomplete="name" autofocus disabled={setup.busy} value={setup.name} onchange={(v) => (setup.name = v)} hint={setup.name.trim() ? t('setup.peopleYouWriteToSeeIt') : t('setup.withoutANamePeopleYouWrite')} />
    <Frame group label={t('setup.colour')} hint={t('setup.itMarksThisAccountWhereMail')}>
      {#snippet children(id)}<Colors labelledby={id} value={setup.color} disabled={setup.busy} onchange={(c) => (setup.color = c)} />{/snippet}
    </Frame>
    {#if setup.problem}<Refusal problem={setup.problem} />{/if}
    <div class="buttons">
      <button class="btn primary" disabled={setup.busy}>{setup.first ? t('common.continue') : t('setup.openTheInbox')}</button>
      <button type="button" class="btn" disabled={setup.busy} onclick={() => setup.save('another')}>{t('action.addAnotherAccount')}</button>
    </div>
  </form>
</Step>

<style>
  .done { display: grid; place-items: center; width: 44px; height: 44px; border-radius: 50%; background: var(--soft); color: var(--on-soft); }
  form { display: grid; gap: 18px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
</style>
