<script lang="ts">
  // Everything about one event, and what can be done with it.
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import { rpc, RpcError, type EventDetail, type EventFields, type EventRef, type InviteResponse } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { cal } from '$lib/state/calendar.svelte';
  import { openLink } from '$lib/state/links';
  import { attempt, dialogs, toasts } from '$lib/state/ui.svelte';
  import { fromWholeDay, here, isZone, reminderText, repeatText, whenText } from '$lib/util/calendar';
  import { fmt, sentences } from '$lib/util/format';
  import { called, visible } from '$lib/util/visible';
  import Failure from '../form/Failure.svelte';
  import Icon from '../Icon.svelte';
  import IconButton from '../IconButton.svelte';
  import Notice from '../Notice.svelte';

  let { event }: { event: EventRef } = $props();
  let detail = $state.raw<EventDetail | null>(null);
  let error = $state.raw<RpcError | null>(null);
  async function load(): Promise<void> {
    try {
      detail = await rpc('events.get', event);
      error = null;
    } catch (e) {
      error = RpcError.from(e);
    }
  }
  $effect(() => { void load(); return app.on((e) => { if (e.type === 'events_changed') void load(); }); });

  const f = $derived(detail?.fields);
  const calendar = $derived(detail && cal.calendar(detail.calendar_id));
  const start = $derived(f ? (f.all_day ? fromWholeDay(f.start) : new Date(f.start * 1000)) : new Date());
  const away = $derived(f?.zone && !f.all_day && f.zone !== here() && isZone(f.zone) ? f.zone : null);
  const answers = $derived<Record<InviteResponse, string>>({ accepted: t('calendar.youHaveAcceptedFull'), tentative: t('calendar.youHaveAnsweredMaybe'), declined: t('calendar.youHaveDeclinedFull') });
  const words = $derived<Record<InviteResponse, string>>({ accepted: t('message.yes'), tentative: t('message.maybe'), declined: t('message.no') });
  /** A link in a place is a meeting in the browser. */
  const place = $derived(f && /^https?:\/\/\S+$/.test(f.location.trim()) ? f.location.trim() : null);

  function edit(d: EventDetail): void {
    cal.looking = null;
    cal.editing = { event, calendar_id: d.calendar_id, fields: d.fields, series: d.instance !== null };
  }
  function remove(): void {
    cal.looking = null;
    cal.start(cal.remove(event));
  }
  const settle = (keep_mine: boolean) => attempt(rpc('events.settle', { event_id: event.event_id, keep_mine }).then(async () => {
    toasts.show(keep_mine ? t('calendar.yourVersionIsKept') : t('calendar.serverVersionIsKept'));
    cal.looking = null;
    await cal.load();
  }));
  /** What the two versions of an event differ in, in words. */
  function difference(mine: EventFields, theirs: EventFields): string {
    const lines: string[] = [];
    const say = (what: string, a: string, b: string) => { if (a !== b) lines.push(t('calendar.differenceOf', { what, mine: a || t('calendar.nothingThere'), theirs: b || t('calendar.nothingThere') })); };
    say(t('calendar.title'), visible(mine.title), visible(theirs.title));
    say(t('calendar.time'), whenText(mine), whenText(theirs));
    say(t('calendar.place'), visible(mine.location), visible(theirs.location));
    say(t('calendar.description'), visible(mine.description), visible(theirs.description));
    return lines.join('\n\n') || t('calendar.theyDifferInSomethingElse');
  }
</script>

