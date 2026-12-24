<script lang="ts">
  import Choices from '$lib/components/form/Choices.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import { language, languages, t } from '$lib/i18n/i18n.svelte';
  import { ownName } from '$lib/i18n/languages';
  import type { Settings } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { showKeys } from '$lib/state/keys';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { weekdayName } from '$lib/util/calendar';
  import { firstWeekday } from '$lib/util/time';
  import { sizes, zoom } from '$lib/state/zoom.svelte';

  const s = $derived(app.settings);
  const percent = $derived(zoom.now ?? 100);
  const percents = $derived([...new Set<number>([...sizes, percent])].sort((a, b) => a - b));
  /** Each by its own name: who looks for it may not read the one that is shown. */
  const tongues = $derived([
    { value: '', label: t('settings.languageOfTheSystem', { language: ownName(language.ofSystem) }) },
    ...['en', ...languages].map((value) => ({ value, label: ownName(value) })).sort((a, b) => a.label.localeCompare(b.label)),
  ]);
  /** Takes effect at once. If it cannot be saved, the old value comes back with an explanation. */
  const save = (change: Partial<Settings>) => attempt(app.save(change));
  /** What leaves this computer can only come back from the server, which may take hours. The engine waits a few minutes before it begins. */
  const keep = (offline_days: number) => {
    const before = s.offline_days;
    const days = (n: number) => n || Infinity;
    const work = app.save({ offline_days });
    attempt(days(offline_days) >= days(before) ? work
      : offerUndo(work, t('settings.theTextOfOlderMailWill'), () => app.save({ offline_days: before }), t('settings.olderMailStaysOnThisComputer')));
  };
</script>

<Section title={t('settings.appearance')}>
  <Setting group label={t('settings.theme')}>
    {#snippet children(id)}<Choices labelledby={id} value={s.theme} options={[{ value: 'system', label: t('settings.themeSystem'), icon: 'monitor' }, { value: 'light', label: t('settings.themeLight'), icon: 'sun' }, { value: 'dark', label: t('settings.themeDark'), icon: 'moon' }]} onchange={(theme) => save({ theme })} />{/snippet}
  </Setting>
  <Setting label={t('settings.language')}>
    {#snippet children(id)}<Select {id} value={s.language ?? ''} options={tongues} onchange={(language) => save({ language })} />{/snippet}
  </Setting>
  {#if zoom.now !== null}
    <Setting label={t('settings.size')} hint={t('settings.ofTextButtonsAndMessagesAlso', { larger: showKeys('Mod+Plus'), smaller: showKeys('Mod+Minus') })}>
      {#snippet children(id)}<Select {id} value={percent} options={percents.map((value) => ({ value, label: `${value}%` }))} onchange={(value) => zoom.set(value)} />{/snippet}
    </Setting>
  {/if}
  <Setting group label={t('settings.density')} hint={t('settings.comfortableAlsoShowsAttachmentsIn')}>
    {#snippet children(id)}<Choices labelledby={id} value={s.density} options={[{ value: 'comfortable', label: t('settings.comfortable') }, { value: 'default', label: t('settings.default') }, { value: 'compact', label: t('settings.compact') }]} onchange={(density) => save({ density })} />{/snippet}
  </Setting>
  <Setting group label={t('settings.readingPane')} hint={t('settings.whereAConversationOpens')}>
    {#snippet children(id)}<Choices labelledby={id} value={s.reading_pane} options={[{ value: 'off', label: t('settings.insteadOfTheList') }, { value: 'right', label: t('settings.rightOfIt') }, { value: 'bottom', label: t('settings.belowIt') }]} onchange={(reading_pane) => save({ reading_pane })} />{/snippet}
  </Setting>
</Section>

<Section title={t('settings.reading')}>
  <Toggle label={t('settings.groupMessagesIntoConversations')} checked={s.conversations} onchange={(conversations) => save({ conversations })} />
  <Toggle label={t('settings.sortTheInboxIntoTabs')} hint={t('settings.promotionsUpdatesAndSoOnGet')} checked={s.category_tabs} onchange={(category_tabs) => save({ category_tabs })} />
  <Setting label={t('settings.markAsRead')} hint={t('settings.whenAMessageThatYouOpened')}>
    {#snippet children(id)}<Select {id} value={s.mark_read_after} options={[{ value: 0, label: t('settings.atOnce') }, { value: 3, label: t('settings.afterCountSeconds', { count: 3 }) }, { value: 10, label: t('settings.afterCountSeconds', { count: 10 }) }, { value: -1, label: t('settings.onlyWhenISaySo') }]} onchange={(mark_read_after) => save({ mark_read_after })} />{/snippet}
  </Setting>
  <Setting label={t('settings.afterArchivingOrDeleting')} hint={t('settings.whereToGoWhenAnOpen')}>
    {#snippet children(id)}<Select {id} value={s.after_archive} options={[{ value: 'list', label: t('settings.backToTheList') }, { value: 'older', label: t('settings.toTheNextOlderConversation') }, { value: 'newer', label: t('settings.toTheNextNewerConversation') }]} onchange={(after_archive) => save({ after_archive })} />{/snippet}
  </Setting>
</Section>

<Section title={t('calendar.calendar')}>
  <Setting label={t('settings.aWeekBeginsOn')}>
    {#snippet children(id)}<Select {id} value={s.week_start} options={[{ value: 'system', label: t('settings.asUsualHere', { day: weekdayName(firstWeekday() || 7) }) }, { value: 'monday', label: weekdayName(1) }, { value: 'saturday', label: weekdayName(6) }, { value: 'sunday', label: weekdayName(7) }]} onchange={(week_start) => save({ week_start })} />{/snippet}
  </Setting>
</Section>
<Section title={t('settings.onThisComputer')}>
  <Setting label={t('settings.keepForOfflineUse')} hint={t('settings.howFarBackTheTextOf')}>
    {#snippet children(id)}<Select {id} value={s.offline_days} options={[{ value: 30, label: t('settings.theLastCountDays', { count: 30 }) }, { value: 90, label: t('settings.theLastCountMonths', { count: 3 }) }, { value: 365, label: t('settings.theLastYear') }, { value: 0, label: t('settings.everything') }]} onchange={keep} />{/snippet}
  </Setting>
  {#if app.platform !== 'web'}
    <Toggle label={t('settings.keepRunningWhenTheWindowIs')} hint={t('settings.newMailIsAnnouncedAndScheduled')} checked={s.close_to_tray} onchange={(close_to_tray) => save({ close_to_tray })} />
    <Toggle label={t('settings.startWhenYouLogIn')} checked={s.launch_at_login} onchange={(launch_at_login) => save({ launch_at_login })} />
  {/if}
</Section>
