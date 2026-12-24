<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Radios from '$lib/components/form/Radios.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type { Settings } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { router } from '$lib/state/router.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { reminderText } from '$lib/util/calendar';
  import { onDestroy, tick } from 'svelte';
  import { fromField, quietInWords, toField } from './notifications/quiet';

  const s = $derived(app.settings);
  const reminders = $derived([...new Set([0, 5, 10, 15, 30, 60, 1440, ...(s.default_reminder === null ? [] : [s.default_reminder])])].sort((a, b) => a - b));
  const save = (change: Partial<Settings>) => attempt(app.save(change));

  // ── Quiet hours. Equal times mean that there are none. ──

  const quiet = $derived(s.quiet_from !== s.quiet_until);
  /** What was there before they were switched off, in case that was a mistake. */
  let before: Partial<Settings> | null = null;
  function switchQuiet(on: boolean): void {
    if (!on) {
      before = { quiet_from: s.quiet_from, quiet_until: s.quiet_until };
      save({ quiet_until: s.quiet_from });
    } else {
      save(before ?? { quiet_from: 22 * 60, quiet_until: 7 * 60 });
      void tick().then(() => times?.scrollIntoView({ block: 'nearest' }));
    }
  }
  let times = $state<HTMLElement>();

  // The fields have what is saved until something else is entered. In two steps, because any other setting
  // makes a new object of all of them, and that must not replace what is being typed.
  const savedFrom = $derived(toField(s.quiet_from));
  const savedUntil = $derived(toField(s.quiet_until));
  let from = $derived(savedFrom);
  let until = $derived(savedUntil);
  const entered = $derived({ quiet_from: fromField(from), quiet_until: fromField(until) });
  const wrong = $derived(entered.quiet_from === null || entered.quiet_until === null ? t('notifications.enterATimeForExample07') : entered.quiet_from === entered.quiet_until ? t('notifications.startAndEndAreTheSame') : null);
  // An hour is typed digit by digit, and every digit gives a valid time.
  let timer: ReturnType<typeof setTimeout> | undefined;
  function store(): void {
    clearTimeout(timer);
    const { quiet_from, quiet_until } = entered;
    if (quiet_from === null || quiet_until === null || wrong || (quiet_from === s.quiet_from && quiet_until === s.quiet_until)) return;
    save({ quiet_from, quiet_until });
  }
  function soon(): void {
    clearTimeout(timer);
    timer = setTimeout(store, 700);
  }
  onDestroy(store);

  let now = $state.raw(new Date());
  $effect(() => {
    const every = setInterval(() => (now = new Date()), 20_000);
    return () => clearInterval(every);
  });
</script>

<Section title={t('notifications.newMail')} text={t('notifications.yourSystemShowsTheNotificationsIf')}>
  <div class="mode">
    <Radios label={t('notifications.notifyMeOf')} value={s.notifications} onchange={(notifications) => save({ notifications })} options={[
      { value: 'all', label: t('notifications.allNewMail'), hint: t('notifications.everythingThatReachesAnInboxExcept') },
      { value: 'primary', label: t('notifications.newMailInPrimary'), hint: t('notifications.promotionsUpdatesSocialNetworksAnd') },
      { value: 'off', label: t('notifications.nothing') },
    ]} />
  </div>
</Section>

<Section title={t('notifications.events')}>
  <Toggle label={t('notifications.remindMeOfEvents')} hint={t('notifications.shortlyBeforeSomethingBegins')} checked={s.event_reminders} onchange={(event_reminders) => save({ event_reminders })} />
  {#if s.event_reminders}
    <Setting label={t('notifications.forNewEvents')}>
      {#snippet children(id)}<Select {id} value={s.default_reminder ?? -1} options={[{ value: -1, label: t('notifications.noReminder') }, ...reminders.map((value) => ({ value, label: reminderText(value) }))]} onchange={(n) => save({ default_reminder: n < 0 ? null : n })} />{/snippet}
    </Setting>
  {/if}
</Section>

{#if s.notifications !== 'off'}
  <Section title={t('notifications.whatTheyShow')}>
    <Toggle label={t('notifications.showTheSenderAndTheSubject')} hint={t('notifications.otherwiseANotificationOnlySaysThat')} checked={s.notification_content} onchange={(notification_content) => save({ notification_content })} />
    <p class="lock"><Icon name="lock" size={16} />
      <span>{!app.passphrase ? t('notifications.withAPassphrasePostriderCanBe') : s.while_locked === 'disconnect' ? t('notifications.whilePostriderIsLockedItIs') : t('notifications.whilePostriderIsLockedNotifications')}
        <button type="button" class="inline-link" onclick={() => router.settings('security')}>{app.passphrase ? t('notifications.changeWhatHappensThen') : t('action.setAPassphrase')}</button></span>
    </p>
    <Toggle label={t('notifications.playASound')} checked={s.notification_sound} onchange={(notification_sound) => save({ notification_sound })} />
  </Section>

  <Section title={t('notifications.quietHours')}>
    <Toggle label={t('notifications.noNotificationsAtCertainTimes')} checked={quiet} onchange={switchQuiet} />
    {#if quiet}
      <div class="quiet" bind:this={times}>
        <div class="times" onfocusout={store}>
          <Field label={t('notifications.from')} type="time" bind:value={from} onchange={soon} />
          <Field label={t('notifications.until')} type="time" bind:value={until} onchange={soon} />
        </div>
        {#if wrong}<p class="error" role="alert">{wrong}</p>{:else}<p role="status">{quietInWords(entered.quiet_from!, entered.quiet_until!, now)}</p>{/if}
      </div>
    {/if}
  </Section>
{/if}

<style>
  .mode { padding-top: 6px; }
  p { color: var(--text-2); }
  .lock { display: flex; gap: 10px; padding: 14px 0; }
  .lock > :global(svg) { margin-top: 2px; color: var(--text-3); }
  .lock span { max-width: 62ch; }
  .quiet { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 12px 24px; padding: 12px 0; }
  .quiet p { flex: 1 1 260px; }
  .times { display: grid; grid-template-columns: repeat(2, 124px); gap: 12px; }
  .error { color: var(--danger); }
</style>