{#snippet name(text: string)}<bdi>{text}</bdi>{/snippet}

<div class="details">
  <header>
    {#if detail}
      {#if detail.can_edit}{const d = $derived(detail)}<IconButton small icon="edit" label={t('common.edit')} onclick={() => edit(d)} />{/if}
      {#if detail.can_delete}<IconButton small icon="trash" label={t('common.delete')} onclick={remove} />{/if}
    {/if}
    <IconButton small icon="close" label={t('common.close')} onclick={() => (cal.looking = null)} />
  </header>
  {#if error}<Failure {error} what={t('calendar.eventCouldNotBeLoaded')} />{/if}
  {#if detail && f}
    <h2 dir="auto" class={['selectable', { gone: detail.status === 'cancelled' }]}>{visible(f.title).trim() || t('message.untitledEvent')}</h2>
    {#if detail.status === 'cancelled'}<p><Icon name="warning" size={16} />{t('calendar.thisEventWasCalledOff')}</p>{/if}
    {#if detail.state === 'conflict'}
      {const { theirs } = $derived(detail)}
      <Notice icon="warning" tone="warn">
        {#if theirs}{t('calendar.changedByYouAndSomebodyElse', { when: whenText(theirs) })}{:else}{t('calendar.changedByYouAndDeleted')}{/if}
        {#snippet actions()}
          <button type="button" onclick={() => settle(true)}>{t('calendar.keepMine')}</button>
          <button type="button" onclick={() => settle(false)}>{theirs ? t('calendar.takeTheOther') : t('calendar.deleteItHere')}</button>
          {#if theirs}<button type="button" onclick={() => dialogs.tell(t('calendar.whatIsDifferent'), difference(f, theirs))}>{t('calendar.compare')}</button>{/if}
        {/snippet}
      </Notice>
    {:else if detail.error}<Failure error={RpcError.from(detail.error)} what={t('calendar.changeNotOnTheServer')} />
    {/if}
    <p><Icon name="snooze" size={16} /><span class="selectable">{whenText(f)}{#if away}<small>{t('calendar.timeInZone', { time: fmt({ weekday: 'short', hour: 'numeric', minute: '2-digit', timeZone: away }).format(f.start * 1000), zone: away.replaceAll('_', ' ') })}</small>{/if}</span></p>
    {#if f.repeat.type !== 'never'}<p><Icon name="repeat" size={16} />{f.repeat.type === 'rule' ? repeatText(f.repeat, start) : visible(engine(f.repeat.text))}</p>{/if}
    {#if f.location}<p><Icon name="pin" size={16} />{#if place}<button type="button" class="link" onclick={() => openLink(place)}>{place}</button>{:else}<span class="selectable" dir="auto">{visible(f.location)}</span>{/if}</p>{/if}
    {#if f.url}<p><Icon name="link" size={16} /><button type="button" class="link" onclick={() => openLink(f.url)}>{f.url}</button></p>{/if}
    {#if f.reminders.length}<p><Icon name="bell" size={16} /><span>{#each f.reminders as r (r)}<span class="row">{reminderText(r)}</span>{/each}</span></p>{/if}
    {#if f.description.trim()}<p class="text"><Icon name="ul" size={16} /><span class="selectable" dir="auto">{f.description.trim()}</span></p>{/if}
    {#if detail.organizer}<p><Icon name="user" size={16} /><span class="selectable"><T k="message.organiser" values={{ who: called(detail.organizer) }} {name} /></span></p>{/if}
    {#if detail.attendees.length}
      <details><summary><Icon name="users" size={16} />{t('calendar.countInvited', { count: detail.attendees.length })}</summary>
        <ul>{#each detail.attendees as a, i (i)}<li><bdi>{called(a.address)}</bdi>{#if a.response}<small>{words[a.response]}</small>{/if}</li>{/each}</ul>
      </details>
    {/if}
    {#if detail.organizer && !detail.can_edit && calendar?.writable}<p class="answer">{sentences(detail.my_response ? answers[detail.my_response] : t('calendar.youHaveNotAnsweredYet'), t('calendar.theInvitationLetsYouAnswer'))}</p>{/if}
    {#if calendar}<p><span class="color" style="background:{calendar.color}"></span>{calendar.name}{#if f.private}<Icon name="lock" size={14} />{t('calendar.private')}{/if}</p>{/if}
  {/if}
</div>

<style>
  .details { display: grid; gap: 10px; width: min(380px, calc(100vw - 40px)); padding: 6px 14px 14px; }
  header { display: flex; justify-content: flex-end; margin-inline-end: -8px; min-height: 32px; }
  h2 { font-size: 18px; font-weight: 600; line-height: 1.3; overflow-wrap: anywhere; }
  .gone { text-decoration: line-through; }
  p, summary { display: flex; align-items: flex-start; gap: 10px; min-width: 0; color: var(--text-2); overflow-wrap: anywhere; }
  p > :global(svg), summary > :global(svg) { flex: none; margin-top: 2px; color: var(--text-3); }
  p > * { min-width: 0; }
  small { display: block; color: var(--text-3); }
  .row { display: block; }
  .text span { max-height: 200px; overflow: auto; white-space: pre-wrap; }
  .link { color: var(--accent); text-align: start; text-decoration: underline; text-underline-offset: 2px; overflow-wrap: anywhere; }
  .color { flex: none; width: 12px; height: 12px; margin: 4px 2px 0; border-radius: 4px; }
  .answer { padding-inline-start: 26px; }
  ul { max-height: 160px; margin: 6px 0 0; padding: 0 0 0 26px; overflow: auto; list-style: none; }
  li { display: flex; justify-content: space-between; gap: 12px; }
  summary { cursor: default; }
</style>
