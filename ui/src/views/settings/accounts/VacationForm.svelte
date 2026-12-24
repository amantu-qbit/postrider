<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The automatic reply while someone is away. The mail server sends it, not this computer.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { rpc, type Account, type Vacation } from '$lib/ipc/client';
  import { untrack } from 'svelte';
  import { checkDates, datesOf, dayOf, endOf, startOf, weekAfter, whenActive } from './vacation';

  let { account, vacation, onsaved, onclose }: { account: Account; vacation: Vacation; onsaved: (v: Vacation) => void; onclose: () => void } = $props();

  const old = untrack(() => vacation);
  // Whoever opens this while it is off has come to switch it on.
  let enabled = $state(true);
  // An empty date field looks different everywhere, in WebKit as if it said today. So there is none: it
  // begins today unless something else is entered, and a last day is asked for only if there is one.
  // The days of an absence that is over are no use for the next one.
  const today = dayOf(Date.now() / 1000);
  const { first: from, last: until } = datesOf(old);
  const over = until !== '' && until < today;
  let first = $state(over ? today : from || today);
  let ends = $state(until !== '' && !over);
  let last = $state(over ? '' : until);
  const dates = $derived({ first, last: ends ? last : '' });
  function limit(on: boolean): void {
    ends = on;
    if (on && last === '') last = weekAfter(first || today);
  }
  let subject = $state(old.subject);
  let message = $state(old.message);
  let contactsOnly = $state(old.contacts_only);

  const result = $derived<Vacation>({ enabled, from: startOf(dates.first), until: endOf(dates.last), subject: subject.trim(), message: message.trim(), contacts_only: contactsOnly });
  const initial = untrack(() => JSON.stringify(result));
  const dirty = $derived(JSON.stringify(result) !== initial);

  let tried = $state(false);
  const wrong = $derived({ last: !enabled || !ends ? null : last === '' ? t('accounts.enterTheLastDay') : checkDates(dates), message: enabled && message.trim() === '' ? t('accounts.writeWhatPeopleShouldKnow') : null });

  async function save(): Promise<boolean> {
    tried = true;
    if (wrong.last || wrong.message) return false;
    await rpc('accounts.set_vacation', { account_id: account.id, vacation: result });
    onsaved(result);
    return true;
  }
</script>

<FormDialog title={t('accounts.automaticReplyFromName', { name: account.name })} confirm={t('common.save')} {dirty} onsubmit={save} {onclose}>
  <Toggle label={t('accounts.replyAutomatically')} hint={t('accounts.yourMailServerDoesItAlso')} checked={enabled} onchange={(on) => (enabled = on)} />
  <div class="two">
    <Field label={t('accounts.firstDay')} type="date" bind:value={first} />
    {#if ends}<Field label={t('accounts.lastDay')} type="date" bind:value={last} error={wrong.last} />{/if}
  </div>
  <Toggle label={t('accounts.endAfterACertainDay')} hint={t('accounts.otherwiseItGoesOnUntilYou')} checked={ends} onchange={limit} />
  {#if !wrong.last}<p class="when" role="status"><Icon name="calendar" size={16} />{whenActive(enabled, dates)}</p>{/if}
  <Field label={t('common.subject')} bind:value={subject} placeholder={t('accounts.chosenByTheMailServer')} />
  <Field label={t('accounts.message')} bind:value={message} rows={5} error={tried ? wrong.message : null} />
  <Toggle label={t('accounts.onlyForPeopleInMyContacts')} hint={t('accounts.whereTheServerCanTellOthers')} checked={contactsOnly} onchange={(on) => (contactsOnly = on)} />
</FormDialog>

<style>
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; align-items: start; }
  .when { display: flex; align-items: flex-start; gap: 10px; padding: 9px 12px; border-radius: var(--r-2); background: var(--sunken); color: var(--text-2); }
  .when > :global(svg) { margin-top: 2px; }
</style>
