<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import { rpc, type Address, type Calendar, type Invite, type InviteResponse } from '$lib/ipc/client';
  import { openAttachment } from '$lib/state/attachments';
  import { calendar } from '$lib/state/calendar-keys.svelte';
  import { openLink } from '$lib/state/links';
  import { loaded } from '$lib/state/loaded.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { sameAddress } from '$lib/util/address';
  import { once } from '$lib/util/events';
  import { count, dayNumber, fmt } from '$lib/util/format';
  import { when } from '$lib/util/invite';
  import { called, visible } from '$lib/util/visible';
  import { onDestroy } from 'svelte';
  import Select from './form/Select.svelte';
  import Icon from './Icon.svelte';

  /**
   * `from`: who sent the message it came with. `later`: the organiser has written about the event again, so nobody should
   * answer this, or put it into a calendar.
   */
  let { message_id, invite, from, later = null }: { message_id: number; invite: Invite; from: Address[]; later?: { cancelled: boolean; show: () => void } | null } = $props();

  let gone = false;
  onDestroy(() => (gone = true));
  let sending = $state<InviteResponse | null>(null);
  /** The user's answer: at once when it is on its way, and what others know of it when they say so. */
  let mine = $derived(invite.my_response);
  /** Where it is in the calendar. */
  let place = $derived(invite.in_calendar);
  const cancelled = $derived(invite.method.toUpperCase() === 'CANCEL');
  /** Anything else is only to be known: that it is called off, what somebody has answered, an event in a file. */
  const asks = $derived(invite.method.toUpperCase() === 'REQUEST' && !later);
  const answers = $derived(invite.method.toUpperCase() === 'REPLY');
  const event = $derived(when(invite));
  const past = $derived(event.over);
  const start = $derived(event.start);
  const { organizer } = $derived(invite);
  /** Anyone can send a message about somebody else's event. */
  const foreign = $derived(organizer !== null && !from.some((a) => sameAddress(a.email, organizer.email)));

  async function answer(response: InviteResponse): Promise<void> {
    const who = organizer === null ? t('message.theOrganiser') : called(organizer);
    sending = response;
    try {
      // Nobody puts what they do not go to into a calendar. If it is in one, that is told of the answer as well.
      // Whoever is quicker than the list of calendars gets the usual one.
      if (!calendars.value && !place) into = usual((await rpc('calendars.list', {})).calendars);
      const { in_calendar } = await rpc('messages.respond_invite', { message_id, response, comment: null, ...(into && response !== 'declined' && !place ? { calendar_id: into } : {}) });
      if (!gone) { mine = response; place = in_calendar; }
      toasts.show({ accepted: t('message.whoWillBeToldYes', { who }), tentative: t('message.whoWillBeToldMaybe', { who }), declined: t('message.whoWillBeToldNo', { who }) }[response]);
    } catch (e) {
      toasts.error(e);
    }
    sending = null;
  }
  /** Where it goes if the answer is not no. 0: nowhere. */
  const calendars = loaded(() => (asks && !past && !place ? rpc('calendars.list', {}).then((c) => c.calendars.filter((x) => x.writable)) : Promise.resolve([])), 'calendars_changed');
  const usual = (all: Calendar[]): number => (all.find((c) => c.is_default) ?? all.find((c) => c.writable))?.id ?? 0;
  let into = $derived(usual(calendars.value ?? []));
  const words = $derived<Record<InviteResponse, string>>({ accepted: t('message.yes'), tentative: t('message.maybe'), declined: t('message.no') });
  const lower = $derived<Record<InviteResponse, string>>({ accepted: t('message.answeredYes'), tentative: t('message.answeredMaybe'), declined: t('message.answeredNo') });
  const tally = $derived((['accepted', 'tentative', 'declined'] as const).map((r) => ({ r, n: invite.attendees.filter((a) => a.response === r).length })).filter((x) => x.n > 0).map(({ r, n }) => `${count(n)} ${lower[r]}`).join(', '));
</script>

<section class={{ cancelled }} aria-label={t('message.invitation')}>
  <div class="date" aria-hidden="true"><span>{fmt({ month: 'short' }).format(start)}</span><b class="num">{dayNumber(start)}</b><span>{fmt({ weekday: 'short' }).format(start)}</span></div>
  <div class="body">
    <h3 dir="auto">{cancelled ? t('message.cancelledTitle', { title: visible(invite.title) || t('message.untitledEvent') }) : visible(invite.title) || t('message.untitledEvent')}</h3>
    <p>{event.text}</p>
    {#if invite.location}
      {const url = $derived(/^https?:\/\/\S+$/.exec(invite.location.trim())?.[0])}
      <p><Icon name="pin" size={15} />{#if url}<button type="button" class="link ellipsis" onclick={() => openLink(url)}>{url}</button>{:else}<span class="selectable" dir="auto">{visible(invite.location)}</span>{/if}</p>
    {/if}
    {#if organizer}
      <p class={{ foreign: foreign && cancelled }}><Icon name={foreign && cancelled ? 'warning' : 'user'} size={15} />
        <span class="selectable">{#snippet name(text: string)}<bdi>{text}</bdi>{#if called(organizer) !== visible(organizer.email)}{' '}&lt;{visible(organizer.email)}&gt;{/if}{/snippet}{#if asks && foreign}<T k="message.yourAnswerGoesToWhoDid" values={{ who: called(organizer) }} {name} />{:else if asks}<T k="message.yourAnswerGoesTo" values={{ who: called(organizer) }} {name} />{:else if foreign && cancelled}<T k="message.organiserTheyDidNotSendThis" values={{ who: called(organizer) }} {name} />{:else}<T k="message.organiser" values={{ who: called(organizer) }} {name} />{/if}</span>
      </p>
    {/if}
    {#if answers}
      {#each invite.attendees as a, i (i)}<p><Icon name="users" size={15} /><span>{#snippet name(text: string)}<bdi>{text}</bdi>{/snippet}{#if a.response}<T k="message.answered" values={{ who: called(a.address), answer: words[a.response] }} {name} />{:else}<T k="message.hasNotDecidedYet" values={{ who: called(a.address) }} {name} />{/if}</span></p>{/each}
    {:else if invite.attendees.length > 0}
      <p title={invite.attendees.map((a) => `${called(a.address)}${a.response ? ` (${lower[a.response]})` : ''}`).join('\n')}><Icon name="users" size={15} />{tally ? t('message.countInvitedAnswers', { count: invite.attendees.length, answers: tally }) : t('message.countInvited', { count: invite.attendees.length })}</p>
    {/if}
    <div class="answer">
      {#if later}
        <span>{later.cancelled ? t('message.thisEventWasCalledOffLater') : t('message.thisInvitationWasChangedLater')}</span>
        <button type="button" class="btn" onclick={later.show}>{later.cancelled ? t('message.showTheMessage') : t('message.showTheNewOne')}</button>
      {:else if asks}
        <span>{past ? t('message.thisEventIsOver') : organizer ? t('message.going') : t('message.itNamesNobodyWhoCouldBe')}</span>
        {#if !past && organizer}
          <div class="choices" role="group" aria-label={t('message.yourAnswer')}>
            {#each ['accepted', 'tentative', 'declined'] as const as r (r)}
              <button type="button" class={['btn', { chosen: mine === r }]} aria-pressed={mine === r} disabled={sending !== null} onclick={() => answer(r)}>{#if mine === r}<Icon name="check" size={15} />{/if}{words[r]}</button>
            {/each}
          </div>
          {#if calendars.value?.length && !place}
            <Select label={t('message.calendarForThisEvent')} value={into} options={[...calendars.value.map((c) => ({ value: c.id, label: c.name })), { value: 0, label: t('message.noCalendar') }]} disabled={sending !== null} onchange={(id) => (into = id)} />
          {/if}
        {/if}
      {/if}
      {#if place}{const where = $derived(place)}<button type="button" class="calendar" onclick={once(() => calendar.open(where))}>{t('message.showInTheCalendar')}</button>{/if}
      {#if invite.part !== null && !later}{const part = $derived(invite.part)}<button type="button" class="calendar" onclick={once(() => openAttachment({ message_id, part, name: 'invitation' }))}>{t('message.openInAnotherApp')}</button>{/if}
    </div>
  </div>
</section>

<style>
  section { display: flex; gap: 18px; margin-bottom: 16px; padding: 16px; border: 1px solid var(--line-2); border-radius: var(--r-3); }
  .date { display: grid; align-content: center; justify-items: center; flex: none; width: 66px; height: 74px; border-radius: var(--r-2); background: var(--soft); color: var(--on-soft); font-size: 11.5px; line-height: 1.3; }
  .date b { font-size: 25px; font-weight: 650; line-height: 1.1; }
  .body { min-width: 0; display: grid; gap: 3px; }
  h3 { font-size: 15.5px; font-weight: 650; }
  h3, p { overflow-wrap: anywhere; }
  p { display: flex; align-items: baseline; gap: 7px; min-width: 0; color: var(--text-2); }
  p > :global(svg) { flex: none; transform: translateY(2.5px); }
  p > * { min-width: 0; }
  .foreign { color: var(--danger); }
  .link { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
  .answer { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 10px; }
  .answer span { margin-inline-end: 4px; font-weight: 600; }
  .choices { display: flex; flex-wrap: wrap; gap: 8px; }
  .calendar { height: 32px; padding: 0 10px; border-radius: var(--r-1); color: var(--accent); font-weight: 600; }
  .calendar:first-child { margin-inline-start: -10px; }
  .calendar:hover { background: var(--hover); }
  .chosen { background: var(--soft); border-color: transparent; color: var(--on-soft); }
  .cancelled .date { background: var(--danger-soft); color: var(--danger); }
  .cancelled h3 { text-decoration: line-through; text-decoration-thickness: 1px; }
  @container conversation (max-width: 460px) { section { gap: 12px; padding: 12px; } .date { width: 52px; height: 66px; } }
</style>
